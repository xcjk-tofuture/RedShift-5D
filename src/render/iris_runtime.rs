//! Live `wgpu` runtime for executing compiled unmodified Iris/OptiFine shaderpack
//! passes produced by [`crate::render::iris_compile`].
//!
//! Supports **multi-pass HDR `Rgba16Float` Ping-Pong** (`composite*` -> `colortex0/1` -> `final` -> screen)
//! when both passes compile cleanly through `naga`, falls back cleanly to `final`-only when
//! only `final` compiles, and reports every pass's exact compile/pipeline outcome honestly.

use crate::render::iris_compile::{
    IRIS_FULLSCREEN_VS_WGSL, IrisCompiledPass, compile_pack_fragment_pass,
};
use crate::render::iris_pack::{IrisPack, IrisUniforms};

/// Honest compile/pipeline status for a single shaderpack pass shown in the `F8` panel.
#[derive(Debug, Clone)]
pub struct IrisPassStatus {
    pub pass_name: String,
    pub ok: bool,
    pub detail: String,
    pub unmapped_uniforms: Vec<String>,
}

struct CompiledPipeline {
    pass_name: String,
    has_ubo: bool,
    has_sampler: bool,
    /// `(binding_index, glsl_texture_name)` actively referenced in the emitted WGSL.
    active_textures: Vec<(u32, String)>,
    /// Number of color output attachments (`1` or `2` for MRT `colortex0` + `colortex1`).
    color_targets: usize,
    bgl: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

struct PingPongTargets {
    width: u32,
    height: u32,
    _colortex0: wgpu::Texture,
    colortex0_view: wgpu::TextureView,
    _colortex1: wgpu::Texture,
    colortex1_view: wgpu::TextureView,
}

/// Manages compiled GPU pipelines, HDR `colortex*` Ping-Pong targets, and fallback textures
/// for the currently selected real Iris pack.
pub struct IrisRuntime {
    format: wgpu::TextureFormat,
    active_key: Option<(String, String)>,
    ubo: wgpu::Buffer,
    sampler: wgpu::Sampler,
    fallback_tex_view: wgpu::TextureView,
    fallback_depth_view: wgpu::TextureView,
    vs_module: wgpu::ShaderModule,
    composite_pipeline: Option<CompiledPipeline>,
    final_pipeline: Option<CompiledPipeline>,
    ping_pong: Option<PingPongTargets>,
    statuses: Vec<IrisPassStatus>,
}

impl IrisRuntime {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("iris_uniforms_ubo"),
            size: std::mem::size_of::<IrisUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("iris_shared_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let make_1x1 = |label, rgba: [u8; 4]| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            tex.create_view(&wgpu::TextureViewDescriptor::default())
        };
        let fallback_tex_view = make_1x1("iris_fallback_black", [0, 0, 0, 255]);
        let fallback_depth_view = make_1x1("iris_fallback_depth1", [255, 255, 255, 255]);
        let vs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("iris_fullscreen_vs"),
            source: wgpu::ShaderSource::Wgsl(IRIS_FULLSCREEN_VS_WGSL.into()),
        });
        Self {
            format,
            active_key: None,
            ubo,
            sampler,
            fallback_tex_view,
            fallback_depth_view,
            vs_module,
            composite_pipeline: None,
            final_pipeline: None,
            ping_pong: None,
            statuses: Vec::new(),
        }
    }

    /// Clear compiled state when no real `.zip` Iris pack is active.
    pub fn clear(&mut self) {
        self.active_key = None;
        self.composite_pipeline = None;
        self.final_pipeline = None;
        self.statuses.clear();
    }

    /// Compile and cache the active pack's real `final` pass and primary tonemapping `composite`
    /// pass whenever the pack id or active profile/options revision changes.
    pub fn ensure_compiled(&mut self, device: &wgpu::Device, pack: &IrisPack, revision: &str) {
        let key = (pack.id.clone(), revision.to_string());
        if self.active_key.as_ref() == Some(&key) {
            return;
        }
        self.active_key = Some(key);
        self.composite_pipeline = None;
        self.final_pipeline = None;
        self.statuses.clear();

        // 1. Primary tonemapping / grading composite pass (outputs to HDR Rgba16Float colortex0/1).
        let audit_pass = [
            "composite19",
            "composite15",
            "composite14",
            "composite5",
            "composite7",
            "composite2",
            "composite1",
            "composite",
        ]
            .into_iter()
            .find(|name| pack.passes.iter().any(|p| p.name.eq_ignore_ascii_case(name)));
        if let Some(name) = audit_pass {
            match compile_pack_fragment_pass(pack, name) {
                Ok(compiled) => {
                    let wgsl_len = compiled.wgsl.len();
                    let unmapped = compiled.unmapped_uniforms.clone();
                    let mrt = compiled.output_locations.len().clamp(1, 2);
                    match self.build_pipeline(device, compiled, wgpu::TextureFormat::Rgba16Float, mrt) {
                        Ok(pipe) => {
                            self.statuses.push(IrisPassStatus {
                                pass_name: name.into(),
                                ok: true,
                                detail: format!("WGSL {wgsl_len}B · HDR {mrt}RT 运行"),
                                unmapped_uniforms: unmapped,
                            });
                            self.composite_pipeline = Some(pipe);
                        }
                        Err(msg) => {
                            self.statuses.push(IrisPassStatus {
                                pass_name: name.into(),
                                ok: false,
                                detail: format!("wgpu 管线错误: {msg}"),
                                unmapped_uniforms: unmapped,
                            });
                        }
                    }
                }
                Err(err) => {
                    self.statuses.push(IrisPassStatus {
                        pass_name: name.into(),
                        ok: false,
                        detail: format!("{}: {}", err.stage, short_err(&err.message)),
                        unmapped_uniforms: err.unmapped_uniforms,
                    });
                }
            }
        }

        // 2. Final pass (outputs directly to viewport surface format).
        match compile_pack_fragment_pass(pack, "final") {
            Ok(compiled) => {
                let wgsl_len = compiled.wgsl.len();
                let unmapped = compiled.unmapped_uniforms.clone();
                match self.build_pipeline(device, compiled, self.format, 1) {
                    Ok(pipe) => {
                        self.statuses.push(IrisPassStatus {
                            pass_name: "final".into(),
                            ok: true,
                            detail: format!("WGSL {wgsl_len}B · 已建管线运行"),
                            unmapped_uniforms: unmapped,
                        });
                        self.final_pipeline = Some(pipe);
                    }
                    Err(msg) => {
                        self.statuses.push(IrisPassStatus {
                            pass_name: "final".into(),
                            ok: false,
                            detail: format!("wgpu 管线错误: {msg}"),
                            unmapped_uniforms: unmapped,
                        });
                    }
                }
            }
            Err(err) => {
                self.statuses.push(IrisPassStatus {
                    pass_name: "final".into(),
                    ok: false,
                    detail: format!("{}: {}", err.stage, short_err(&err.message)),
                    unmapped_uniforms: err.unmapped_uniforms,
                });
            }
        }
    }

    pub fn has_live_final(&self) -> bool {
        self.final_pipeline.is_some()
    }

    pub fn has_live_chain(&self) -> bool {
        self.composite_pipeline.is_some() && self.final_pipeline.is_some()
    }

    pub fn statuses(&self) -> &[IrisPassStatus] {
        &self.statuses
    }

    pub fn status_summary(&self) -> String {
        if self.statuses.is_empty() {
            return "未编译".into();
        }
        let ok = self.statuses.iter().filter(|s| s.ok).count();
        if self.has_live_chain() {
            format!("实时双 pass HDR 运行 ({ok}/{})", self.statuses.len())
        } else if self.has_live_final() {
            format!("单 pass 运行 ({ok}/{})", self.statuses.len())
        } else {
            format!("编译未通过 ({ok}/{}) · 已回退", self.statuses.len())
        }
    }

    fn ensure_ping_pong(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        let w = w.max(1);
        let h = h.max(1);
        if self.ping_pong.as_ref().is_some_and(|p| p.width == w && p.height == h) {
            return;
        }
        let make = |label| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (_colortex0, colortex0_view) = make("iris_colortex0_hdr");
        let (_colortex1, colortex1_view) = make("iris_colortex1_hdr");
        self.ping_pong = Some(PingPongTargets {
            width: w,
            height: h,
            _colortex0,
            colortex0_view,
            _colortex1,
            colortex1_view,
        });
    }

    /// Execute the live compiled shaderpack chain (`composite*` HDR ping-pong -> `final` -> screen).
    /// Returns `true` if a real compiled shaderpack pass executed, `false` to fall back.
    #[allow(clippy::too_many_arguments, reason = "Explicit render pass inputs matching World3DRenderer")]
    pub fn execute_chain(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scene_view: &wgpu::TextureView,
        dest_view: &wgpu::TextureView,
        viewport_rect: (u32, u32, u32, u32),
        uniforms: &IrisUniforms,
    ) -> bool {
        if self.final_pipeline.is_none() {
            return false;
        }
        let (vx, vy, vw, vh) = viewport_rect;
        if vw == 0 || vh == 0 {
            return false;
        }
        queue.write_buffer(&self.ubo, 0, bytemuck::bytes_of(uniforms));

        let mut ran_composite = false;
        let mut composite_mrt = 1usize;
        if self.composite_pipeline.is_some() {
            self.ensure_ping_pong(device, vw, vh);
            if let (Some(comp), Some(pp)) = (self.composite_pipeline.as_ref(), self.ping_pong.as_ref()) {
                composite_mrt = comp.color_targets;
                let mut entries = Vec::with_capacity(2 + comp.active_textures.len());
                if comp.has_ubo {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.ubo.as_entire_binding(),
                    });
                }
                if comp.has_sampler {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    });
                }
                for (binding, tex_name) in &comp.active_textures {
                    let view = if tex_name.starts_with("depth") {
                        &self.fallback_depth_view
                    } else if tex_name == "colortex0" || tex_name == "colortex5" || tex_name.starts_with("gcolor") {
                        scene_view
                    } else {
                        &self.fallback_tex_view
                    };
                    entries.push(wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    });
                }
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("iris_composite_bg"),
                    layout: &comp.bgl,
                    entries: &entries,
                });
                let mut color_attachments = Vec::with_capacity(comp.color_targets);
                color_attachments.push(Some(wgpu::RenderPassColorAttachment {
                    view: &pp.colortex0_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                }));
                if comp.color_targets > 1 {
                    color_attachments.push(Some(wgpu::RenderPassColorAttachment {
                        view: &pp.colortex1_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    }));
                }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(&comp.pass_name),
                    color_attachments: &color_attachments,
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_viewport(0.0, 0.0, vw as f32, vh as f32, 0.0, 1.0);
                pass.set_pipeline(&comp.pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.draw(0..3, 0..1);
                ran_composite = true;
            }
        }

        let Some(fin) = self.final_pipeline.as_ref() else {
            return false;
        };
        let mut entries = Vec::with_capacity(2 + fin.active_textures.len());
        if fin.has_ubo {
            entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: self.ubo.as_entire_binding(),
            });
        }
        if fin.has_sampler {
            entries.push(wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            });
        }
        for (binding, tex_name) in &fin.active_textures {
            let view = if tex_name.starts_with("depth") {
                &self.fallback_depth_view
            } else if ran_composite && let Some(pp) = self.ping_pong.as_ref() {
                if tex_name == "colortex1" && composite_mrt > 1 {
                    &pp.colortex1_view
                } else {
                    &pp.colortex0_view
                }
            } else if tex_name.starts_with("colortex") || tex_name.starts_with("gcolor") {
                scene_view
            } else {
                &self.fallback_tex_view
            };
            entries.push(wgpu::BindGroupEntry {
                binding: *binding,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("iris_final_bg"),
            layout: &fin.bgl,
            entries: &entries,
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(&fin.pass_name),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dest_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(vx as f32, vy as f32, vw as f32, vh as f32, 0.0, 1.0);
        pass.set_scissor_rect(vx, vy, vw, vh);
        pass.set_pipeline(&fin.pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
        true
    }

    fn build_pipeline(
        &self,
        device: &wgpu::Device,
        compiled: IrisCompiledPass,
        target_format: wgpu::TextureFormat,
        color_targets: usize,
    ) -> Result<CompiledPipeline, String> {
        let wgsl = &compiled.wgsl;
        let has_ubo = wgsl.contains("@binding(0)");
        let has_sampler = wgsl.contains("@binding(1)");
        let active_textures: Vec<(u32, String)> = compiled
            .texture_bindings
            .iter()
            .filter(|(b, _)| wgsl.contains(&format!("@binding({b})")))
            .cloned()
            .collect();

        if compiled.input_locations.iter().any(|(loc, _, _)| *loc > 0) {
            return Err("pass expects extra varying inputs beyond fullscreen UV".into());
        }

        let mut bgl_entries = Vec::new();
        if has_ubo {
            bgl_entries.push(wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        if has_sampler {
            bgl_entries.push(wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        for (binding, _) in &active_textures {
            bgl_entries.push(wgpu::BindGroupLayoutEntry {
                binding: *binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
        }

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("iris_pass_bgl"),
            entries: &bgl_entries,
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("iris_pass_layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let fs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&compiled.pass_name),
            source: wgpu::ShaderSource::Wgsl(wgsl.clone().into()),
        });
        let targets: Vec<Option<wgpu::ColorTargetState>> = (0..color_targets.max(1))
            .map(|_| {
                Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            })
            .collect();
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&compiled.pass_name),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.vs_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &fs_module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Ok(CompiledPipeline {
            pass_name: compiled.pass_name,
            has_ubo,
            has_sampler,
            active_textures,
            color_targets: color_targets.max(1),
            bgl,
            pipeline,
        })
    }
}

fn short_err(s: &str) -> String {
    let one_line = s.replace('\n', " ");
    if one_line.chars().count() > 88 {
        let mut out: String = one_line.chars().take(85).collect();
        out.push_str("...");
        out
    } else {
        one_line
    }
}
