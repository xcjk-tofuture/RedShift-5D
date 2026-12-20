//! In-game rendering and draw-pass orchestration.
//!
//! `render_game()` is the per-frame entry point. It runs a 7-phase pipeline:
//!
//! 1. **World instances** — terrain tiles, map overlays, bridges, VXL units,
//!    SHP buildings/infantry, their bracket commands, AnimClass objects,
//!    damage fires, fog snapshots
//! 2. **Debug instances** — pathgrid, cell grid, heightmap overlays (toggled by hotkey)
//! 3. **Shroud ABuffer** - CPU shroud buffer rebuilt before UI overlays sample it
//! 4. **UI instances** - minimap dots, health bars, placement preview
//! 5. **Sidebar instances** - chrome, cameos, text, minimap rect, radar animation
//! 6. **Upload** - all instance vectors uploaded to GPU buffer pool
//! 7. **Draw** - render pass created, draw calls dispatched in layer order
//!
//! ## Sub-modules
//! - `build_instances` — phase 1-4 builders: named functions + structs per phase
//! - `draw_passes` — phase 6: render pass creation and GPU draw call dispatch
//! - `merge_passes` — replay retained native object layers across atlas textures
//!
//! ## Dependency rules
//! - Part of the app layer — may depend on everything.

#[cfg(all(test, tests_app_presentation_render))]
mod anim_translucency_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod bridge_shadow_gpu_tests;
mod build_instances;
#[cfg(all(test, tests_app_presentation_render))]
mod building_bracket_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod building_shadow_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod building_slot_native_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod building_viewport_bounds_tests;
mod draw_passes;
#[cfg(all(test, tests_app_presentation_render))]
mod magnetic_wave_gpu_tests;
mod object_extras;
#[cfg(all(test, tests_app_presentation_render))]
mod parachute_native_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod parachute_owner_color_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod placement_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod status_gpu_tests;
#[cfg(all(test, tests_app_presentation_render))]
mod target_laser_gpu_tests;
mod view_3d;
pub(crate) use view_3d::prewarm_3d_scene_for_match;
mod view_3d_bridges;
mod view_3d_hud;
mod ai_order_hud;
mod ai_order_markers;
#[cfg(test)]
pub(crate) use draw_passes::{draw_bridge_shadows, draw_pooled_cell_bodies};
pub(crate) use draw_passes::{draw_software_cursor, draw_world_window_copy};
pub(crate) mod draw_plan_lowering;
mod merge_passes;
pub(crate) mod minimap_transaction;
mod object_stages;
#[cfg(all(test, tests_app_presentation_render))]
mod object_stages_gpu_tests;
pub(crate) mod terrain_picture;

use crate::util::time::{Duration, Instant};
use anyhow::Result;

// Re-export shared types so any remaining `use crate::app::presentation::render::Foo` imports still compile.
// New code should import from `crate::app::types` directly.
pub(crate) use crate::app::types::*;

use crate::app::AppState;
use crate::app::input::commands::preferred_local_owner_name;
use crate::ui::sidebar::SidebarView;

pub(crate) use build_instances::tactical_world_view;
#[cfg(test)]
pub(crate) use build_instances::tactical_world_viewport;
use build_instances::{DebugInstances, SidebarInstances, UiInstances, WorldInstances};

/// Exact sidebar-related instance counts emitted by the production render path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct GameRenderInstanceCounts {
    pub minimap: usize,
    pub viewport_rect: usize,
    pub radar_animation: usize,
    pub sidebar_text: usize,
}

impl GameRenderInstanceCounts {
    fn from_lengths(
        minimap: usize,
        viewport_rect: usize,
        radar_animation: usize,
        sidebar_text: usize,
    ) -> Self {
        Self {
            minimap,
            viewport_rect,
            radar_animation,
            sidebar_text,
        }
    }
}

/// Wall-clock spans of one in-game render, in `render_game`'s phase order,
/// and of handing that frame to the driver.
///
/// Sampled by the frame owner into the dashboard's meter and the performance panel's;
/// readers only ever see a window's totals or means, never one frame's spans.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RenderPhases {
    /// Capturing the presentation frame of the home world before the draw
    /// (`SimHost::ensure_frame`); zero while a lent tick keeps its own.
    pub snapshot: Duration,
    /// Phase 1's visible terrain tiles.
    pub terrain: Duration,
    /// Phase 1's Display object walk: units, infantry, buildings, debris and
    /// bullets, voxel image renders included.
    pub objects: Duration,
    /// The rest of phase 1: overlays, bridges, smudges, anims, particles,
    /// selection brackets and health bars.
    pub world: Duration,
    /// Phase 2 — pathgrid / cell grid / heightmap overlays.
    pub debug: Duration,
    /// Phase 3 — shroud ABuffer rebuild (CPU blit + upload).
    pub shroud: Duration,
    /// Phase 4 — minimap update + UI instances.
    pub ui: Duration,
    /// Phase 5 — sidebar instances.
    pub sidebar: Duration,
    /// Phase 6 — instance upload to the GPU buffer pool.
    pub upload: Duration,
    /// Combat lights and spotlights: their draw records and instance upload.
    pub lights: Duration,
    /// Effect lines and rings (lasers, bolts, trails, beams, range circles,
    /// target and airstrike lines) and ion blasts: the composites' Main
    /// draws, line rasters and their uploads.
    pub effects: Duration,
    /// Phase 7 — recording the frame's render passes, without the
    /// submissions made on the way (those are `handoff`).
    pub draw_calls: Duration,
    /// What handing frames to the driver cost this thread: the bounded
    /// mid-frame submissions, the send of the frame to the hand-off thread,
    /// and any wait for the frame before it.
    pub handoff: Duration,
    /// Prep before phase 1 and between the lights and the effects (sidebar
    /// surfaces, terrain targets) — the part no named span owns.
    pub other: Duration,
}

impl RenderPhases {
    pub(crate) const COUNT: usize = 14;

    /// The spans in declaration order, for the meter and the wire.
    pub(crate) fn spans(&self) -> [Duration; Self::COUNT] {
        [
            self.snapshot,
            self.terrain,
            self.objects,
            self.world,
            self.debug,
            self.shroud,
            self.ui,
            self.sidebar,
            self.upload,
            self.lights,
            self.effects,
            self.draw_calls,
            self.handoff,
            self.other,
        ]
    }
}

/// Output retained from one production game render.
///
/// The counts are observation-only evidence derived from the same vectors
/// uploaded and dispatched this frame.
pub(crate) struct GameRenderOutput {
    /// The revision of the sidebar view this render drew, `None` when it drew
    /// none. The view stays with its owner ([`Self::drawn_sidebar_view`]).
    sidebar_view_revision: Option<u64>,
    pub rendered_verdict: Option<crate::sim::house_state::HouseOutcomeKind>,
    pub instance_counts: GameRenderInstanceCounts,
    pub times: GameRenderTimes,
    pub particle_draws: Option<Vec<crate::app::presentation::instances::ParticleDrawObservation>>,
    /// Phase spans of this render, for the dashboard's meter and the performance panel.
    pub phases: Option<RenderPhases>,
    /// The frame of this render's software cursor sprite, for a zoomed
    /// match's window pass (`window_ui::draw_battlefield`).
    pub software_cursor: Option<crate::app::presentation::ui_overlays::SoftwareCursorDraw>,
}

impl GameRenderOutput {
    /// The sidebar view this render drew, read from the retained projection:
    /// `None` when the render drew no sidebar, or when the projection's view
    /// has changed since and the drawn one is gone.
    pub(crate) fn drawn_sidebar_view<'s>(&self, state: &'s AppState) -> Option<&'s SidebarView> {
        let projection = &state.match_state.match_presentation.sidebar_projection;
        projection.view_at(self.sidebar_view_revision?)
    }
}

/// Actual HUD update inputs observed by the frame owner, and the radar draw
/// input consumed here. The distinct ordinary clock epochs remain unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GameRenderTimes {
    pub radar_ms: u64,
    pub tooltip_ms: u64,
    pub message_ms: Option<u64>,
}

/// The frame's render pass and bounded submission counts, in the log while
/// they are news: the first frames of the process, every frame that sets a
/// new maximum, and one line a minute. A render pass is what an integrated
/// GPU pays for most, loading and storing its attachments through shared
/// memory each time; a frame of hundreds is slow there and invisible on a
/// desktop card, and an Intel HD 620 whose frames took a second each lost
/// its device to Windows' timeout seconds into every match.
#[derive(Default)]
pub(crate) struct FramePassLog {
    frames: u64,
    max_passes: usize,
    /// The slowest GPU frame the startup probe has seen, in milliseconds.
    slowest_gpu_ms: f32,
    last_logged: Option<Instant>,
}

impl FramePassLog {
    const FIRST_FRAMES: u64 = 3;
    /// On a GPU that draws from the system's memory, the GPU timer runs for
    /// this many frames of the process (half a minute at the native rate) and
    /// the log carries each frame's GPU time, so a slow start says whether
    /// the GPU or the processor is the slow one.
    const PROBE_FRAMES: u64 = 450;
    const SUMMARY_EVERY: Duration = Duration::from_secs(60);

