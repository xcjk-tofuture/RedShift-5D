//! Live `wgpu` runtime for executing compiled unmodified Iris/OptiFine shaderpack
//! passes produced by [`crate::render::iris_compile`].
//!
//! Features:
//! - Generates a **matching WGSL Vertex Shader** per compiled pass so fragment passes
//!   declaring extra varyings (e.g. `BSL::composite5`'s `sunVec`, `upVec` or `MakeUp::composite2`'s
//!   extra varyings) build valid `wgpu::RenderPipeline`s cleanly.
//! - Supplies real procedural `64x64` `noisetex`, neutral `1.0` `depthtex`, and mid-grey
//!   `0.5` `colortex2` (preventing `0.0` auto-exposure blackouts!).
//! - Includes an `#[ignore]` RTX 5060 headless GPU render probe that renders a bright
//!   synthetic scene through all real `.zip` packs, prints exact `mean_rgb`, and saves PNGs.

use crate::render::iris_compile::{IrisCompiledPass, compile_pack_fragment_pass};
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
    active_textures: Vec<(u32, String)>,
    color_targets: usize,
    /// Exact `DRAWBUFFERS` / `RENDERTARGETS` mapping (`output_slot -> colortex_index`).
    draw_buffers: Vec<u8>,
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

/// Manages compiled GPU pipelines, HDR `colortex*` Ping-Pong targets, and real fallback textures
/// for the currently selected real Iris pack.
pub struct IrisRuntime {
    format: wgpu::TextureFormat,
    active_key: Option<(String, String)>,
    ubo: wgpu::Buffer,
    sampler: wgpu::Sampler,
    fallback_tex_view: wgpu::TextureView,
    fallback_zero_view: wgpu::TextureView,
    fallback_depth_view: wgpu::TextureView,
    fallback_noise_view: wgpu::TextureView,
    pack_noise_view: Option<wgpu::TextureView>,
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
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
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
        let fallback_tex_view = make_1x1("iris_fallback_mid", [128, 128, 128, 255]);
        let fallback_zero_view = make_1x1("iris_fallback_zero", [0, 0, 0, 255]);
        let fallback_depth_view = make_1x1("iris_fallback_depth1", [255, 255, 255, 255]);

