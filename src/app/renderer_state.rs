//! Process-wide renderer owner (F12 `RendererState`): the GPU context,
//! batch renderer, per-frame GPU pools/targets, presentation passes, and the
//! process-lifetime rendering caches.
//!
//! Match-scoped visuals (atlases, shroud buffer, minimap) stay outside this
//! owner — they are rebuilt per map and belong to match presentation.

use crate::render::batch::BatchRenderer;
use crate::render::bit_font::BitFont;
use crate::render::gpu::GpuContext;

pub(crate) struct RendererState {
    pub(crate) gpu: GpuContext,
    pub(crate) batch_renderer: BatchRenderer,
    pub(crate) performance_overlay:
        crate::app::diagnostics::performance_overlay::PerformanceOverlay,
    pub(crate) terrain_draw_renderer: crate::render::terrain_draw::TerrainDrawRenderer,
    /// Logs each frame's render pass and submission counts while they are
    /// new or growing, for a player's log of a GPU that cannot keep up.
    pub(crate) pass_log: crate::app::presentation::render::FramePassLog,
    pub(crate) combat_light_renderer: crate::render::combat_light::CombatLightRenderer,
    /// Process GPU resources for the native final client-pixel shake copy.
    pub(crate) screen_presentation: crate::render::screen_presentation::ScreenPresentationPass,
    /// Reusable GPU instance buffers — avoids per-frame GPU buffer allocation.
    pub(crate) instance_pool: crate::render::batch::InstanceBufferPool,
    /// GPU depth texture for back-to-front depth ordering. Recreated on window resize.
    pub(crate) depth_view: wgpu::TextureView,
    /// Encoded-byte RGB565 presentation boundary for stock shell/loading surfaces.
    pub(crate) shell_surface_presenter: crate::render::shell_surface_present::ShellSurfacePresenter,
    /// The match zoom pass, present only while the Options zoom gives a factor
    /// above 1 for this window (`App::sync_zoom_pass`). Captures zoom only
    /// when their profile asks (`CapturePresentation`).
    pub(crate) upscale_pass: Option<crate::render::upscale_pass::UpscalePass>,
    /// Wheel zoom resolves the native world before adding screen-fixed UI.
    pub(crate) world_zoom_pass: Option<crate::render::upscale_pass::WorldZoomPass>,
    /// The sidebar's own surface, made by the first match frame and following
    /// the frame and the Sidebar size (`render_game`).
    pub(crate) sidebar_surface: Option<crate::app::presentation::sidebar_surface::SidebarSurface>,
    /// The active-game shells' own surface, made by the first one painted and
    /// following the frame (`in_game_shell::render_shell_frame`).
    pub(crate) in_game_shell_surface: Option<crate::render::scaled_copy::ScaledSurface>,
    /// Immutable one-pixel fill shared by the asset-independent status cards.
    pub(super) status_screen_fill: crate::render::batch::BatchTexture,
    /// The status cards' button glow: #CE0000 core fading to black.
    pub(crate) status_card_glow: crate::render::batch::BatchTexture,
    /// Every interface text's font: GAME.FNT, with the letters it lacks drawn
    /// in its style and the bundled fonts behind them, drawn in whole pixels.
    pub(crate) bit_font: BitFont,
    /// A zoomed match's text and cursor at the window's own pixels.
    pub(crate) window_ui: crate::app::presentation::window_ui::WindowUi,
    /// InitGame52C1EF..52C302's immutable GRFXTXT.SHP/PAL result surface.
    pub(crate) outcome_banner_art:
        Option<crate::app::presentation::outcome_banner::OutcomeBannerArt>,
    /// This frame's posed bodies: crash tilts and pitched rockets
    /// (`render::unit_pose_cache`). A `RefCell`: the unit and building
    /// visitors, alive at once over `&AppState`, pose bodies through it.
    pub(crate) vxl_pose_frame_cache:
        std::cell::RefCell<crate::render::unit_pose_cache::VxlPoseFrameCache>,
    /// Previous presented pre-cursor composition, retained for input-time
    /// screenshot parity.
    pub(crate) retail_screenshot_frame_cache: crate::render::screenshot::PresentedFrameCache,
    /// The finished terrain layer, kept while its inputs hold still.
    pub(crate) terrain_picture: crate::app::presentation::render::terrain_picture::TerrainPicture,
    /// gamemd's Z-buffer row seed, which lives as long as its Z buffer: one
    /// per process, until the view's size changes.
    pub(crate) native_z_seed: crate::render::native_z::ZSeed,
    /// Toggleable 3D tactical renderer, created lazily on first 3D frame.
    pub(crate) world_3d_renderer: Option<crate::render::world_3d::World3DRenderer>,
    /// Offscreen 2D Picture-in-Picture target for the FPS minimap viewport.
    pub(crate) fps_pip_2d_target: Option<FpsPip2dTarget>,
}