    pub(crate) fn note(
        &mut self,
        gpu: &crate::render::gpu::GpuContext,
        overlay: &mut crate::app::diagnostics::performance_overlay::PerformanceOverlay,
        passes: usize,
        submissions: usize,
        recording: Option<Duration>,
    ) {
        self.frames += 1;
        let probing = gpu.shared_memory_graphics() && self.frames <= Self::PROBE_FRAMES;
        overlay.set_startup_probe(probing);
        // The panel takes its own sample while it shows.
        let gpu_ms = (probing && !overlay.is_visible())
            .then(|| gpu.timer.take_frame_ms())
            .flatten();
        let slower = gpu_ms.is_some_and(|ms| ms > self.slowest_gpu_ms);
        let now = Instant::now();
        let since = self.last_logged.map(|last| now.duration_since(last));
        let rested = since.is_none_or(|since| since >= Duration::from_secs(1));
        let first = self.frames <= Self::FIRST_FRAMES;
        let grew = (passes > self.max_passes || slower) && rested;
        let due = since.is_some_and(|since| since >= Self::SUMMARY_EVERY);
        if let Some(ms) = gpu_ms {
            self.slowest_gpu_ms = self.slowest_gpu_ms.max(ms);
        }
        if !(first || grew || due) {
            return;
        }
        self.max_passes = self.max_passes.max(passes);
        self.last_logged = Some(now);
        let recorded = recording.map_or(String::new(), |recording| {
            format!(", recorded in {:.1} ms", recording.as_secs_f64() * 1e3)
        });
        let timed = gpu_ms.map_or(String::new(), |ms| {
            format!(", GPU {ms:.0} ms (slowest {:.0})", self.slowest_gpu_ms)
        });
        log::info!(
            "Frame {}: {passes} render passes in {} submissions (most so far {}){recorded}{timed}",
            self.frames,
            submissions + 1,
            self.max_passes
        );
    }
}

/// Names of the render phases, in the same order as [`RenderPhases::spans`].
/// The perf recorder uses these as CSV column names.
#[cfg(feature = "perf")]
pub(crate) const RENDER_PHASE_KEYS: [&str; RenderPhases::COUNT] = [
    "snapshot",
    "terrain",
    "objects",
    "world",
    "debug",
    "shroud",
    "ui",
    "sidebar",
    "upload",
    "lights",
    "effects",
    "draw_calls",
    "handoff",
    "other",
];

/// Whether this render measures its phases: for an attached dashboard, while
/// the performance panel shows its Most CPU row, or always in a perf build.
fn render_phases_wanted(state: &AppState) -> bool {
    if cfg!(feature = "perf") {
        return true;
    }
    #[cfg(feature = "telemetry-dashboard")]
    if state.diag.telemetry_observer.active() {
        return true;
    }
    state.renderer.performance_overlay.is_visible()
}

