//! Live `wgpu` runtime for executing compiled unmodified Iris/OptiFine shaderpack
//! fragment passes produced by [`crate::render::iris_compile`].
//!
//! Honest status reporting: every attempted pass records whether it compiled, validated,
//! and built a real `wgpu::RenderPipeline` — or the exact stage/message if it could not yet
//! be executed.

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
    _compiled: IrisCompiledPass,
    has_ubo: bool,
    has_sampler: bool,
    /// `(binding_index, glsl_texture_name)` actively referenced in the emitted WGSL.
    active_textures: Vec<(u32, String)>,
    bgl: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// Manages compiled GPU pipelines and fallback resources for the currently selected real Iris pack.
pub struct IrisRuntime {
    format: wgpu::TextureFormat,
    active_key: Option<(String, String)>,
    ubo: wgpu::Buffer,
    sampler: wgpu::Sampler,
    fallback_tex_view: wgpu::TextureView,
    vs_module: wgpu::ShaderModule,
    final_pipeline: Option<CompiledPipeline>,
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
        let fallback_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iris_fallback_1x1"),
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
                texture: &fallback_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0u8, 0, 0, 255],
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
        let fallback_tex_view = fallback_tex.create_view(&wgpu::TextureViewDescriptor::default());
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
            vs_module,
            final_pipeline: None,
            statuses: Vec::new(),
        }
    }

    /// Clear compiled state when no real `.zip` Iris pack is active.
    pub fn clear(&mut self) {
        self.active_key = None;
        self.final_pipeline = None;
        self.statuses.clear();
    }

    /// Compile and cache the active pack's real `final` pass (and audit key tonemapping pass)
    /// whenever the pack id or active profile/options revision changes.
    pub fn ensure_compiled(&mut self, device: &wgpu::Device, pack: &IrisPack, revision: &str) {
        let key = (pack.id.clone(), revision.to_string());
        if self.active_key.as_ref() == Some(&key) {
            return;
        }
        self.active_key = Some(key);
        self.final_pipeline = None;
        self.statuses.clear();

        // Always try compiling `final` first for live execution.
        match compile_pack_fragment_pass(pack, "final") {
            Ok(compiled) => {
                let wgsl_len = compiled.wgsl.len();
                let unmapped = compiled.unmapped_uniforms.clone();
                match self.build_pipeline(device, compiled) {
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

        // Also audit the pack's primary color-grading / tonemapping composite pass honestly.
        let audit_pass = ["composite14", "composite5", "composite7", "composite"]
            .into_iter()
            .find(|name| pack.passes.iter().any(|p| p.name.eq_ignore_ascii_case(name)));
        if let Some(name) = audit_pass {
            match compile_pack_fragment_pass(pack, name) {
                Ok(ok) => {
                    self.statuses.push(IrisPassStatus {
                        pass_name: name.into(),
                        ok: true,
                        detail: format!("WGSL {}B · 已校验（多 pass 串联待接）", ok.wgsl.len()),
                        unmapped_uniforms: ok.unmapped_uniforms,
                    });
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
    }

    pub fn has_live_final(&self) -> bool {
        self.final_pipeline.is_some()
    }

    pub fn statuses(&self) -> &[IrisPassStatus] {
        &self.statuses
    }

    pub fn status_summary(&self) -> String {
        if self.statuses.is_empty() {
            return "未编译".into();
        }
        let ok = self.statuses.iter().filter(|s| s.ok).count();
        format!(
            "真实 GLSL 编译: {ok}/{} pass 通过",
            self.statuses.len()
        )
    }

    /// Execute the live compiled real shaderpack `final` pass over `scene_view` into `dest_view`.
    /// Returns `true` if the real pass executed, `false` if the caller should fall back.
    pub fn execute_final(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scene_view: &wgpu::TextureView,
        dest_view: &wgpu::TextureView,
        viewport_rect: (u32, u32, u32, u32),
        uniforms: &IrisUniforms,
    ) -> bool {
        let Some(pipe) = self.final_pipeline.as_ref() else {
            return false;
        };
        let (vx, vy, vw, vh) = viewport_rect;
        if vw == 0 || vh == 0 {
            return false;
        }
        queue.write_buffer(&self.ubo, 0, bytemuck::bytes_of(uniforms));

        let mut entries = Vec::with_capacity(2 + pipe.active_textures.len());
        if pipe.has_ubo {
            entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: self.ubo.as_entire_binding(),
            });
        }
        if pipe.has_sampler {
            entries.push(wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            });
        }
        for (binding, tex_name) in &pipe.active_textures {
            let view = if tex_name.starts_with("colortex") || tex_name.starts_with("gcolor") {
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
            layout: &pipe.bgl,
            entries: &entries,
        });

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(&pipe.pass_name),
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
        pass.set_pipeline(&pipe.pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
        true
    }

    fn build_pipeline(
        &self,
        device: &wgpu::Device,
        compiled: IrisCompiledPass,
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

        // Require the fragment shader to only expect `@location(0)` UV from our fullscreen triangle VS.
        if compiled.input_locations.iter().any(|(loc, _, _)| *loc > 0) {
            return Err("fragment pass expects >1 varying inputs beyond fullscreen UV".into());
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
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Ok(CompiledPipeline {
            pass_name: compiled.pass_name.clone(),
            _compiled: compiled,
            has_ubo,
            has_sampler,
            active_textures,
            bgl,
            pipeline,
        })
    }
}

fn short_err(s: &str) -> String {
    let one_line = s.replace('\n', " ");
    if one_line.chars().count() > 96 {
        let mut out: String = one_line.chars().take(93).collect();
        out.push_str("...");
        out
    } else {
        one_line
    }
}