pub(crate) struct FpsPip2dTarget {
    pub(crate) raw_texture: wgpu::Texture,
    pub(crate) color_view: wgpu::TextureView,
    pub(crate) depth_view: wgpu::TextureView,
    pub(crate) batch_tex: crate::render::batch::BatchTexture,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frame_tick: u64,
    pub(crate) last_rendered_tick: u64,
    pub(crate) last_cam_pos: [f32; 2],
}

impl FpsPip2dTarget {
    pub(crate) fn ensure<'a>(
        slot: &'a mut Option<Self>,
        gpu: &GpuContext,
        batch: &BatchRenderer,
        width: u32,
        height: u32,
    ) -> &'a mut Self {
        let width = width.max(1);
        let height = height.max(1);
        let needs_rebuild = slot
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height);
        if needs_rebuild {
            let encoded_format = crate::render::webgl::encoded_format(&gpu.device, gpu.surface_format);
            let view_formats = if encoded_format != gpu.surface_format {
                vec![encoded_format]
            } else {
                Vec::new()
            };
            let raw_texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("FPS 2D PiP Color Target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: gpu.surface_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &view_formats,
            });
            let color_view = raw_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let depth_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("FPS 2D PiP Depth Target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let batch_tex = batch.wrap_render_texture(&gpu.device, &raw_texture, width, height);
            *slot = Some(Self {
                raw_texture,
                color_view,
                depth_view,
                batch_tex,
                width,
                height,
                frame_tick: 0,
                last_rendered_tick: 0,
                last_cam_pos: [f32::NAN, f32::NAN],
            });
        }
        slot.as_mut().expect("just created")
    }

    pub(crate) fn invalidate(&mut self) {
        self.last_rendered_tick = 0;
        self.last_cam_pos = [f32::NAN, f32::NAN];
    }

    /// Throttle the heavy 65+ pass 2D PiP minimap redraw to ~15 Hz (every 4th
    /// frame), matching RA2's 15 Hz sim tick, while redrawing immediately on
    /// first frame, resize, or large camera jumps (> 120 px).
    pub(crate) fn should_redraw(&mut self, cam_pos: [f32; 2]) -> bool {
        self.frame_tick = self.frame_tick.wrapping_add(1);
        if self.last_rendered_tick == 0
            || !self.last_cam_pos[0].is_finite()
            || !self.last_cam_pos[1].is_finite()
        {
            self.last_rendered_tick = self.frame_tick;
            self.last_cam_pos = cam_pos;
            return true;
        }
        let dx = cam_pos[0] - self.last_cam_pos[0];
        let dy = cam_pos[1] - self.last_cam_pos[1];
        if dx * dx + dy * dy >= 120.0 * 120.0
            || self.frame_tick.wrapping_sub(self.last_rendered_tick) >= 4
        {
            self.last_rendered_tick = self.frame_tick;
            self.last_cam_pos = cam_pos;
            true
        } else {
            false
        }
    }
}

impl RendererState {
    /// Completed match frame with its chrome, in frame pixels. The software
    /// cursor goes over this frame's copies, so it stays cursor-free.
    pub(crate) fn game_frame_texture(&self) -> &wgpu::Texture {
        self.world_zoom_pass.as_ref().map_or_else(
            || self.combat_light_renderer.composition_texture(),
            |zoom| zoom.color_texture(),
        )
    }

    pub(crate) fn copy_game_frame_to(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        destination: &wgpu::Texture,
    ) {
        let source = self.game_frame_texture();
        debug_assert_eq!(destination.size(), source.size());
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: destination,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            source.size(),
        );
    }
}