/// Render one in-game frame: terrain, units, overlays, UI, sidebar.
///
/// Orchestrates the 7-phase pipeline described in the module doc.
/// Each phase is a named function call — see `build_instances` for details.
pub(crate) fn render_game(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    times: GameRenderTimes,
    cadence: crate::app::presentation::tactical_composite::CompositeCadence,
) -> Result<GameRenderOutput> {
    // Phase accounting for the dashboard's render breakdown and the performance panel's
    // Most CPU row. One clock read per phase boundary; the spans are handed
    // back on `GameRenderOutput` and never written into the world here.
    let render_started = render_phases_wanted(state).then(Instant::now);
    let (sw, sh) = (state.render_width() as f32, state.render_height() as f32);
    // What this picture draws of the world (`presentation::frame`).
    state.match_state.sim_runtime.ensure_frame();
    // The sidebar chrome of the side the local player draws, built on the
    // frame that first needs it (`SidebarChromeSet::ensure_side`).
    crate::app::presentation::sidebar_render::ensure_current_sidebar_chrome(state);
    let after_snapshot = render_started.map(|_| Instant::now());

    // Trigger action 0x28 mutates scroll/radar authority inside the committed
    // sim frame. Install and clamp it before constructing any world instances,
    // so contraction/expansion is visible in this very presentation frame.
    // RESIDUAL: gamemd does not clamp here. ResizePlayerView 0x006E21E0 only
    // rewrites LocalSize, and Tactical__AI 0x006D2540 clamps (0x006D8640) only
    // while a pan runs or the requested view moves. Retail maps grow LocalSize
    // around the view (ALL06, SOV03) or jump the camera in the same trigger
    // (SOV01 SP3.6, action 112); only SOV01's SP4.5b and base-gained shrinks
    // can leave the view outside, until the player scrolls. VERA moves it at once.
    crate::app::input::camera_3d::sync_2d_camera_to_target(state);
    crate::app::input::camera::clamp_camera_to_playable_area(state, sw, sh);
    // Publish the final view once: world instances, CPU A admission and GPU
    // palette sampling must use this frame's clamped camera and zoom.
    let depth_axis = crate::app::presentation::instances::depth_axis(state);
    state.renderer.batch_renderer.update_camera(
        &state.renderer.gpu,
        sw,
        sh,
        state.match_state.input.camera_x,
        state.match_state.input.camera_y,
        state.match_state.input.zoom_level,
        depth_axis,
    );
    update_native_z_origin(state);

    let local_owner = preferred_local_owner_name(state);
    let translucent_fog = state.translucent_fog_enabled();
    let sandbox = state.match_state.sandbox_full_visibility;
    // Effective viewport in world pixels — zoom shrinks what's visible.
    let z = state.match_state.input.zoom_level;
    let vsw = sw / z;
    let vsh = sh / z;

    // Wheel zoom is a presentation copy of the fully resolved world. Keep all
    // native source/depth/packed operations on the same one-texel lattice;
    // filtering each sprite (or its palette indices) loses edges and details.
    if z == 1.0 || state.match_state.input.camera_3d.enabled {
        state.renderer.world_zoom_pass = None;
    } else {
        // When the Options zoom scales the frame, the world also goes
        // straight into the window (`draw_world_window_copy`). At 100% (the
        // Original shape's bars) the frame's world is already the window's.
        let window_copy = state.tactical_zoom().is_some_and(|zoom| zoom.percent > 100);
        let renderer = &mut state.renderer;
        let gpu = &renderer.gpu;
        let target = [sw as u32, sh as u32];
        let pass = renderer.world_zoom_pass.get_or_insert_with(|| {
            crate::render::upscale_pass::WorldZoomPass::new(
                &gpu.device,
                &gpu.queue,
                gpu.surface_format,
                target,
                z,
            )
        });
        pass.set_view(&gpu.device, &gpu.queue, target, z, window_copy);
        renderer
            .batch_renderer
            .set_native_world_resolution(&gpu.queue, pass.source_size());
    }
    let world_camera = state.renderer.batch_renderer.camera_uniform();

    // Phase 1: Build game-world instances (terrain, overlays, entities).
    let phase1_started = render_started.map(|_| Instant::now());
    // The selection in order and the cursor's pick each walk every object;
    // the draw reads them once (TacticalPick 6DA380 runs once per frame).
    let cursor_targets = crate::app::input::cursor::CursorTargets::read(state);
    // A selected building is in the selection, so only its few members are
    // asked, not every record of the frame.
    let selected_building = state.match_state.sim_runtime.frame().is_some_and(|frame| {
        let selected_structure = |entity: &crate::app::presentation::frame::ObjectRecord| {
            entity.category() == crate::map::entities::EntityCategory::Structure
                && entity.selection.is_selected()
        };
        let found = cursor_targets
            .selected
            .iter()
            .any(|&id| frame.object(id).is_some_and(selected_structure));
        // A pending selection lists input's order before the frame has
        // selected it, so only a committed one must agree with the records.
        debug_assert!(
            state.match_state.input.selection_order_pending
                || found == frame.objects().any(selected_structure),
            "a selected building is missing from the selection"
        );
        found
    });
    // FileSystem52BE61..52BFCE's PALETTE.PAL plain N53 Convert is shared
    // by Bolt and the selected Building's15/12 bracket colors.
    let surface_palette = (selected_building
        || !state
            .match_state
            .match_presentation
            .electric_bolts
            .is_empty())
    .then(|| {
        state
            .match_state
            .match_presentation
            .surface_palette(state.process_assets.manager())
            .expect("ready tactical assets include PALETTE.PAL")
    });
    let bolt_palette =
        surface_palette.map(crate::render::electric_bolt::ElectricBoltPalette::from_palette);
    let bracket_palette = surface_palette.map(|palette| {
        [15_u8, 12].map(|index| {
            let color = palette.color(index);
            crate::render::palette_light::PaletteLight::plain(53, 1000).rgb565(
                [color.r, color.g, color.b],
                index,
                127,
            )
        })
    });
    let rw = state.render_width();
    let rh = state.render_height();
    let is_3d = state.match_state.input.camera_3d.enabled;
    let fps_pip_active = is_3d
        && state.match_state.input.camera_3d.fps_active
        && state.match_state.input.camera_3d.fps_hud_radar_visible;
    let pip_cam = if fps_pip_active {
        let (px, py) =
            crate::app::input::camera_3d::pip_2d_camera_top_left(state, rw as f32, rh as f32);
        let pip = crate::app::renderer_state::FpsPip2dTarget::ensure(
            &mut state.renderer.fps_pip_2d_target,
            &state.renderer.gpu,
            &state.renderer.batch_renderer,
            rw.max(1),
            rh.max(1),
        );
        pip.should_redraw([px, py]).then_some((px, py))
    } else {
        None
    };
    let mut world = build_instances::build_world_instances(
        state,
        vsw,
        vsh,
        bracket_palette,
        &cursor_targets,
        pip_cam,
    );
    // The skip table the bodies just built name, before any of this picture's
    // command buffers (`PassSubmission` submits inside the draw passes).
    state
        .match_state
        .match_presentation
        .zshape_skips
        .borrow_mut()
        .upload(&state.renderer.batch_renderer, &state.renderer.gpu.queue);
    for layer in &mut world.object_layers {
        object_extras::defer_health_to_frame(layer, world_camera.camera_pos, z);
    }
    let after_world = render_started.map(|_| Instant::now());

    // Phase 2: Build debug overlay instances (pathgrid, cell grid, heightmap).
    let debug = build_instances::build_debug_instances(state, vsw, vsh);
    let after_debug = render_started.map(|_| Instant::now());

    // Phase 3: Recompose the shroud ABuffer on the GPU, recorded into this
    // frame's encoder ahead of every reader: world blitters, surface lines
    // and A-gated surface stores all sample the same plane.
    // F10 cone: the render feed reads through SimView getters. This site
    // holds `&mut state.shroud_buffer`, so it keeps the field chain and views
    // the runtime directly for split borrows.
    if (!is_3d || pip_cam.is_some())
        && let Some(ref mut shroud_buf) = state.match_state.match_presentation.shroud_buffer
        && !state.match_state.sandbox_full_visibility
        && let (Some(rt), Some(owner)) =
            (state.match_state.sim_runtime.presentation(), &local_owner)
    {
        let view = rt.view();
        let owner_id = view.interner().get(owner).unwrap_or_default();
        // Rendering may perform native Dummy lookups without changing the
        // simulation's retained Dummy coordinate or its fog cache bytes.
        let cells = view
            .resolved_terrain()
            .map(crate::map::resolved_terrain::NativeCellQuery::isolated);
        let fog_options = crate::render::shroud_buffer::FogDrawOptions {
            fog_of_war: view.session().game_options().fog_of_war,
            current_house_defeated: view
                .session()
                .current_house()
                .and_then(|house| view.houses().get(&house))
                .is_some_and(|house| house.is_defeated()),
        };
        let rules = &rt.resources.rules;
        shroud_buf.set_alpha_shapes(view.simulation().alpha_shape_draws(rules).filter_map(
            |shape| {
                Some(crate::render::shroud_buffer::AlphaShapeDraw {
                    origin: shape.origin,
                    image: rules.alpha_image(shape.image)?.clone(),
                    frame: shape.frame,
                })
            },
        ));
        let (shroud_cx, shroud_cy, shroud_zoom) = if let Some((px, py)) = pip_cam {
            (px, py, 1.0)
        } else {
            (
                state.match_state.input.camera_x,
                state.match_state.input.camera_y,
                state.match_state.input.zoom_level,
            )
        };
        shroud_buf.rebuild_if_needed(
            &state.renderer.gpu.device,
            &state.renderer.gpu.queue,
            encoder,
            view.fog(),
            owner_id,
            shroud_cx,
            shroud_cy,
            rw,
            rh,
            shroud_zoom,
            cells.as_ref(),
            fog_options,
        );
    }

    // One A plane feeds the world palette blitters, surface lines and A-gated
    // surface stores. Its view identity is stable until resize/map replacement;
    // sandbox uses neutral A without rebuilding or copying the live plane.
    let shroud = (!state.match_state.sandbox_full_visibility)
        .then_some(state.match_state.match_presentation.shroud_buffer.as_ref())
        .flatten();
    state
        .renderer
        .batch_renderer
        .bind_shroud(&state.renderer.gpu.device, shroud);
    state
        .renderer
        .terrain_draw_renderer
        .bind_surface_line_a(&state.renderer.gpu.device, shroud);
    let after_shroud = render_started.map(|_| Instant::now());

    // One tactical composite per Main_Tick (`tactical_composite`): the
    // effects below step `steps` times, and every draw shows the last one,
    // with the lines that read the clock held at that composite's time.
    let chrono_holds = state
        .match_state
        .match_presentation
        .chrono_screen
        .overrides_tactical_draw();
    let tactical_composite = &mut state.match_state.match_presentation.tactical_composite;
    let steps = tactical_composite.begin_draw(cadence, times.radar_ms, chrono_holds);
    let clock_ms = tactical_composite.clock_ms();
    // RadarClass::Draw 653100 runs in the composite and consumes timeGetTime
    // buckets. The frame owner supplies wall time normally, or the map
    // diagnostic's recorded OS input.
    let housing_settled = state
        .match_state
        .match_presentation
        .radar_anim
        .as_mut()
        .is_some_and(|radar| radar.tick(steps, times.radar_ms));
    if housing_settled {
        crate::app::radar_movie::end_radar_sound_loop(state);
    }
    // Ares DisplayCredits ages its labels in the same composite, unless the
    // chrono screen's 4F4480 interception suppresses it. Empty unless the
    // sim emitted Ares bounty text, so this runs in every game.
    if !chrono_holds {
        let credits = state
            .match_state
            .match_presentation
            .flying_credits
            .get_mut();
        for _ in 0..steps {
            credits.step();
        }
    }

    // Phase 4: Update minimap + build UI instances (selection, health, placement).
    build_instances::update_minimap(state, &local_owner);
    let ui = build_instances::build_ui_instances(state, clock_ms as u32, &cursor_targets);
    let after_ui = render_started.map(|_| Instant::now());

    // Phase 5: Build sidebar instances, once the smooth sidebar's copies
    // follow this frame's draw scale.
    crate::app::presentation::sidebar_render::prepare_smooth_sidebar(state);
    let sidebar = build_instances::build_sidebar_instances(state);
    let after_sidebar = render_started.map(|_| Instant::now());

    crate::app::input::camera_3d::refresh_ghost_target(state);
    // Phase 6: Upload all instances to GPU buffer pool.
    let rendered_verdict = upload_to_gpu(state, encoder, &world, &debug, &ui, &sidebar);
    let after_upload = render_started.map(|_| Instant::now());
    state
        .match_state
        .match_presentation
        .cached_cell_body_instances = world.cell_bodies;
    state
        .match_state
        .match_presentation
        .cached_cell_body_cells = world.cell_body_cells;

    // A single immutable upload serves System body slots and the distinct
    // late5FFFA0 vector. Neither phase can rewrite another light's slot.
    let mut combat_lights = Vec::new();
    for layer in &mut world.object_layers {
        layer.light_record_base = combat_lights.len();
        combat_lights.extend_from_slice(&layer.light_records);
    }
    let persistent_light_start = combat_lights.len();
    {
        let presentation = &state.match_state.match_presentation;
        combat_lights.extend(
            presentation
                .combat_lights
                .draw_records(&mut presentation.detail.borrow_mut()),
        );
    }
    let persistent_lights = persistent_light_start..combat_lights.len();
    if let Some(runtime) = state.match_state.sim_runtime.presentation() {
        state.renderer.combat_light_renderer.set_spotlight_radius(
            &state.renderer.gpu.queue,
            runtime.resources.rules.general.spotlight.radius,
        );
    }
    state.renderer.combat_light_renderer.prepare(
        &state.renderer.gpu,
        &combat_lights,
        world_camera.screen_size,
        [
            state.match_state.input.camera_x,
            state.match_state.input.camera_y,
        ],
        world_camera.zoom,
    );
    let after_lights = render_started.map(|_| Instant::now());
    let composition_view = state.renderer.combat_light_renderer.composition_view();
    // The sidebar and its bar draw into their own surfaces at the Sidebar
    // size.
    let sidebar_frame = state.sidebar_frame();
    let renderer = &mut state.renderer;
    let gpu = &renderer.gpu;
    if let Some(surface) = renderer.sidebar_surface.as_mut() {
        surface.set_frame(&gpu.device, &gpu.queue, sidebar_frame);
    }
    let surface = renderer.sidebar_surface.get_or_insert_with(|| {
        crate::app::presentation::sidebar_surface::SidebarSurface::new(
            &gpu.device,
            &gpu.queue,
            gpu.surface_format,
            &renderer.batch_renderer,
            sidebar_frame,
        )
    });
    surface.write_cameras(&gpu.queue, renderer.batch_renderer.ui_camera_uniform());
    surface.prepare_packed(&gpu.device, &renderer.terrain_draw_renderer);
    if let Some((pip_cam_x, pip_cam_y)) = pip_cam {
        let rw = state.render_width().max(1);
        let rh = state.render_height().max(1);
        let pip = crate::app::renderer_state::FpsPip2dTarget::ensure(
            &mut state.renderer.fps_pip_2d_target,
            &state.renderer.gpu,
            &state.renderer.batch_renderer,
            rw,
            rh,
        );
        state.renderer.batch_renderer.update_world_camera_only(
            &state.renderer.gpu.queue,
            sw,
            sh,
            pip_cam_x,
            pip_cam_y,
            1.0,
            depth_axis,
        );
        let pip_pan = state.renderer.native_z_seed.frame([
            pip_cam_x.round() as i32,
            pip_cam_y.round() as i32,
            rw as i32,
            rh as i32,
        ]);
        state
            .renderer
            .batch_renderer
            .update_native_z_origin(&state.renderer.gpu.queue, 0.0, pip_pan);
        state
            .renderer
            .batch_renderer
            .set_native_world_resolution(&state.renderer.gpu.queue, [rw, rh]);
        state.renderer.terrain_draw_renderer.prepare(
            &state.renderer.gpu.device,
            &pip.raw_texture,
            &pip.depth_view,
            state.renderer.batch_renderer.camera_uniform(),
        );
    } else {
        state.renderer.terrain_draw_renderer.prepare(
            &state.renderer.gpu.device,
            state.renderer.combat_light_renderer.composition_texture(),
            state
                .renderer
                .world_zoom_pass
                .as_ref()
                .map_or(&state.renderer.depth_view, |zoom| zoom.depth_view()),
            state.renderer.batch_renderer.camera_uniform(),
        );
    }
    let effects_started = render_started.map(|_| Instant::now());

    // Tactical6D4673 -> LineTrail556D40 updates once per actual composite.
    // It reads committed Bullet coordinates even when no simulation tick ran.
    // The ring belongs to presentation and survives only until it fades or loads.
    let viewport = if let Some((px, py)) = pip_cam {
        crate::render::surface_line::SurfaceLineViewport {
            camera: [px.floor() as i32, py.floor() as i32],
            clip: [0, 0, rw as i32, rh as i32],
            z_origin_y: -(state.renderer.native_z_seed.pan()),
            zoom: 1.0,
        }
    } else {
        tactical_surface_line_viewport(state)
    };
    let armed_super_weapon = state.armed_super_weapon_type().map(str::to_owned);
    let armed_building = state.armed_building_type().map(str::to_owned);
    let cursor_cell = (armed_super_weapon.is_some() || armed_building.is_some()).then(|| {
        crate::app::match_runtime::sim_tick::screen_point_to_world_cell(
            state,
            state.match_state.input.cursor_x,
            state.match_state.input.cursor_y,
        )
    });
    let sim_runtime = state.match_state.sim_runtime.presentation();
    let simulation = sim_runtime.map(|runtime| &runtime.simulation);
    let rules = sim_runtime
        .map(|runtime| &runtime.resources.rules)
        .or(state.frontend.frontend_rules.as_ref());
    let show_power_plant_enhancer_range = {
        #[cfg(feature = "phobos")]
        {
            rules.is_some_and(|rules| rules.power_plant_enhancer.show_range)
                && state
                    .match_state
                    .match_presentation
                    .show_power_plant_enhancer_range
        }
        #[cfg(not(feature = "phobos"))]
        {
            false
        }
    };
    let match_presentation = &mut state.match_state.match_presentation;
    let radials = crate::app::presentation::radial_indicators::build(
        simulation,
        state.match_state.sim_runtime.frame(),
        rules,
        &cursor_targets.selected,
        armed_super_weapon.as_deref(),
        armed_building.as_deref(),
        cursor_cell,
        show_power_plant_enhancer_range,
        match_presentation.target_lines.unit_action_lines_enabled(),
        &mut match_presentation.placement_range_pulse,
        &mut match_presentation.superweapon_range_pulse,
        &match_presentation.house_color_map,
        viewport,
        clock_ms,
        steps,
    );
    // EBolt4C2830 moves each owned bolt to its Unit's FLH before drawing it,
    // once per composite; the owner reads take no Main draw, so they run
    // ahead of the borrow.
    if steps > 0
        && let Some(runtime) = state.match_state.sim_runtime.presentation()
    {
        let sim = runtime.view().simulation();
        let rules = &runtime.resources.rules;
        state
            .match_state
            .match_presentation
            .electric_bolts
            .follow_owners(|owner| {
                let point = crate::sim::combat::electric_bolt::owner_source(sim, rules, owner)?;
                Some(crate::sim::projectile::ProjectileCoord::new(
                    point.x, point.y, point.z,
                ))
            });
    }
    let presentation = &mut state.match_state.match_presentation;
    // Tactical6D4669 LaserDraw550240 precedes6D466E EBolt, then6D4673
    // trails, even when this composite ran no Logic. Their shared process
    // Main requests happen here once; GPU uploads only read resolved colors.
    let mut main = crate::app::state::process_main_draws(&state.frontend.frontend_main_rng);
    let sim = state
        .match_state
        .sim_runtime
        .presentation()
        .map(|runtime| runtime.view().simulation());
    let viewer = local_owner
        .as_deref()
        .and_then(|name| sim?.interner().get(name));
    // Use the same authoritative cell visibility as object admission. The
    // shaded screen A plane can include edge blends and height projection;
    // its brightness is not a separate visibility decision.
    let effect_hidden = |x: i32, y: i32| {
        let (rx, ry) = crate::app::presentation::instances::lepton_cell(x, y);
        translucent_fog
            && !sandbox
            && sim.is_some_and(|sim| {
                crate::app::presentation::instances::translucent_fog_conceals_cell(
                    viewer,
                    Some(sim.fog()),
                    rx,
                    ry,
                    sim.session().game_options().fog_of_war,
                )
            })
    };
    // Each composite runs Tactical's order: LaserDraw550240 (6D4669) and
    // EBolt (6D466E) request process Main, then the Airstrike shades follow
    // with the action stores (6D48F1), then LineTrail556D40 (6D4673) and the
    // radiation beams. A draw that owes no composite steps none of them.
    let frame_rate = presentation.detail.borrow().frame_rate();
    for _ in 0..steps {
        presentation.lasers.composite(&mut main);
        presentation
            .electric_bolts
            .composite(viewport, bolt_palette, &mut main, |birth| {
                !effect_hidden(birth.to.x, birth.to.y)
            });
        presentation
            .airstrike_shades
            .step(&ui.tactical_line_calls, &main);
        presentation.line_trails.composite(
            |id| Some(sim?.projectiles().get(id)?.position()),
            |owner, coord| {
                if !translucent_fog || sandbox {
                    return true;
                }
                let Some(sim) = sim else {
                    return true;
                };
                if let (Some(bullet), Some(frame)) = (
                    owner.and_then(|id| sim.projectiles().get(id)),
                    state.match_state.sim_runtime.frame(),
                ) {
                    return !crate::app::presentation::instances::translucent_fog_conceals_bullet(
                        sim,
                        frame,
                        bullet,
                        [coord.x, coord.y, coord.z],
                        local_owner.as_deref(),
                        viewer,
                        sim.session().game_options().fog_of_war,
                    );
                }
                !effect_hidden(coord.x, coord.y)
            },
        );
        presentation
            .radiation_beams
            .composite(frame_rate, viewport, &main, |birth| {
                !effect_hidden(birth.to.x, birth.to.y)
            });
    }
    // The effects above that age or take Main draws in each composite count
    // while any is alive, shown or not; the lines and rings that read the
    // composite's clock or pulse count while drawn.
    let animated = !presentation.lasers.is_empty()
        || !presentation.electric_bolts.is_empty()
        || !presentation.line_trails.is_empty()
        || !presentation.radiation_beams.is_empty()
        || !ui.tactical_line_calls.is_empty()
        || !ui.target_line.is_empty()
        || !radials.draws.is_empty();
    // Empty unless the sim emitted Ares bounty text, so this runs in every game.
    let animated = animated || !presentation.flying_credits.get_mut().is_empty();
    presentation.tactical_composite.record_contents(animated);
    let bolt_lines = presentation.electric_bolts.shown(viewport.camera);
    // Uploads consume these resolved commands and cannot take further random draws.
    let tactical_draws = crate::app::presentation::airstrike_lines::composite(
        &ui.tactical_line_calls,
        clock_ms as u32,
        &presentation.airstrike_shades,
        viewport,
    );
    let segments = presentation.line_trails.shown();
    let beam_draws = presentation.radiation_beams.shown(viewport.camera);
    let terrain = &mut state.renderer.terrain_draw_renderer;
    let gpu = &state.renderer.gpu;
    terrain.begin_surface_lines();
    let laser_draws = presentation
        .lasers
        .draws()
        .filter(|draw| !effect_hidden(draw.to.x, draw.to.y));
    let surface_effects = terrain.prepare_surface_lines(
        &gpu.device,
        &gpu.queue,
        laser_draws,
        bolt_lines
            .iter()
            .copied()
            .map(crate::render::surface_line::SurfaceDraw::Line),
        segments,
        beam_draws,
        &radials.draws,
        viewport,
        |color| {
            if matches!(color, crate::render::laser::LaserDrawColor::House(_)) {
                let mut detail = presentation.detail.borrow_mut();
                detail.frame_rate() >= detail.minimum_frame_rate()
                    && presentation.in_game_options.detail_level != 0
            } else {
                // General550611 reads only Options.DetailLevel; its
                // explicit-color arm never queries or changes FPS policy.
                presentation.in_game_options.detail_level != 0
            }
        },
    );
    let tactical_lines = terrain.prepare_surface_lines(
        &gpu.device,
        &gpu.queue,
        std::iter::empty(),
        tactical_draws.iter().copied(),
        &[],
        &[],
        &[],
        viewport,
        |_| false,
    );
    for layer in &mut world.object_layers {
        layer.line_batches = layer
            .surface_draws
            .iter()
            .map(|lines| {
                terrain.prepare_surface_lines(
                    &gpu.device,
                    &gpu.queue,
                    std::iter::empty(),
                    lines.iter().copied(),
                    &[],
                    &[],
                    &[],
                    viewport,
                    |_| false,
                )
            })
            .collect();
    }
    for layer in &mut world.object_layers {
        for run in &mut layer.extras_runs {
            if let draw_plan_lowering::ObjectExtrasRun::Lines { lines, batch, .. } = run {
                *batch = terrain.prepare_surface_lines(
                    &gpu.device,
                    &gpu.queue,
                    std::iter::empty(),
                    layer.extras_lines[lines.clone()]
                        .iter()
                        .copied()
                        .map(crate::render::surface_line::SurfaceDraw::Line),
                    &[],
                    &[],
                    &[],
                    viewport,
                    |_| false,
                );
            }
        }
    }

    let ion_blasts = crate::app::presentation::ion_blasts::draws(state);
    state.renderer.terrain_draw_renderer.prepare_ion_blasts(
        &state.renderer.gpu.device,
        &state.renderer.gpu.queue,
        &ion_blasts,
        world_camera.zoom,
    );
    let after_effects = render_started.map(|_| Instant::now());

    // Phase 7: Dispatch draw calls in render order.
    draw_passes::dispatch_draw_passes(
        state,
        encoder,
        &composition_view,
        &draw_passes::DrawPassData {
            cell_body_draws: &world.cell_body_draws,
            terrain: &world.terrain.normal,
            smudge: &world.smudge,
            smudge_cuts: &world.smudge_cuts,
            bridge_shadows: &world.bridge_body_shadow,
            object_layers: &world.object_layers,
            fogged_objects: &world.fogged_objects,
            building_status_text: &world.building_status_text,
            surface_effects,
            tactical_lines,
            persistent_lights,
            sidebar_unavailable: &sidebar.unavailable,
            sidebar_flash: &sidebar.flash,
            sidebar_gclock: &sidebar.gclock,
            minimap: &sidebar.minimap,
            viewport_rect: &sidebar.viewport_rect,
            smooth_chrome: sidebar.smooth_chrome,
            smooth_command_bar: sidebar.smooth_command_bar,
            fps_pip_redraw: pip_cam.is_some(),
        },
    );
    let finished = render_started.map(|_| Instant::now());
    // The bounded submissions made while recording belong to the hand-off;
    // the frame owner adds its final submission and present.
    let submitted = state.renderer.terrain_draw_renderer.frame_submit_time();
    {
        let renderer = &mut state.renderer;
        renderer.pass_log.note(
            &renderer.gpu,
            &mut renderer.performance_overlay,
            renderer.terrain_draw_renderer.closed_passes(),
            renderer.terrain_draw_renderer.submissions(),
            render_started
                .zip(finished)
                .map(|(started, finished)| finished.duration_since(started)),
        );
    }
    let phases = render_started.map(|render_started| RenderPhases {
        snapshot: after_snapshot.unwrap().duration_since(render_started),
        terrain: world.spans.terrain,
        objects: world.spans.objects,
        world: after_world
            .unwrap()
            .duration_since(phase1_started.unwrap())
            .saturating_sub(world.spans.terrain + world.spans.objects),
        debug: after_debug.unwrap().duration_since(after_world.unwrap()),
        shroud: after_shroud.unwrap().duration_since(after_debug.unwrap()),
        ui: after_ui.unwrap().duration_since(after_shroud.unwrap()),
        sidebar: after_sidebar.unwrap().duration_since(after_ui.unwrap()),
        upload: after_upload.unwrap().duration_since(after_sidebar.unwrap()),
        lights: after_lights.unwrap().duration_since(after_upload.unwrap()),
        effects: after_effects
            .unwrap()
            .duration_since(effects_started.unwrap()),
        draw_calls: finished
            .unwrap()
            .duration_since(after_effects.unwrap())
            .saturating_sub(submitted),
        handoff: submitted,
        other: phase1_started
            .unwrap()
            .duration_since(after_snapshot.unwrap())
            + effects_started
                .unwrap()
                .duration_since(after_lights.unwrap()),
    });
    state
        .match_state
        .match_presentation
        .cached_terrain_instances = std::mem::take(&mut world.terrain.normal);
    Ok(GameRenderOutput {
        instance_counts: sidebar.emitted_instance_counts(),
        sidebar_view_revision: sidebar.view_revision,
        rendered_verdict,
        times,
        particle_draws: world.particle_draws,
        phases,
        software_cursor: ui.software_cursor_draw,
    })
}

