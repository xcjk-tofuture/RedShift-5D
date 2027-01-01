//! GPU post-processing pipeline executing Minecraft shaderpack configs
//! (`mc_shaderpack.rs`) over the rendered 3D tactical/FPS viewport.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};

use crate::render::mc_shaderpack::McShaderpackConfig;

const MC_POST_WGSL: &str = include_str!("mc_post.wgsl");

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct McPostUniform {
    screen_info: [f32; 4],
    grade: [f32; 4],
    bloom: [f32; 4],
    sun: [f32; 4],
    atmos: [f32; 4],
    shadow_tint: [f32; 4],
    highlight_tint: [f32; 4],
    // rgb = fog_color, w = depth_fog_scale
    fog_color: [f32; 4],
    // x = time_secs, y = weather_kind, z = weather_intensity, w = lightning_flash
    weather: [f32; 4],
    // x = daylight, y = twilight, z = sun_elevation, w = rain_dim
    celestial: [f32; 4],
    // Inverse view-projection for true 3D depth reconstruction (SSAO, exponential fog, godrays)
    inv_view_proj: [[f32; 4]; 4],
    // Previous frame view-projection for First-Person Camera Motion Blur reprojection
    prev_view_proj: [[f32; 4]; 4],
    // xyz = camera world eye position, w = ssao_strength
    eye_pos: [f32; 4],
    // x = motion_blur_strength, y = dof_strength, z = reserved, w = is_first_person (1.0 in 1P, 0.0 in RTS/3P)
    fps_lens: [f32; 4],
}

struct PostTargets {
    width: u32,
    height: u32,
    bloom_w: u32,
    bloom_h: u32,
    _scene_tex: wgpu::Texture,
    scene_view: wgpu::TextureView,
    _post_out_tex: wgpu::Texture,
    post_out_view: wgpu::TextureView,
    _scene_depth_tex: wgpu::Texture,
    scene_depth_view: wgpu::TextureView,
    fx_depth_copy_tex: wgpu::Texture,
    fx_depth_copy_view: wgpu::TextureView,
    _vm_depth_tex: wgpu::Texture,
    vm_depth_view: wgpu::TextureView,
    _bloom_a_tex: wgpu::Texture,
    bloom_a_view: wgpu::TextureView,
    _bloom_b_tex: wgpu::Texture,
    bloom_b_view: wgpu::TextureView,
    bg_extract: wgpu::BindGroup,
    bg_blur_h: wgpu::BindGroup,
    bg_blur_v: wgpu::BindGroup,
    bg_composite: wgpu::BindGroup,
    bg_fxaa_cas: wgpu::BindGroup,
}

pub struct McPostProcessor {
    format: wgpu::TextureFormat,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    depth_sampler: wgpu::Sampler,
    ubo_extract: wgpu::Buffer,
    ubo_blur_h: wgpu::Buffer,
    ubo_blur_v: wgpu::Buffer,
    ubo_composite: wgpu::Buffer,
    pipe_extract: wgpu::RenderPipeline,
    pipe_blur: wgpu::RenderPipeline,
    pipe_composite: wgpu::RenderPipeline,
    pipe_fxaa_cas: wgpu::RenderPipeline,
    targets: Option<PostTargets>,
    prev_view_proj: Option<Mat4>,
    prev_eye: Option<Vec3>,
    prev_is_fps: bool,
}