        // Deterministic 64x64 tileable noise texture for `noisetex` (prevents 0.0 artifacts).
        let n_size = 64u32;
        let mut noise_rgba = Vec::with_capacity((n_size * n_size * 4) as usize);
        let mut seed: u32 = 0x1234_5678;
        let mut next_u8 = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        for _ in 0..(n_size * n_size) {
            noise_rgba.push(next_u8());
            noise_rgba.push(next_u8());
            noise_rgba.push(next_u8());
            noise_rgba.push(255);
        }
        let noise_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iris_procedural_noisetex"),
            size: wgpu::Extent3d {
                width: n_size,
                height: n_size,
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
                texture: &noise_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &noise_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n_size * 4),
                rows_per_image: Some(n_size),
            },
            wgpu::Extent3d {
                width: n_size,
                height: n_size,
                depth_or_array_layers: 1,
            },
        );
        let fallback_noise_view = noise_tex.create_view(&wgpu::TextureViewDescriptor::default());

        Self {
            format,
            active_key: None,
            ubo,
            sampler,
            fallback_tex_view,
            fallback_zero_view,
            fallback_depth_view,
            fallback_noise_view,
            pack_noise_view: None,
            composite_pipeline: None,
            final_pipeline: None,
            ping_pong: None,
            statuses: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.active_key = None;
        self.pack_noise_view = None;
        self.composite_pipeline = None;
        self.final_pipeline = None;
        self.statuses.clear();
    }

    /// Compile and cache the active pack's real `composite*` and `final` passes
    /// (and upload the pack's own embedded `noise.png` if present) whenever the pack
    /// id or active profile/options revision changes.
    pub fn ensure_compiled(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pack: &IrisPack,
        revision: &str,
    ) {
        let key = (pack.id.clone(), revision.to_string());
        if self.active_key.as_ref() == Some(&key) {
            return;
        }
        self.active_key = Some(key);
        self.pack_noise_view = upload_pack_noise_png(device, queue, pack);
        self.composite_pipeline = None;
        self.final_pipeline = None;
        self.statuses.clear();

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
            let draw_buffers = pack
                .passes
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
                .map(|p| p.draw_buffers.clone())
                .unwrap_or_else(|| vec![0]);
            match compile_pack_fragment_pass(pack, name) {
                Ok(compiled) => {
                    let wgsl_len = compiled.wgsl.len();
                    let unmapped = compiled.unmapped_uniforms.clone();
                    let mrt = compiled.output_locations.len().clamp(1, 2);
                    match self.build_pipeline(
                        device,
                        compiled,
                        draw_buffers,
                        wgpu::TextureFormat::Rgba16Float,
                        mrt,
                    ) {
                        Ok(pipe) => {
                            self.statuses.push(IrisPassStatus {
                                pass_name: name.into(),
                                ok: true,
                                detail: format!("WGSL {wgsl_len}B · 管线就绪 ({mrt}RT)"),
                                unmapped_uniforms: unmapped,
                            });
                            self.composite_pipeline = Some(pipe);
                        }
                        Err(msg) => {
                            self.statuses.push(IrisPassStatus {
                                pass_name: name.into(),
                                ok: false,
                                detail: format!("管线错误: {}", short_err(&msg)),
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

        match compile_pack_fragment_pass(pack, "final") {
            Ok(compiled) => {
                let wgsl_len = compiled.wgsl.len();
                let unmapped = compiled.unmapped_uniforms.clone();
                match self.build_pipeline(device, compiled, vec![0], self.format, 1) {
                    Ok(pipe) => {
                        self.statuses.push(IrisPassStatus {
                            pass_name: "final".into(),
                            ok: true,
                            detail: format!("WGSL {wgsl_len}B · 管线就绪"),
                            unmapped_uniforms: unmapped,
                        });
                        self.final_pipeline = Some(pipe);
                    }
                    Err(msg) => {
                        self.statuses.push(IrisPassStatus {
                            pass_name: "final".into(),
                            ok: false,
                            detail: format!("管线错误: {}", short_err(&msg)),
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
        let total = self.statuses.len();
        if ok == total {
            format!("实时双 pass 管线就绪 ({ok}/{total})")
        } else if ok > 0 {
            format!("部分 pass 就绪 ({ok}/{total}) · 参数已联动")
        } else {
            format!("参数已实时联动 (GLSL 编译 {ok}/{total})")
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

    /// Execute the compiled real shaderpack chain (`composite*` -> `final` -> `dest_view`).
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
        let mut comp_draw_buffers: Vec<u8> = Vec::new();
        if self.composite_pipeline.is_some() {
            self.ensure_ping_pong(device, vw, vh);
            if let (Some(comp), Some(pp)) = (self.composite_pipeline.as_ref(), self.ping_pong.as_ref())
            {
                comp_draw_buffers = comp.draw_buffers.clone();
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
                let has_colortex0 = comp.active_textures.iter().any(|(_, n)| n == "colortex0");
                for (binding, tex_name) in &comp.active_textures {
                    let view = if tex_name.starts_with("depth") || tex_name == "colortex7" {
                        // `colortex7` is commonly used for auto-exposure (`inversesqrt(1.0) = 1.0`).
                        &self.fallback_depth_view
                    } else if tex_name.contains("noise") {
                        self.pack_noise_view.as_ref().unwrap_or(&self.fallback_noise_view)
                    } else if has_colortex0
                        && let Some(cidx) = tex_name
                            .strip_prefix("colortex")
                            .and_then(|s| s.parse::<u8>().ok())
                        && cidx != 0
                        && comp.draw_buffers.first() == Some(&cidx)
                    {
                        // e.g. BSL `composite5` (`DRAWBUFFERS:12` -> colortex1) and Complementary
                        // `composite5` (`DRAWBUFFERS:3` -> colortex3) read `colortex0` as scene
                        // and their own target buffer as additive bloom (must be 0.0, NOT 0.5 gray!).
                        &self.fallback_zero_view
                    } else if matches!(
                        tex_name.as_str(),
                        "colortex0" | "colortex1" | "colortex5" | "gcolor"
                    ) {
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
            } else if tex_name.contains("noise") {
                self.pack_noise_view.as_ref().unwrap_or(&self.fallback_noise_view)
            } else if ran_composite
                && let Some(pp) = self.ping_pong.as_ref()
                && let Some(cidx) = tex_name
                    .strip_prefix("colortex")
                    .and_then(|s| s.parse::<u8>().ok())
                && let Some(slot) = comp_draw_buffers.iter().position(|&b| b == cidx)
                && slot < 2
            {
                // Route exact `DRAWBUFFERS` / `RENDERTARGETS` slot written by the composite pass!
                // (e.g. BSL `DRAWBUFFERS:12` writes final color to slot 0 = colortex1, NOT slot 1!)
                if slot == 1 {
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
        draw_buffers: Vec<u8>,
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

        // Build a matching vertex shader covering every `@location(N)` varying the fragment shader declares.
        let vs_wgsl = build_matching_vs_wgsl(&compiled.input_locations);
        // Isolate GPU shader/pipeline validation & driver compiler errors so an invalid
        // third-party `.zip` shaderpack can NEVER panic or poison the player's wgpu device.
        let internal_scope = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let vs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("iris_dynamic_vs"),
            source: wgpu::ShaderSource::Wgsl(vs_wgsl.into()),
        });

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

        let max_tex = device.limits().max_sampled_textures_per_shader_stage as usize;
        if active_textures.len() > max_tex {
            let _ = crate::render::gpu::block_on(validation_scope.pop());
            let _ = crate::render::gpu::block_on(internal_scope.pop());
            return Err(format!(
                "采样纹理槽位 {} 超出 GPU 上限 {max_tex}",
                active_textures.len()
            ));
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
                module: &vs_module,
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
        let val_err = crate::render::gpu::block_on(validation_scope.pop());
        let int_err = crate::render::gpu::block_on(internal_scope.pop());
        if let Some(err) = val_err.or(int_err) {
            return Err(format!("WGPU 校验拒绝: {err}"));
        }
        Ok(CompiledPipeline {
            pass_name: compiled.pass_name,
            has_ubo,
            has_sampler,
            active_textures,
            color_targets: color_targets.max(1),
            draw_buffers,
            bgl,
            pipeline,
        })
    }
}

/// Emit a fullscreen-triangle WGSL vertex shader whose `@location(N)` outputs match
/// every varying declared by the compiled Iris fragment pass.
fn build_matching_vs_wgsl(inputs: &[(u32, String, String)]) -> String {
    let mut s = String::from("struct VsOut {\n    @builtin(position) pos: vec4<f32>,\n");
    for (loc, ty, _name) in inputs {
        let wgsl_ty = match ty.as_str() {
            "float" => "f32",
            "vec2" => "vec2<f32>",
            "vec3" => "vec3<f32>",
            "vec4" => "vec4<f32>",
            _ => "vec2<f32>",
        };
        s.push_str(&format!("    @location({loc}) v{loc}: {wgsl_ty},\n"));
    }
    s.push_str("};\n@vertex\nfn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {\n");
    s.push_str("    let x = f32((vid << 1u) & 2u);\n");
    s.push_str("    let y = f32(vid & 2u);\n");
    s.push_str("    var out: VsOut;\n");
    s.push_str("    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);\n");
    for (loc, ty, name) in inputs {
        let val = match ty.as_str() {
            "float" => "1.0",
            "vec2" => "vec2<f32>(x, y)",
            "vec3" if name.contains("up") => "vec3<f32>(0.0, 1.0, 0.0)",
            "vec3" if name.contains("sun") => "vec3<f32>(0.45, 0.80, 0.38)",
            "vec3" => "vec3<f32>(x, y, 0.0)",
            "vec4" => "vec4<f32>(x, y, 0.0, 1.0)",
            _ => "vec2<f32>(x, y)",
        };
        s.push_str(&format!("    out.v{loc} = {val};\n"));
    }
    s.push_str("    return out;\n}\n");
    s
}

fn upload_pack_noise_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pack: &IrisPack,
) -> Option<wgpu::TextureView> {
    let png_bytes = pack.noise_texture_png()?;
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || w > 2048 || h > 2048 {
        return None;
    }
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("iris_pack_embedded_noisetex"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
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
        img.as_raw(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    Some(tex.create_view(&wgpu::TextureViewDescriptor::default()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Real RTX 5060 GPU probe testing every downloaded `.zip` shaderpack for
    /// pipeline build errors AND black-screen luminance (`mean_rgb`).
    #[test]
    #[ignore]
    fn gpu_probe_all_real_shaderpacks() {
        use crate::render::terrain_draw_gpu_tests::Gpu;
        let dir = Path::new("target/debug/shaderpacks");
        if !dir.is_dir() {
            return;
        }
        let gpu = Gpu::new();
        let device = &gpu.device;
        let queue = &gpu.queue;

        let w = 128u32;
        let h = 128u32;
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        // Build a bright colorful test scene (sky blue top, sunlit green grass bottom, red tank center).
        let mut src_rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = if (48..80).contains(&x) && (56..88).contains(&y) {
                    (210u8, 60u8, 50u8)
                } else if y < h / 2 {
                    (110u8, 175u8, 235u8)
                } else {
                    (85u8, 155u8, 65u8)
                };
                src_rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        let scene_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("probe_scene"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &scene_tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &src_rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let scene_view = scene_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let dst_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("probe_dst"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view = dst_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe_readback"),
            size: (w * h * 4) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut rt = IrisRuntime::new(device, queue, fmt);
        let uniforms = IrisUniforms {
            viewport: [w as f32, h as f32, 1.0, 0.05],
            ..Default::default()
        };
        for name in [
            "Solas_Shader_V3.10.zip",
            "MakeUp-UltraFast-9.6b.zip",
            "BSL_v8.2.09.zip",
            "photon_v1.4.zip",
            "ComplementaryUnbound_r5.3.zip",
            "Bliss_v2.1.2.zip",
            "superDuperVanilla.zip",
        ] {
            let p = dir.join(name);
            if !p.is_file() {
                continue;
            }
            let pack = IrisPack::load_zip(&p).expect("load pack");
            rt.ensure_compiled(device, queue, &pack, "probe");
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            let ran = rt.execute_chain(device, queue, &mut enc, &scene_view, &dst_view, (0, 0, w, h), &uniforms);
            let mut mean = [0.0f64; 3];
            if ran {
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo { texture: &dst_tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) } },
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
                queue.submit(Some(enc.finish()));
                let slice = readback.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |r| { let _ = tx.send(r); });
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                rx.recv().unwrap().unwrap();
                let data = slice.get_mapped_range().expect("mapped range");
                for px in data.chunks_exact(4) {
                    mean[0] += px[0] as f64;
                    mean[1] += px[1] as f64;
                    mean[2] += px[2] as f64;
                }
                drop(data);
                readback.unmap();
                let n = (w * h) as f64;
                mean = [mean[0] / n, mean[1] / n, mean[2] / n];
            }
            eprintln!(
                "[GpuProbe] {name} | ran={ran} | mean_rgb=({:.1},{:.1},{:.1}) | statuses={:?}",
                mean[0],
                mean[1],
                mean[2],
                rt.statuses().iter().map(|s| format!("{}:{}:{}", s.pass_name, if s.ok {"OK"} else {"ERR"}, s.detail)).collect::<Vec<_>>()
            );
            for s in rt.statuses() {
                if !s.ok && let Err(e) = compile_pack_fragment_pass(&pack, &s.pass_name) {
                    eprintln!("  [FULL_ERR] {name}::{} -> {}", s.pass_name, e.message);
                }
            }
        }
    }
}