/// Upload the Z buffer's row 0, the tactical view's top, and the rows the Z
/// seed has panned with this frame's view, before any world instance takes
/// them. Shader row coordinates are unscaled world pixels; scissor uses
/// target pixels. Native zoom1 is exact, and scaled views preserve that unit
/// frame.
fn update_native_z_origin(state: &mut AppState) {
    let (_, y, width, height) = crate::app::input::camera::tactical_viewport_px(state);
    let zoom = state.match_state.input.zoom_level;
    let origin_y = (y as f32 / zoom).floor();
    let camera = state.renderer.batch_renderer.camera_uniform().camera_pos;
    let pan = state.renderer.native_z_seed.frame([
        camera[0] as i32,
        (camera[1] + origin_y) as i32,
        (width as f32 / zoom) as i32,
        (height as f32 / zoom) as i32,
    ]);
    let renderer = &state.renderer;
    renderer
        .batch_renderer
        .update_native_z_origin(&renderer.gpu.queue, origin_y, pan);
}

/// The tactical surface object-layer DSurface stores address: logical
/// (unzoomed) pixels from the floored camera, clipped to the tactical rect.
///
/// Its camera is the world point at the battlefield's corner, as gamemd's
/// tactical position is: the surface-line owners project to client points
/// from it and add the clip's corner for the surface point. The stored camera
/// is the frame corner's, so it comes in by the battlefield's corner.
///
/// The line and wave stores take their depth from the surface row less the
/// clip's row, on top of this origin (`4BEF03`). A sprite's depth goes by its
/// row in the battlefield, so the origin carries the clip's row twice and a
/// line keeps its depth against the objects wherever a layout puts the
/// battlefield. The original's clip starts at row 0. Its seed is the panned
/// one (`native_z::ZSeed`).
pub(crate) fn tactical_surface_line_viewport(
    state: &AppState,
) -> crate::render::surface_line::SurfaceLineViewport {
    let z = state.match_state.input.zoom_level;
    let (x, y, w, h) = crate::app::input::camera::tactical_viewport_px(state);
    let clip = [x, y, w, h].map(|v| (v as f32 / z) as i32);
    crate::render::surface_line::SurfaceLineViewport {
        camera: surface_line_camera(
            [
                state.match_state.input.camera_x,
                state.match_state.input.camera_y,
            ],
            [x, y, w, h],
            z,
        ),
        clip,
        z_origin_y: (2 * clip[1]).wrapping_sub(state.renderer.native_z_seed.pan()),
        zoom: 1.0,
    }
}