impl McPostProcessor {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mc_post.wgsl"),
            source: wgpu::ShaderSource::Wgsl(MC_POST_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mc_post_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mc_post_layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let make_pipe = |label, entry, target_format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mc_post_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let depth_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mc_post_depth_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let make_ubo = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<McPostUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            format,
            bgl,
            sampler,
            depth_sampler,
            ubo_extract: make_ubo("mc_post_ubo_extract"),
            ubo_blur_h: make_ubo("mc_post_ubo_blur_h"),
            ubo_blur_v: make_ubo("mc_post_ubo_blur_v"),
            ubo_composite: make_ubo("mc_post_ubo_composite"),
            pipe_extract: make_pipe("mc_post_extract", "fs_bloom_extract", wgpu::TextureFormat::Rgba16Float),
            pipe_blur: make_pipe("mc_post_blur", "fs_bloom_blur", wgpu::TextureFormat::Rgba16Float),
            pipe_composite: make_pipe("mc_post_composite", "fs_mc_composite", format),
            pipe_fxaa_cas: make_pipe("mc_post_fxaa_cas", "fs_fxaa_cas", format),
            targets: None,
            prev_view_proj: None,
            prev_eye: None,
            prev_is_fps: false,
        }
    }

    /// Ensure offscreen targets match the current viewport dimensions `(vw, vh)`
    /// and return `(scene_color_view, scene_depth_view)` that the 3D scene should render into.
    pub fn ensure_scene_targets(
        &mut self,
        device: &wgpu::Device,
        vw: u32,
        vh: u32,
    ) -> (&wgpu::TextureView, &wgpu::TextureView) {
        let vw = vw.max(1);
        let vh = vh.max(1);
        let needs_rebuild = self
            .targets
            .as_ref()
            .is_none_or(|t| t.width != vw || t.height != vh);
        if needs_rebuild {
            if self.targets.take().is_some() {
                // Reclaim previous full-screen HDR/depth targets on Vulkan/DX12 before allocating
                // the new set so resizing/switching never spikes 2x VRAM on 2GB/4GB GPUs.
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            let bloom_w = (vw / 2).max(1);
            let bloom_h = (vh / 2).max(1);
            let make_tex = |label, w, h, fmt| {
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
                    format: fmt,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                (tex, view)
            };
            // True 16-bit linear HDR offscreen scene target (preserves crisp highlights > 1.0 before bloom & tonemap)
            let (_scene_tex, scene_view) = make_tex("mc_post_scene_hdr", vw, vh, wgpu::TextureFormat::Rgba16Float);
            let (_post_out_tex, post_out_view) = make_tex("mc_post_out", vw, vh, self.format);
            let _scene_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mc_post_scene_depth"),
                size: wgpu::Extent3d {
                    width: vw,
                    height: vh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let scene_depth_view = _scene_depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
            // Snapshotted opaque scene depth copy for true hardware Depth-Buffer Soft Particles
            // (zero read+attachment aliasing across Vulkan/DX12/Metal!).
            let fx_depth_copy_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mc_post_fx_depth_copy"),
                size: wgpu::Extent3d {
                    width: vw,
                    height: vh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let fx_depth_copy_view = fx_depth_copy_tex.create_view(&wgpu::TextureViewDescriptor::default());
            // Dedicated first-person viewmodel depth target so clearing depth for the 1P gun
            // NEVER wipes `scene_depth_view` (which previously fooled mc_post into treating
            // foreground trees/buildings as sky and slapping a white horizon bar across them!).
            let _vm_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mc_post_vm_depth"),
                size: wgpu::Extent3d {
                    width: vw,
                    height: vh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let vm_depth_view = _vm_depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
            // True 16-bit HDR linear bloom targets (prevents 8-bit highlight clipping)
            let (_bloom_a_tex, bloom_a_view) =
                make_tex("mc_post_bloom_a_hdr", bloom_w, bloom_h, wgpu::TextureFormat::Rgba16Float);
            let (_bloom_b_tex, bloom_b_view) =
                make_tex("mc_post_bloom_b_hdr", bloom_w, bloom_h, wgpu::TextureFormat::Rgba16Float);
            let make_bg = |label, ubo: &wgpu::Buffer, v1: &wgpu::TextureView, v2: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &self.bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: ubo.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(v1),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(v2),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&scene_depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::TextureView(&vm_depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::Sampler(&self.depth_sampler),
                        },
                    ],
                })
            };
            let bg_extract = make_bg("mc_post_bg_extract", &self.ubo_extract, &scene_view, &bloom_b_view);
            let bg_blur_h = make_bg("mc_post_bg_blur_h", &self.ubo_blur_h, &scene_view, &bloom_a_view);
            let bg_blur_v = make_bg("mc_post_bg_blur_v", &self.ubo_blur_v, &scene_view, &bloom_b_view);
            let bg_composite = make_bg("mc_post_bg_composite", &self.ubo_composite, &scene_view, &bloom_a_view);
            let bg_fxaa_cas = make_bg("mc_post_bg_fxaa_cas", &self.ubo_composite, &post_out_view, &bloom_a_view);
            self.targets = Some(PostTargets {
                width: vw,
                height: vh,
                bloom_w,
                bloom_h,
                _scene_tex,
                scene_view,
                _post_out_tex,
                post_out_view,
                _scene_depth_tex,
                scene_depth_view,
                fx_depth_copy_tex,
                fx_depth_copy_view,
                _vm_depth_tex,
                vm_depth_view,
                _bloom_a_tex,
                bloom_a_view,
                _bloom_b_tex,
                bloom_b_view,
                bg_extract,
                bg_blur_h,
                bg_blur_v,
                bg_composite,
                bg_fxaa_cas,
            });
        }
        let t = self.targets.as_ref().expect("targets initialized");
        (&t.scene_view, &t.scene_depth_view)
    }

    /// Return the render target surface format configured on this post-processor.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Return the current offscreen `(scene_color_view, scene_depth_view)`.
    pub fn scene_views(&self) -> Option<(&wgpu::TextureView, &wgpu::TextureView)> {
        self.targets
            .as_ref()
            .map(|t| (&t.scene_view, &t.scene_depth_view))
    }

    /// Return the dedicated first-person viewmodel depth view (isolated from `scene_depth_view`).
    pub fn vm_depth_view(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.vm_depth_view)
    }

    /// Snapshot opaque scene depth into `fx_depth_copy_tex` so `fs_fx_soft_smoke` can run
    /// true depth-buffer Soft Particle fading without read+write attachment conflicts.
    pub fn copy_scene_depth_for_fx(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some(t) = self.targets.as_ref() else {
            return;
        };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &t._scene_depth_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::DepthOnly,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &t.fx_depth_copy_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::DepthOnly,
            },
            wgpu::Extent3d {
                width: t.width,
                height: t.height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Return the snapshotted opaque depth view + its `(w, h)` size for soft-particle binding.
    pub fn fx_depth_copy_view(&self) -> Option<((u32, u32), &wgpu::TextureView)> {
        self.targets
            .as_ref()
            .map(|t| ((t.width, t.height), &t.fx_depth_copy_view))
    }

    /// Return the graded/bloomed `McPostProcessor` output view for chaining real Iris passes.
    pub fn post_out_view(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.post_out_view)
    }

    /// Execute Bloom extract/blur and final MC shaderpack composite onto `dest_view`
    /// restricted to `viewport_rect = (vx, vy, vw, vh)`.
    #[allow(clippy::too_many_arguments, reason = "Explicit per-frame uniform snapshot passed straight from World3DRenderer")]
    pub fn execute(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dest_view: &wgpu::TextureView,
        viewport_rect: (u32, u32, u32, u32),
        view_proj: Mat4,
        inv_view_proj: Mat4,
        eye_pos: [f32; 4],
        water_level: f32,
        sun_dir: [f32; 4],
        time_secs: f32,
        weather_kind: f32,
        weather_intensity: f32,
        lightning_flash: f32,
        mc_sky: [f32; 4],
        mc_sun_pos: [f32; 4],
        mc_light_col: [f32; 4],
        fog_tint: [f32; 3],
        theater: f32,
        is_first_person: bool,
        pack: &McShaderpackConfig,
        user_lighting: &crate::render::mc_shaderpack::UserLightingConfig,
    ) {
        let Some(t) = self.targets.as_ref() else {
            return;
        };
        let (vx, vy, vw, vh) = viewport_rect;
        if vw == 0 || vh == 0 {
            return;
        }
        // Track previous-frame camera matrix cleanly for First-Person Motion Blur;
        // reset immediately on RTS<->FPS switches or large camera teleports (> 4.5 cells) so there is zero smear!
        let cur_eye = Vec3::new(eye_pos[0], eye_pos[1], eye_pos[2]);
        let jumped = self
            .prev_eye
            .is_none_or(|pe| pe.distance_squared(cur_eye) > 4.5 * 4.5);
        let prev_vp = if is_first_person && self.prev_is_fps && !jumped {
            self.prev_view_proj.unwrap_or(view_proj)
        } else {
            view_proj
        };
        self.prev_view_proj = Some(view_proj);
        self.prev_eye = Some(cur_eye);
        self.prev_is_fps = is_first_person;
        // Project active celestial body (Sun by day, Moon by night) onto screen UV for light shafts.
        let celestial_dir = if mc_sun_pos[3] >= -0.04 {
            Vec3::new(mc_sun_pos[0], mc_sun_pos[1], mc_sun_pos[2])
        } else {
            Vec3::new(-mc_sun_pos[0], -mc_sun_pos[1], -mc_sun_pos[2])
        };
        let sun_v = if celestial_dir.length_squared() > 1e-4 {
            celestial_dir.normalize()
        } else {
            Vec3::new(sun_dir[0], sun_dir[1], sun_dir[2]).normalize_or(Vec3::Y)
        };
        let clip = view_proj * Vec4::new(sun_v.x * 1000.0, sun_v.y * 1000.0, sun_v.z * 1000.0, 1.0);
        let (sun_uv, sun_vis) = if clip.w > 0.01 {
            let ndc = clip.truncate() / clip.w;
            let uv = [ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5];
            let dist_off = ((uv[0] - 0.5).abs() - 0.45).max(0.0)
                .hypot(((uv[1] - 0.5).abs() - 0.45).max(0.0));
            let vis = (1.0 - dist_off * 1.4).clamp(0.0, 1.0);
            (uv, vis)
        } else {
            ([0.5, 0.15], 0.0)
        };

        let rain_dim = if weather_kind > 0.5 && theater <= 3.5 {
            let w_int = weather_intensity.clamp(0.0, 1.0);
            let t = (w_int / 0.25).clamp(0.0, 1.0);
            let curve = t * t * (3.0 - 2.0 * t) * (0.76 + 0.24 * w_int);
            let base = if weather_kind > 1.5 && weather_kind < 2.5 {
                0.98
            } else if weather_kind >= 2.5 || (theater - 1.0).abs() < 0.25 {
                0.74
            } else {
                0.84
            };
            (base * curve).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let is_srgb = if self.format.is_srgb() { 1.0 } else { 0.0 };
        let base_ssao = match pack.profile {
            crate::render::mc_shaderpack::McQualityProfile::Low => 0.28,
            crate::render::mc_shaderpack::McQualityProfile::Medium => 0.48,
            crate::render::mc_shaderpack::McQualityProfile::High => 0.80,
            crate::render::mc_shaderpack::McQualityProfile::Ultra => 1.00,
        };
        let ssao_str = if pack.profile == crate::render::mc_shaderpack::McQualityProfile::Low
            && (user_lighting.ssao_scale - 1.0).abs() < 0.01
        {
            0.0
        } else {
            (base_ssao * user_lighting.ssao_scale).clamp(0.0, 1.50)
        };
        let base = McPostUniform {
            screen_info: [1.0 / t.width as f32, 1.0 / t.height as f32, is_srgb, pack.tonemap.as_f32()],
            grade: [pack.exposure, pack.contrast, pack.saturation, pack.vibrance],
            bloom: [
                if pack.bloom_enabled { pack.bloom_strength } else { 0.0 },
                pack.bloom_threshold,
                pack.bloom_radius,
                if user_lighting.fxaa_enabled { 1.0 } else { 0.0 },
            ],
            sun: [
                sun_uv[0],
                sun_uv[1],
                sun_vis * (1.0 - rain_dim * 1.45).clamp(0.0, 1.0),
                if pack.light_shafts_enabled { pack.light_shaft_strength } else { 0.0 },
            ],
            atmos: [pack.fog_density, pack.vignette_strength, pack.sharpen_strength, pack.sun_glow],
            shadow_tint: [pack.shadow_tint[0], pack.shadow_tint[1], pack.shadow_tint[2], theater],
            highlight_tint: [mc_light_col[0], mc_light_col[1], mc_light_col[2], mc_light_col[3]],
            fog_color: [fog_tint[0], fog_tint[1], fog_tint[2], water_level],
            weather: [
                time_secs,
                weather_kind,
                weather_intensity,
                lightning_flash,
            ],
            celestial: [mc_sky[1], mc_sky[2], mc_sun_pos[3], rain_dim],
            inv_view_proj: inv_view_proj.to_cols_array_2d(),
            prev_view_proj: prev_vp.to_cols_array_2d(),
            eye_pos: [eye_pos[0], eye_pos[1], eye_pos[2], ssao_str],
            fps_lens: [
                if is_first_person { pack.motion_blur_strength } else { 0.0 },
                if is_first_person { pack.dof_strength } else { 0.0 },
                user_lighting.gamma.clamp(0.5, 2.0),
                if is_first_person { 1.0 } else { 0.0 },
            ],
        };
        let mut blur_h = base;
        blur_h.bloom[3] = 1.0;
        let mut blur_v = base;
        blur_v.bloom[3] = 0.0;
        queue.write_buffer(&self.ubo_extract, 0, bytemuck::bytes_of(&base));
        queue.write_buffer(&self.ubo_blur_h, 0, bytemuck::bytes_of(&blur_h));
        queue.write_buffer(&self.ubo_blur_v, 0, bytemuck::bytes_of(&blur_v));
        queue.write_buffer(&self.ubo_composite, 0, bytemuck::bytes_of(&base));

        let run_bloom = pack.bloom_enabled && pack.bloom_strength > 0.002
            || (pack.light_shafts_enabled && pack.light_shaft_strength > 0.004);
        if run_bloom {
            let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mc_post_bloom_extract"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.bloom_a_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_viewport(0.0, 0.0, t.bloom_w as f32, t.bloom_h as f32, 0.0, 1.0);
            p.set_pipeline(&self.pipe_extract);
            p.set_bind_group(0, &t.bg_extract, &[]);
            p.draw(0..3, 0..1);
            drop(p);

            let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mc_post_bloom_blur_h"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.bloom_b_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_viewport(0.0, 0.0, t.bloom_w as f32, t.bloom_h as f32, 0.0, 1.0);
            p.set_pipeline(&self.pipe_blur);
            p.set_bind_group(0, &t.bg_blur_h, &[]);
            p.draw(0..3, 0..1);
            drop(p);

            let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mc_post_bloom_blur_v"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.bloom_a_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_viewport(0.0, 0.0, t.bloom_w as f32, t.bloom_h as f32, 0.0, 1.0);
            p.set_pipeline(&self.pipe_blur);
            p.set_bind_group(0, &t.bg_blur_v, &[]);
            p.draw(0..3, 0..1);
        }

        // Pass 3: HDR SSAO + depth aerial fog + bloom + godrays + tonemap + weather -> post_out_view
        {
            let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mc_post_composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.post_out_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_viewport(0.0, 0.0, t.width as f32, t.height as f32, 0.0, 1.0);
            p.set_pipeline(&self.pipe_composite);
            p.set_bind_group(0, &t.bg_composite, &[]);
            p.draw(0..3, 0..1);
        }

        // Pass 4: FXAA 3.11 Quality Anti-Aliasing + AMD CAS Contrast-Adaptive Sharpening -> dest_view
        let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mc_post_fxaa_cas"),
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
        p.set_viewport(vx as f32, vy as f32, vw as f32, vh as f32, 0.0, 1.0);
        p.set_scissor_rect(vx, vy, vw, vh);
        p.set_pipeline(&self.pipe_fxaa_cas);
        p.set_bind_group(0, &t.bg_fxaa_cas, &[]);
        p.draw(0..3, 0..1);
    }
}