/// The camera the surface-line owners project from: the floored world point
/// at the battlefield's corner. `camera` is the stored one, the frame
/// corner's; `tactical` is the battlefield in frame pixels.
pub(crate) fn surface_line_camera(camera: [f32; 2], tactical: [u32; 4], zoom: f32) -> [i32; 2] {
    [
        camera[0] + tactical[0] as f32 / zoom,
        camera[1] + tactical[1] as f32 / zoom,
    ]
    .map(|v| v.floor() as i32)
}

/// Upload all per-frame instance vectors to the GPU buffer pool.
///
/// The pool reuses GPU buffers across frames to avoid per-frame allocation.
/// Buffer names here must match the keys used in `draw_passes::dispatch_draw_passes`.
fn upload_to_gpu(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    world: &WorldInstances,
    debug: &DebugInstances,
    ui: &UiInstances,
    sidebar: &SidebarInstances,
) -> Option<crate::sim::house_state::HouseOutcomeKind> {
    // A zoomed match draws the battlefield's screen-fixed text below, with
    // the boxes and frames behind it, at the window's pixels
    // (`window_ui`): its producers lay out in the frame and emit for the
    // window.
    let window_raster = crate::app::presentation::window_ui::battlefield_raster(state);
    let frame_raster = state
        .renderer
        .bit_font
        .set_raster(window_raster.unwrap_or(crate::render::bit_font::TextRaster::NATIVE));

    // A5 chat/system message lines (GAME.FNT atlas) — chat draws before the
    // tooltip (O10). Prepare once: nonsilent TextLabel72A4A0 advances its
    // raw-wall reveal and requests typing audio once per successful paint.
    // Keep the row's existing opaque black background behind its glyphs.
    let (message_fill, message_text) = crate::app::input::messages::build_message_instances(state);
    let verdict = crate::app::presentation::outcome_banner::visible_verdict(state);
    let (outcome_shape, outcome_text) = verdict
        .map(|kind| crate::app::presentation::outcome_banner::instances(state, kind))
        .unwrap_or_default();
    let rendered_verdict = verdict.filter(|_| !outcome_shape.is_empty() || !outcome_text.is_empty());

    // A4 in-game tooltip: built before the pool borrow (it reads &AppState);
    // fill (darken texture) + text (GAME.FNT atlas), drawn after the chat
    // overlay and before the software cursor (O10).
    let (mut tooltip_fill, mut tooltip_border, mut tooltip_text) =
        crate::app::input::tooltips::build_tooltip_instances(state);
    // The layout edit mode's outlines and names share the tooltip's lanes:
    // over the whole frame, sidebar included.
    {
        let (fills, borders, texts) = crate::app::input::layout_edit::instances(state);
        tooltip_fill.extend(fills);
        tooltip_border.extend(borders);
        tooltip_text.extend(texts);
    }

    // TacticalClass::Draw's timer lines, which follow the PixelFX sparkles;
    // built before the pool borrow (they step the Supers' blinks).
    let (mut super_timer_fill, mut super_timer_text) =
        crate::app::presentation::super_timers::build_super_timer_instances(state);
    // The buttons and texts the side's layout adds over the battlefield
    // share the timers' lanes: white boxes, then text, inside its clip.
    {
        let theme = crate::app::presentation::sidebar_render::current_sidebar_theme(state);
        let (boxes, texts) = crate::app::presentation::layout_parts::instances(
            state,
            crate::ui::added_parts::Holder::Field,
            crate::render::sidebar_text::native_radar_outline_color(theme),
            [
                state.match_state.input.camera_x,
                state.match_state.input.camera_y,
            ],
        );
        super_timer_fill.extend(boxes);
        super_timer_text.extend(texts);
    }
    // Their pictures come from the sidebar's atlas and zoom with the frame.
    let layout_field_art = crate::app::presentation::layout_parts::pictures(
        state,
        crate::ui::added_parts::Holder::Field,
        [
            state.match_state.input.camera_x,
            state.match_state.input.camera_y,
        ],
    );

    // GScreenClass_DrawText's Phobos build description, the tactical view's
    // top-right identity box; empty outside Phobos builds.
    let (build_text_fill, build_text_text) =
        crate::app::presentation::build_text::build_instances(state);
    state.renderer.bit_font.set_raster(frame_raster);
    let [
        message_fill,
        tooltip_fill,
        tooltip_border,
        super_timer_fill,
        build_text_fill,
    ] = [
        message_fill,
        tooltip_fill,
        tooltip_border,
        super_timer_fill,
        build_text_fill,
    ]
    .map(|quads| match window_raster {
        Some(raster) => quads.into_iter().map(|quad| raster.quad(quad)).collect(),
        None => quads,
    });
    // The software cursor follows them into the window, last.
    let software_cursor: std::borrow::Cow<'_, [crate::render::batch::SpriteInstance]> =
        match crate::app::presentation::window_ui::zoom_raster(state) {
            Some(raster) => ui
                .software_cursor
                .iter()
                .map(|quad| raster.quad(*quad))
                .collect(),
            None => ui.software_cursor.as_slice().into(),
        };

    // BeaconClass::Draw's label boxes (`beacon_labels`), in frame pixels.
    let (beacon_label_fill, beacon_label_outline, beacon_label_text) =
        crate::app::presentation::beacon_labels::instances(state);

    // Ares DisplayCredits' labels draw when Ares plays, the answer under
    // which the sim pays a bounty (`sim::combat::record_kill`).
    let ares = state.rules().is_some_and(|rules| rules.ares());
    let bounty_text = if ares {
        let presentation = &state.match_state.match_presentation;
        if presentation.chrono_screen.overrides_tactical_draw() {
            Vec::new()
        } else {
            let (left, top, width, height) = crate::app::input::camera::tactical_viewport_px(state);
            presentation.flying_credits.borrow().build_instances(
                &state.renderer.bit_font,
                [
                    state.match_state.input.camera_x,
                    state.match_state.input.camera_y,
                ],
                state.match_state.input.zoom_level,
                [left, top, width, height],
            )
        }
    } else {
        Vec::new()
    };

    // The sidebar's streams scroll with the UI camera, and its text with it
    // unless a raster already placed that on the surface.
    let ui_camera = state.renderer.batch_renderer.ui_camera_uniform().camera_pos;
    let (ai_order_shapes, ai_order_text) = ai_order_hud::instances(state, ui_camera);
    let text_camera = if matches!(
        crate::app::presentation::sidebar_surface::column_text(state),
        crate::app::presentation::sidebar_surface::ColumnText::Surface(Some(_))
    ) {
        [0.0; 2]
    } else {
        ui_camera
    };

    let mut fps_cameo_icon = Vec::new();
    let mut fps_pip_minimap = Vec::new();
    let mut fps_pip_overlay = Vec::new();
    if state.match_state.input.camera_3d.enabled
        && state.match_state.input.camera_3d.fps_active
        && state.match_state.input.camera_3d.fps_hud_radar_visible
    {
        let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
        // Bottom-left stacked layout: share the exact resolution-scaled coordinates with `view_3d_hud`.
        let lay = crate::app::input::camera_3d::fps_pip_hud_layout([vx, vy, vw, vh]);
        let rad_w = lay.rad_w;
        let rad_h = lay.rad_h;
        let pip_x = ui_camera[0] + lay.rad_x0;
        let pip_y = ui_camera[1] + lay.rad_y0;
        let cam = &state.match_state.input.camera_3d;
        if let Some(uid) = cam.fps_unit_id.or_else(|| cam.ghost_target.map(|(id, _)| id))
            && let (Some(rt), Some(frame), Some(atlas)) = (
                state.match_state.sim_runtime.presentation(),
                state.match_state.sim_runtime.frame(),
                state.match_state.match_presentation.sidebar_cameo_atlas.as_ref(),
            )
            && let Some(ent) = frame.object(uid)
        {
            let raw_type = rt.simulation.interner().resolve(ent.type_ref());
            if let Some(entry) = atlas.cameo(raw_type, false) {
                fps_cameo_icon.push(crate::render::batch::SpriteInstance {
                    position: [ui_camera[0] + lay.cameo_pos[0], ui_camera[1] + lay.cameo_pos[1]],
                    size: lay.cameo_size,
                    uv_origin: entry.uv_origin,
                    uv_size: entry.uv_size,
                    depth: 0.0,
                    tint: [1.0, 1.0, 1.0],
                    alpha: 1.0,
                    ..Default::default()
                });
            }
        }
        let rw = state.render_width().max(1);
        let rh = state.render_height().max(1);
        let (sc_w, sc_h) = state.match_state.input.camera_3d.fps_pip_crop_size(rw, rh);
        let sc_x = (rw - sc_w) / 2;
        let sc_y = (rh - sc_h) / 2;
        fps_pip_minimap.push(crate::render::batch::SpriteInstance {
            position: [pip_x, pip_y],
            size: [rad_w, rad_h],
            uv_origin: [sc_x as f32 / rw as f32, sc_y as f32 / rh as f32],
            uv_size: [sc_w as f32 / rw as f32, sc_h as f32 / rh as f32],
            depth: 0.0,
            tint: [1.0, 1.0, 1.0],
            alpha: 1.0,
            ..Default::default()
        });
        let pcx = pip_x + rad_w * 0.5;
        let pcy = pip_y + rad_h * 0.5;
        let push_pip_dot = |out: &mut Vec<crate::render::batch::SpriteInstance>,
                            px_pos: [f32; 2],
                            sz: f32,
                            tint: [f32; 3],
                            alpha: f32| {
            out.push(crate::render::batch::SpriteInstance {
                position: [px_pos[0] - sz * 0.5, px_pos[1] - sz * 0.5],
                size: [sz, sz],
                uv_origin: [0.0, 0.0],
                uv_size: [1.0, 1.0],
                depth: 0.0,
                tint,
                alpha,
                ..Default::default()
            });
        };
        let (pip_cam_px, pip_cam_py) = state
            .renderer
            .fps_pip_2d_target
            .as_ref()
            .and_then(|p| {
                (p.last_cam_pos[0].is_finite() && p.last_cam_pos[1].is_finite())
                    .then_some((p.last_cam_pos[0], p.last_cam_pos[1]))
            })
            .unwrap_or_else(|| {
                crate::app::input::camera_3d::pip_2d_camera_top_left(state, rw as f32, rh as f32)
            });
        let crop_ox = pip_cam_px + (rw as f32 - sc_w as f32) * 0.5;
        let crop_oy = pip_cam_py + (rh as f32 - sc_h as f32) * 0.5;
        let project_world_to_pip = |wx: f32, wy: f32, wz: f32| -> Option<[f32; 2]> {
            let lx = (wx * 256.0).round() as i32;
            let ly = (wz * 256.0).round() as i32;
            let lz = ((wy / crate::map::terrain::ELEVATION_TO_WORLD)
                * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                .round() as i32;
            let (sx, sy) = crate::util::lepton::absolute_leptons_to_screen(lx, ly, lz);
            let u = (sx - crop_ox) / sc_w.max(1) as f32;
            let v = (sy - crop_oy) / sc_h.max(1) as f32;
            ((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v))
                .then_some([pip_x + u * rad_w, pip_y + v * rad_h])
        };
        // Piloted unit / parasite host marker. The old yellow heading blocks
        // were direction-identification squares that obscured the bottom-left
        // 2D map, so they are gone; only a tiny subtle non-yellow pip remains
        // while riding a parasite host.
        let riding_parasite = state
            .match_state
            .input
            .camera_3d
            .fps_unit_id
            .zip(state.match_state.sim_runtime.frame())
            .is_some_and(|(uid, frame)| frame.fps_parasite_host(uid).is_some());
        if riding_parasite {
            push_pip_dot(
                &mut fps_pip_overlay,
                [pcx, pcy],
                2.5,
                [0.55, 0.92, 1.0],
                0.55,
            );
        }
        if let Some((aim_w, locked, in_range)) =
            crate::app::input::camera_3d::fps_pip_aim_target(state)
        {
            let col = if locked {
                if in_range {
                    [1.0, 0.28, 0.16]
                } else {
                    [0.72, 0.42, 0.42]
                }
            } else if in_range {
                [0.35, 1.0, 0.62]
            } else {
                [0.98, 0.72, 0.22]
            };
            let lx = (aim_w[0] * 256.0).round() as i32;
            let ly = (aim_w[2] * 256.0).round() as i32;
            let lz = ((aim_w[1] / crate::map::terrain::ELEVATION_TO_WORLD)
                * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                .round() as i32;
            let (sx, sy) = crate::util::lepton::absolute_leptons_to_screen(lx, ly, lz);
            let u = (sx - crop_ox) / sc_w.max(1) as f32;
            let v = (sy - crop_oy) / sc_h.max(1) as f32;
            let in_pip = (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v);
            let tp = if in_pip {
                [pip_x + u * rad_w, pip_y + v * rad_h]
            } else {
                let du = u - 0.5;
                let dv = v - 0.5;
                let max_c = du.abs().max(dv.abs()).max(1e-4);
                let s = 0.46 / max_c;
                [pip_x + (0.5 + du * s) * rad_w, pip_y + (0.5 + dv * s) * rad_h]
            };
            // Subtle dotted sightline from the piloted center to the aimed point.
            for step in 1..=5 {
                let t = step as f32 / 6.0;
                push_pip_dot(
                    &mut fps_pip_overlay,
                    [pcx + (tp[0] - pcx) * t, pcy + (tp[1] - pcy) * t],
                    2.0,
                    col,
                    if in_range { 0.48 } else { 0.28 },
                );
            }
            let dot_sz = if locked { 5.8 } else { 4.6 };
            push_pip_dot(&mut fps_pip_overlay, tp, dot_sz, col, 0.96);
            if locked || in_pip {
                let arm = if locked { 5.0 } else { 3.5 };
                for (ox, oy) in [(-arm, 0.0), (arm, 0.0), (0.0, -arm), (0.0, arm)] {
                    push_pip_dot(&mut fps_pip_overlay, [tp[0] + ox, tp[1] + oy], 2.2, col, 0.88);
                }
            }
        }
        // Linked live markers on the bottom-left minimap: airstrike laser targets,
        // live FPS missiles/tracers, active virus clouds, and autopilot waypoints.
        if let (Some(rt), Some(frame)) = (
            state.match_state.sim_runtime.presentation(),
            state.match_state.sim_runtime.frame(),
        ) {
            let sim = &rt.simulation;
            let elev_scale = crate::map::terrain::ELEVATION_TO_WORLD
                / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32;
            for ent in frame.line_sources() {
                if let Some(air) = ent.place.airstrike_designation {
                    let from_w = [
                        air.coords[0].x as f32 / 256.0,
                        air.coords[0].z as f32 * elev_scale,
                        air.coords[0].y as f32 / 256.0,
                    ];
                    let to_w = [
                        air.coords[1].x as f32 / 256.0,
                        air.coords[1].z as f32 * elev_scale,
                        air.coords[1].y as f32 / 256.0,
                    ];
                    if let Some(p1) = project_world_to_pip(to_w[0], to_w[1], to_w[2]) {
                        push_pip_dot(&mut fps_pip_overlay, p1, 6.5, [1.0, 0.18, 0.14], 0.95);
                        if let Some(p0) = project_world_to_pip(from_w[0], from_w[1], from_w[2]) {
                            for step in 1..=7 {
                                let t = step as f32 / 8.0;
                                push_pip_dot(
                                    &mut fps_pip_overlay,
                                    [p0[0] + (p1[0] - p0[0]) * t, p0[1] + (p1[1] - p0[1]) * t],
                                    2.4,
                                    [1.0, 0.30, 0.20],
                                    0.85,
                                );
                            }
                        }
                    }
                }
            }
            // Real trajectory pips are colour-coded by weapon kind: red/orange for
            // ballistic spawner missiles, cyan-white for AA, amber for Orca/BEAG
            // ordnance, lime/cyan for torpedoes.
            let pip_style = |proj_name: &str,
                             source_name: &str,
                             fallback: [f32; 3]|
             -> ([f32; 3], f32) {
                let n = proj_name.to_ascii_uppercase();
                let s = source_name.to_ascii_uppercase();
                if n.contains("TORP") {
                    ([0.35, 1.0, 0.62], 4.5)
                } else if n.contains("V3ROCKET")
                    || n.contains("DMISL")
                    || n.contains("CMISL")
                {
                    ([1.0, 0.30, 0.14], 5.5)
                } else if s == "ORCA" || s == "BEAG" {
                    ([1.0, 0.78, 0.20], 4.8)
                } else if matches!(s.as_str(), "FV" | "HTK" | "GGI" | "AEGIS" | "DEST")
                    || n.contains("MISSILE")
                    || n.contains("SAM")
                {
                    ([0.76, 0.96, 1.0], 4.3)
                } else if n.contains("HORNET") || n.contains("ASW") {
                    ([1.0, 0.78, 0.20], 5.0)
                } else {
                    (fallback, 3.4)
                }
            };
            let push_pip_trail = |out: &mut Vec<crate::render::batch::SpriteInstance>,
                                  pos: [f32; 3],
                                  dir: [f32; 3],
                                  tint: [f32; 3]| {
                let len_sq = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
                if len_sq <= 1e-8 {
                    return;
                }
                for (i, dist) in [0.42_f32, 0.84_f32].into_iter().enumerate() {
                    let tail = [
                        pos[0] - dir[0] * dist,
                        pos[1] - dir[1] * dist,
                        pos[2] - dir[2] * dist,
                    ];
                    if let Some(tp) = project_world_to_pip(tail[0], tail[1], tail[2]) {
                        push_pip_dot(
                            out,
                            tp,
                            2.4 - i as f32 * 0.7,
                            tint,
                            0.60 - i as f32 * 0.20,
                        );
                    }
                }
            };
            let shooter_type = |id: u64| -> String {
                sim.entities()
                    .get(id)
                    .map(|e| sim.interner().resolve(e.type_ref()).to_ascii_uppercase())
                    .unwrap_or_default()
            };
            // FPS stand-alone bullets / rockets already carry their own world
            // position and velocity.
            for b in sim.fps_bullets() {
                let (col, sz) = pip_style(&b.projectile_name, &shooter_type(b.shooter_id), b.color);
                if let Some(bp) = project_world_to_pip(b.pos[0], b.pos[1], b.pos[2]) {
                    push_pip_dot(&mut fps_pip_overlay, bp, sz, col, 0.94);
                }
                let vl = (b.vel[0] * b.vel[0] + b.vel[1] * b.vel[1] + b.vel[2] * b.vel[2]).sqrt();
                if vl > 1e-4 {
                    push_pip_trail(
                        &mut fps_pip_overlay,
                        b.pos,
                        [b.vel[0] / vl, b.vel[1] / vl, b.vel[2] / vl],
                        col,
                    );
                }
            }
            // Real simulation projectiles: lepton positions/velocities mapped to
            // world cells, then projected onto the 2D PiP crop.
            for (_, projectile) in sim.projectiles().iter() {
                let coord = projectile.position();
                let world = [
                    coord.x as f32 / 256.0,
                    coord.z as f32 * elev_scale,
                    coord.y as f32 / 256.0,
                ];
                let pname = projectile
                    .payload()
                    .projectile_type()
                    .map(|id| sim.interner().resolve(id).to_ascii_uppercase())
                    .unwrap_or_default();
                let (col, sz) =
                    pip_style(&pname, &shooter_type(projectile.source_id()), [1.0, 0.55, 0.25]);
                if let Some(pp) = project_world_to_pip(world[0], world[1], world[2]) {
                    push_pip_dot(&mut fps_pip_overlay, pp, sz * 0.85, col, 0.90);
                }
                let vel = projectile.velocity();
                let vworld = [
                    (f64::from_bits(vel.x.bits()) as f32) / 256.0,
                    (f64::from_bits(vel.z.bits()) as f32) * elev_scale,
                    (f64::from_bits(vel.y.bits()) as f32) / 256.0,
                ];
                let vl = (vworld[0] * vworld[0]
                    + vworld[1] * vworld[1]
                    + vworld[2] * vworld[2])
                    .sqrt();
                if vl > 1e-4 {
                    push_pip_trail(
                        &mut fps_pip_overlay,
                        world,
                        [vworld[0] / vl, vworld[1] / vl, vworld[2] / vl],
                        col,
                    );
                }
            }
            // Airborne spawner children that live as real entities
            // (`V3ROCKET`/`DMISL`/`CMISL`/`HORNET`/`ASW`).
            for ent in frame.objects() {
                if !ent.is_object_alive() || ent.in_limbo() {
                    continue;
                }
                if !matches!(
                    ent.category(),
                    crate::map::entities::EntityCategory::Aircraft
                        | crate::map::entities::EntityCategory::Unit
                ) {
                    continue;
                }
                let raw = sim.interner().resolve(ent.type_ref()).to_ascii_uppercase();
                let (col, sz) = match raw.as_str() {
                    "V3ROCKET" | "DMISL" | "CMISL" => ([1.0, 0.30, 0.14], 5.5),
                    "HORNET" => ([1.0, 0.78, 0.20], 5.0),
                    "ASW" => ([0.45, 0.95, 1.0], 5.0),
                    _ => continue,
                };
                let pos = ent.position;
                let wx = f32::from(pos.rx()) + pos.sub_x().to_num::<f32>() / 256.0;
                let wz = f32::from(pos.ry()) + pos.sub_y().to_num::<f32>() / 256.0;
                let z_lep = pos.exact_z_leptons().unwrap_or_else(|| {
                    i32::from(pos.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                });
                let wy = z_lep as f32 * elev_scale;
                if let Some(pp) = project_world_to_pip(wx, wy, wz) {
                    push_pip_dot(&mut fps_pip_overlay, pp, sz, col, 0.95);
                }
            }
            for (cx, cy) in sim.fps_virus_cloud_cells() {
                if let Some(cp) = project_world_to_pip(
                    f32::from(cx) + 0.5,
                    0.2,
                    f32::from(cy) + 0.5,
                ) {
                    push_pip_dot(&mut fps_pip_overlay, cp, 5.5, [0.35, 1.0, 0.35], 0.72);
                }
            }
            if let Some(target_cell) = sim.fps_aircraft_rtb_target()
                && let Some(wp) = project_world_to_pip(
                    f32::from(target_cell.0) + 0.5,
                    0.2,
                    f32::from(target_cell.1) + 0.5,
                )
            {
                push_pip_dot(&mut fps_pip_overlay, wp, 6.0, [0.28, 0.96, 0.65], 0.90);
            }
            if let Some(bay_id) = sim.fps_miner_auto_return_bay()
                && let Some(bay) = sim.entities().get(bay_id)
                && let Some(wp) = project_world_to_pip(
                    f32::from(bay.position.rx()) + 0.5,
                    0.2,
                    f32::from(bay.position.ry()) + 0.5,
                )
            {
                push_pip_dot(&mut fps_pip_overlay, wp, 6.0, [0.98, 0.85, 0.25], 0.90);
            }
            // Active AI directive on the bottom-left PiP: area directives show
            // their real radius outline, unit directives a pulsing cross lock.
            if let Some(marker) = ai_order_markers::active_marker(state)
                && let Some((cx, cz, _ground_y)) = ai_order_markers::marker_world_center(
                    &marker,
                    Some(frame),
                    sim.resolved_terrain(),
                )
            {
                let rgb = marker.rgb();
                let tint = [
                    f32::from(rgb[0]) / 255.0,
                    f32::from(rgb[1]) / 255.0,
                    f32::from(rgb[2]) / 255.0,
                ];
                let elev = |x: f32, z: f32| -> f32 {
                    sim.resolved_terrain()
                        .and_then(|terrain| {
                            terrain.cell(
                                x.floor().max(0.0) as u16,
                                z.floor().max(0.0) as u16,
                            )
                        })
                        .map_or(0.0, |cell| {
                            f32::from(cell.level) * crate::map::terrain::ELEVATION_TO_WORLD
                        })
                };
                let pulse = 0.68
                    + 0.32
                        * (crate::app::match_runtime::frame_pacer::wall_clock_ms() as f32
                            * 0.001
                            * std::f32::consts::TAU)
                            .cos();
                let area = !marker.unit_target
                    && marker.kind != ai_order_markers::MarkerKind::Rally;
                if area {
                    let (rings, count): ([(f32, bool); 2], usize) = match marker.kind {
                        ai_order_markers::MarkerKind::Strike => (
                            [
                                (marker.inner.max(0.8), false),
                                (marker.outer.max(2.0), true),
                            ],
                            2,
                        ),
                        ai_order_markers::MarkerKind::Occupy => (
                            [
                                (marker.inner.max(2.0), false),
                                (marker.outer.max(marker.inner + 1.0), true),
                            ],
                            2,
                        ),
                        ai_order_markers::MarkerKind::Rally => ([(0.0, false); 2], 0),
                    };
                    for &(radius, dashed) in &rings[..count] {
                        let steps = 32usize;
                        for index in 0..steps {
                            if dashed && index % 2 != 0 {
                                continue;
                            }
                            let angle =
                                index as f32 / steps as f32 * std::f32::consts::TAU;
                            let x = cx + angle.cos() * radius;
                            let z = cz + angle.sin() * radius;
                            if let Some(point) =
                                project_world_to_pip(x, elev(x, z), z)
                            {
                                push_pip_dot(
                                    &mut fps_pip_overlay,
                                    point,
                                    if dashed { 2.0 } else { 2.6 },
                                    tint,
                                    if dashed { 0.82 } else { 0.95 },
                                );
                            }
                        }
                    }
                    if let Some(center) = project_world_to_pip(cx, elev(cx, cz), cz) {
                        push_pip_dot(
                            &mut fps_pip_overlay,
                            center,
                            3.2 + 2.2 * pulse,
                            tint,
                            1.0,
                        );
                    }
                } else if let Some(center) = project_world_to_pip(cx, elev(cx, cz), cz) {
                    for (dx, dy) in [(0.0, -6.0), (0.0, 6.0), (-6.0, 0.0), (6.0, 0.0)] {
                        push_pip_dot(
                            &mut fps_pip_overlay,
                            [center[0] + dx, center[1] + dy],
                            2.4,
                            tint,
                            0.92,
                        );
                    }
                    push_pip_dot(
                        &mut fps_pip_overlay,
                        center,
                        3.4 + 2.6 * pulse,
                        tint,
                        1.0,
                    );
                    push_pip_dot(
                        &mut fps_pip_overlay,
                        center,
                        1.8,
                        [1.0, 1.0, 1.0],
                        0.9,
                    );
                }
            }
        }
    }

    // Recorded ahead of every pass that draws them (`InstanceBufferPool::
    // record_uploads`).
    let renderer = &mut state.renderer;
    let mut pool = renderer
        .instance_pool
        .record_uploads(&renderer.gpu.device, encoder);

    // Debug overlays
    pool.upload("debug_pathgrid", &debug.pathgrid);
    pool.upload("debug_cell_grid", &debug.cell_grid);
    pool.upload("debug_path", &debug.path);
    pool.upload("debug_foot_stroke", &debug.foot_stroke);
    pool.upload("debug_foot_nodes", &debug.foot_nodes);
    pool.upload("debug_foot_text", &debug.foot_text);
    pool.upload("debug_heightmap", &debug.heightmap);

    // Terrain + overlays
    pool.upload("terrain", &world.terrain.normal);
    pool.upload("cell_body", &world.cell_bodies);
    pool.upload(
        "building_status_text",
        &world.building_status_text.instances,
    );
    pool.upload("fogged_objects", &world.fogged_objects.instances);
    for (layer, objects) in world.object_layers.iter().enumerate() {
        pool.upload_page("object_layer", layer, &objects.instances);
        pool.upload_page("object_extras", layer, &objects.extras_instances);
    }
    pool.upload("overlay_bridge_body_shadow", &world.bridge_body_shadow);
    // Smudges: drawn inside the terrain layer, before the cell bodies,
    // matching the native per-cell tile-then-smudge dispatch.
    pool.upload("smudge", &world.smudge);

    // Residual effects keep their existing uploads and pass ownership.
    pool.upload("cell_sparkles", &world.cell_sparkles);
    pool.upload("layout_field_art", &layout_field_art);
    pool.upload("identity_fill", &world.identity.rectangles);
    pool.upload("identity_text", &world.identity.text);
    pool.upload("super_timer_fill", &super_timer_fill);
    pool.upload("super_timer_text", &super_timer_text);
    pool.upload("build_text_fill", &build_text_fill);
    pool.upload("build_text_text", &build_text_text);
    if ares {
        pool.upload("bounty_text", &bounty_text);
    }

    // UI overlays
    for (house, beacons) in ui.beacons.iter().enumerate() {
        pool.upload_page("beacons", house, beacons);
    }
    pool.upload("beacon_label_fill", &beacon_label_fill);
    pool.upload("beacon_label_outline", &beacon_label_outline);
    pool.upload("beacon_label_text", &beacon_label_text);
    pool.upload("drag", &ui.drag);
    pool.upload("ground_marks", &ui.ground_marks);
    pool.upload_strokes("ground_strokes", &ui.ground_strokes);
    pool.upload("software_cursor", &software_cursor);
    pool.upload("placement", &ui.placement);
    #[cfg(feature = "phobos")]
    pool.upload("placement_ghost", &ui.placement_ghost);
    pool.upload_strokes("factory_rally_first", &ui.factory_rally_first);
    pool.upload_strokes("target_lines", &ui.target_line);
    pool.upload_strokes("factory_rally_second", &ui.factory_rally_second);

    // Sidebar + minimap
    pool.upload_following("minimap", &sidebar.minimap, ui_camera);
    pool.upload_following("viewport_rect", &sidebar.viewport_rect, ui_camera);
    pool.upload_following(
        "radar_content_boundary",
        &sidebar.content_boundary,
        ui_camera,
    );
    pool.upload_following("sidebar_chrome", &sidebar.chrome, ui_camera);
    pool.upload_following("command_bar", &sidebar.command_bar, ui_camera);
    pool.upload_following("radar_anim", &sidebar.radar_anim, ui_camera);
    pool.upload_following("sidebar_cameo", &sidebar.cameo, ui_camera);
    pool.upload_following("sidebar_cameo_hover", &sidebar.cameo_hover, ui_camera);
    pool.upload_following("sidebar_unavailable", &sidebar.unavailable, ui_camera);
    pool.upload_following("sidebar_flash", &sidebar.flash, ui_camera);
    pool.upload_following("sidebar_gclock", &sidebar.gclock, ui_camera);
    pool.upload_following("sidebar_queue_overlay", &sidebar.queue_overlay, ui_camera);
    pool.upload_following("sidebar_queue_text", &sidebar.queue_text, text_camera);
    pool.upload_following("sidebar_label_overlay", &sidebar.label_overlay, ui_camera);
    pool.upload_following("sidebar_label_text", &sidebar.label_text, text_camera);
    pool.upload_following("sidebar_cameo_overlay", &sidebar.cameo_overlay, ui_camera);
    pool.upload_following("sidebar_text", &sidebar.text, text_camera);
    #[cfg(feature = "phobos")]
    {
        pool.upload("sw_sidebar_chrome", &sidebar.sw_sidebar_chrome);
        pool.upload("sw_sidebar_cameo", &sidebar.sw_sidebar_cameo);
        pool.upload("sw_sidebar_gclock", &sidebar.sw_sidebar_gclock);
        pool.upload("sw_sidebar_hover", &sidebar.sw_sidebar_hover);
        pool.upload("sw_sidebar_overlay", &sidebar.sw_sidebar_overlay);
        pool.upload("sw_sidebar_text", &sidebar.sw_sidebar_text);
    }
    pool.upload("message_text", &message_text);
    pool.upload("message_fill", &message_fill);
    pool.upload("outcome_shape", &outcome_shape);
    pool.upload("outcome_text", &outcome_text);
    pool.upload("tooltip_fill", &tooltip_fill);
    pool.upload("tooltip_border", &tooltip_border);
    pool.upload("tooltip_text", &tooltip_text);
    pool.upload_following("fps_cameo_icon", &fps_cameo_icon, ui_camera);
    pool.upload_following("fps_pip_minimap", &fps_pip_minimap, ui_camera);
    pool.upload_following("fps_pip_overlay", &fps_pip_overlay, ui_camera);
    pool.upload_following("ai_order_shapes", &ai_order_shapes, ui_camera);
    pool.upload_following("ai_order_text", &ai_order_text, ui_camera);
    rendered_verdict
}

#[cfg(all(test, tests_app_presentation_render))]
mod tests {
    include!("../render_tests.rs");
}
