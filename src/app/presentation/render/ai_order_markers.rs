//! AI tactical directive markers (`Alt+4..6` and the active directive).
//!
//! The simulation owns the active directive and its live target; this module
//! projects it into the four map carriers: the 2D battlefield surface, the
//! sidebar radar, the FPS PiP radar and the 3D/FPS world pass. It also lowers
//! the pending pick's hover preview, so a targeted order shows exactly what it
//! will hit before the click lands.
//!
//! Shape language (kept identical across carriers):
//! - `PrecisionStrike` on a unit: rotating corner lock frame, centre diamond,
//!   a tight 1.5-cell foot ring and a thin red vertical lock beam. A named unit
//!   never draws the wide strike circle.
//! - `PrecisionStrike` on a cell: a dashed 12-cell strike ring, a 2-cell cross
//!   star and a thin centre beam.
//! - `Occupy`: solid 6-cell hold ring plus dashed 16-cell counter-attack ring
//!   (or an octagonal double guard frame around a named unit) and a flag beam.
//! - `RallyForce`: amber diamond and 4-cell rally ring. A first-person rally of
//!   the possessed unit itself draws only the soft foot ring so it never
//!   blocks the player's view.
//!
//! Nothing here feeds presentation state back into the simulation.

use glam::Vec3;

use crate::app::AppState;
use crate::app::input::{camera_3d, control_modes, entity_pick};
use crate::app::match_runtime::sim_tick::screen_point_to_world_cell;
use crate::app::presentation::frame::PresentationFrame;
use crate::app::presentation::target_lines::TacticalViewport;
use crate::map::resolved_terrain::ResolvedTerrainGrid;
use crate::render::batch::SpriteInstance;
use crate::render::native_surface_format::RGB565;
use crate::render::surface_line::{SurfaceStroke, StoreGate, clip_line};
use crate::render::world_3d::sample_terrain_world_y;
use crate::render::world_3d_fx::{FxVertex3D, push_beam_segment};
use crate::sim::world::{RtsDirective, RtsTarget, player_rts_zone_radii};
use crate::util::lepton::{GROUND_LEVEL_HEIGHT_LEPTONS, LEPTONS_PER_CELL_I32};

/// Strike red-orange, occupy emerald and rally amber.
pub(super) const STRIKE_RGB: [u8; 3] = [255, 64, 42];
pub(super) const OCCUPY_RGB: [u8; 3] = [46, 235, 166];
pub(super) const RALLY_RGB: [u8; 3] = [255, 204, 56];

const STRIKE_RGBA: [f32; 4] = [1.0, 0.25, 0.16, 0.94];
const OCCUPY_RGBA: [f32; 4] = [0.18, 0.92, 0.65, 0.94];
const RALLY_RGBA: [f32; 4] = [1.0, 0.80, 0.22, 0.94];

/// The three directives that place a visible marker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MarkerKind {
    Strike,
    Occupy,
    Rally,
}

/// A resolved directive marker. `cell` is the authoritative live cell from
/// `player_rts_effective_target`; `entity` follows a named, moving unit.
#[derive(Clone, Copy, Debug)]
pub(super) struct OrderMarker {
    pub kind: MarkerKind,
    pub cell: Option<(u16, u16)>,
    pub entity: Option<u64>,
    /// The directive names a live unit rather than an area (unit lock frame).
    pub unit_target: bool,
    /// Inner hold/aim radius (2.0 strike, 6.0 occupy, 4.0 rally).
    pub inner: f32,
    /// Outer strike/engage radius (12.0 strike, 16.0 occupy).
    pub outer: f32,
    pub preview: bool,
}

impl OrderMarker {
    pub(super) fn rgb(self) -> [u8; 3] {
        match self.kind {
            MarkerKind::Strike => STRIKE_RGB,
            MarkerKind::Occupy => OCCUPY_RGB,
            MarkerKind::Rally => RALLY_RGB,
        }
    }

    /// The marker colour with the pending preview dimmed.
    pub(super) fn rgba(self) -> [f32; 4] {
        let base = match self.kind {
            MarkerKind::Strike => STRIKE_RGBA,
            MarkerKind::Occupy => OCCUPY_RGBA,
            MarkerKind::Rally => RALLY_RGBA,
        };
        if self.preview {
            [base[0], base[1], base[2], base[3] * 0.52]
        } else {
            base
        }
    }
}

/// The active delegated directive as a drawable marker.
pub(super) fn active_marker(state: &AppState) -> Option<OrderMarker> {
    let runtime = state.match_state.sim_runtime.presentation()?;
    let (directive, cell, entity) = runtime.simulation.player_rts_effective_target()?;
    marker_for(directive, cell, entity, false)
}

/// The pending `Alt+4/5/6` pick under the cursor as a semi-transparent
/// preview. `Normal`, `ActiveDefense` and `PlannedAttack` have no pick and
/// therefore no preview.
pub(super) fn pending_preview(state: &AppState) -> Option<OrderMarker> {
    let order = control_modes::pending_ai_order(state)?;
    let (cursor_x, cursor_y) = state.cursor_position();
    let camera = &state.match_state.input.camera_3d;
    let (entity, cell) = if camera.enabled {
        let exclude = (!camera.fps_third_person)
            .then_some(camera.fps_unit_id)
            .flatten();
        (
            camera_3d::pick_entity_id_under_ray(state, cursor_x, cursor_y, exclude),
            camera_3d::screen_to_ray_world_cell(state, cursor_x, cursor_y)
                .and_then(|(rx, ry, _)| terrain_cell(state, rx, ry)),
        )
    } else {
        let entity = entity_pick::cursor_hover_object(state)
            .and_then(|hover| hover.techno())
            .map(|target| target.stable_id);
        let (rx, ry) = screen_point_to_world_cell(state, cursor_x, cursor_y);
        (entity, terrain_cell(state, f32::from(rx), f32::from(ry)))
    };
    preview_for_hover(state, order, entity, cell)
}

fn preview_for_hover(
    state: &AppState,
    order: control_modes::AiOrder,
    entity: Option<u64>,
    cell: Option<(u16, u16)>,
) -> Option<OrderMarker> {
    let runtime = state.match_state.sim_runtime.presentation()?;
    let sim = &runtime.simulation;
    match order {
        control_modes::AiOrder::PrecisionStrike => {
            if let Some(id) = entity {
                let directive = RtsDirective::PrecisionStrike(RtsTarget::Entity(id));
                if sim.player_rts_directive_admits(directive) {
                    return marker_for(
                        directive,
                        live_entity_cell(state, id).or(cell),
                        Some(id),
                        true,
                    );
                }
            }
            let (rx, ry) = cell?;
            marker_for(
                RtsDirective::PrecisionStrike(RtsTarget::Cell { rx, ry }),
                Some((rx, ry)),
                None,
                true,
            )
        }
        control_modes::AiOrder::Occupy => {
            if let Some((rx, ry)) = cell {
                return marker_for(
                    RtsDirective::Occupy(RtsTarget::Cell { rx, ry }),
                    Some((rx, ry)),
                    None,
                    true,
                );
            }
            let id = entity?;
            let directive = RtsDirective::Occupy(RtsTarget::Entity(id));
            sim.player_rts_directive_admits(directive)
                .then(|| marker_for(directive, live_entity_cell(state, id), Some(id), true))
                .flatten()
        }
        control_modes::AiOrder::RallyForce => {
            let id = entity?;
            let directive = RtsDirective::RallyForce(Some(id));
            if !sim.player_rts_directive_admits(directive) {
                return None;
            }
            marker_for(directive, live_entity_cell(state, id), Some(id), true)
        }
        control_modes::AiOrder::Normal
        | control_modes::AiOrder::ActiveDefense
        | control_modes::AiOrder::PlannedAttack => None,
    }
}

fn marker_for(
    directive: RtsDirective,
    cell: Option<(u16, u16)>,
    entity: Option<u64>,
    preview: bool,
) -> Option<OrderMarker> {
    let (kind, unit_target) = match directive {
        RtsDirective::PrecisionStrike(target) => {
            (MarkerKind::Strike, matches!(target, RtsTarget::Entity(_)))
        }
        RtsDirective::Occupy(target) => {
            (MarkerKind::Occupy, matches!(target, RtsTarget::Entity(_)))
        }
        RtsDirective::RallyForce(_) => (MarkerKind::Rally, true),
        RtsDirective::Normal | RtsDirective::ActiveDefense | RtsDirective::PlannedAttack => {
            return None;
        }
    };
    let (inner, outer) = player_rts_zone_radii(directive)?;
    if cell.is_none() && entity.is_none() {
        return None;
    }
    Some(OrderMarker {
        kind,
        cell,
        entity,
        unit_target,
        inner,
        outer,
        preview,
    })
}

fn live_entity_cell(state: &AppState, id: u64) -> Option<(u16, u16)> {
    let runtime = state.match_state.sim_runtime.presentation()?;
    runtime
        .simulation
        .entities()
        .get(id)
        .map(|entity| (entity.position.rx(), entity.position.ry()))
}

fn terrain_cell(state: &AppState, rx: f32, ry: f32) -> Option<(u16, u16)> {
    if rx < 0.0 || ry < 0.0 {
        return None;
    }
    let cell = (rx.floor() as u16, ry.floor() as u16);
    let runtime = state.match_state.sim_runtime.presentation()?;
    runtime
        .simulation
        .resolved_terrain()
        .and_then(|terrain| terrain.cell(cell.0, cell.1).map(|_| cell))
}

/// The world-space centre of a marker: the live unit position when it names a
/// unit, else the resolved cell's centre. The returned y is the sampled ground
/// height, which is what every ground ring and lock frame sits on.
pub(super) fn marker_world_center(
    marker: &OrderMarker,
    frame: Option<&PresentationFrame>,
    terrain: Option<&ResolvedTerrainGrid>,
) -> Option<(f32, f32, f32)> {
    if let Some(id) = marker.entity
        && let Some(object) = frame.and_then(|frame| frame.object(id))
        && object.is_object_alive()
        && !object.in_limbo()
    {
        let cx = f32::from(object.position.rx())
            + object.position.sub_x().to_num::<f32>() / LEPTONS_PER_CELL_I32 as f32;
        let cz = f32::from(object.position.ry())
            + object.position.sub_y().to_num::<f32>() / LEPTONS_PER_CELL_I32 as f32;
        return Some((cx, cz, sample_terrain_world_y(terrain, cx, cz)));
    }
    let (rx, ry) = marker.cell?;
    let cx = f32::from(rx) + 0.5;
    let cz = f32::from(ry) + 0.5;
    Some((cx, cz, sample_terrain_world_y(terrain, cx, cz)))
}

fn ground_z(terrain: Option<&ResolvedTerrainGrid>, x: f32, y: f32) -> i32 {
    terrain
        .and_then(|terrain| {
            terrain.cell(x.floor().max(0.0) as u16, y.floor().max(0.0) as u16)
        })
        .map_or(0, |cell| i32::from(cell.level) * GROUND_LEVEL_HEIGHT_LEPTONS)
}

// ---------------------------------------------------------------------------
// 2D battlefield surface stores
// ---------------------------------------------------------------------------

/// Dashed ring pattern: crisp uniform 50% duty cycle (4px on, 4px off, steady phase).
const DASH: [u8; 16] = [1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0];

fn projection_phase(_wall_ms: u32) -> i32 {
    0
}

/// Ground area circles for the 2D battlefield pass (`ground_strokes`).
pub(super) fn build_ground_strokes(
    state: &AppState,
    view: TacticalViewport,
    wall_ms: u32,
) -> Vec<SurfaceStroke> {
    let mut out = Vec::new();
    let terrain = battle_terrain(state);
    let frame = state.match_state.sim_runtime.frame();
    let phase = projection_phase(wall_ms);
    if let Some(marker) = active_marker(state) {
        push_ground_2d(&mut out, &marker, frame, terrain, phase, view);
    }
    if let Some(marker) = pending_preview(state) {
        push_ground_2d(&mut out, &marker, frame, terrain, phase, view);
    }
    out
}

/// Unit lock frames and area centre crosses for the 2D `target_lines` pass,
/// drawn after the ground and objects so they stay readable over sprites.
pub(super) fn build_target_lines(
    state: &AppState,
    view: TacticalViewport,
    wall_ms: u32,
) -> Vec<SurfaceStroke> {
    let mut out = Vec::new();
    let terrain = battle_terrain(state);
    let frame = state.match_state.sim_runtime.frame();
    let phase = projection_phase(wall_ms);
    if let Some(marker) = active_marker(state) {
        push_frames_2d(&mut out, &marker, frame, terrain, phase, wall_ms, view);
    }
    if let Some(marker) = pending_preview(state) {
        push_frames_2d(&mut out, &marker, frame, terrain, phase, wall_ms, view);
    }
    out
}

fn battle_terrain(state: &AppState) -> Option<&ResolvedTerrainGrid> {
    state
        .match_state
        .sim_runtime
        .presentation()?
        .simulation
        .resolved_terrain()
}

fn push_ground_2d(
    out: &mut Vec<SurfaceStroke>,
    marker: &OrderMarker,
    frame: Option<&PresentationFrame>,
    terrain: Option<&ResolvedTerrainGrid>,
    phase: i32,
    view: TacticalViewport,
) {
    let Some((cx, cz, _ground_y)) = marker_world_center(marker, frame, terrain) else {
        return;
    };
    let rgb = dimmed(marker);
    match marker.kind {
        MarkerKind::Strike if marker.unit_target => {
            emit_ring(
                out,
                cx,
                cz,
                1.5,
                32,
                rgb,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
        MarkerKind::Strike => {
            emit_ring(
                out,
                cx,
                cz,
                marker.outer.max(2.0),
                96,
                rgb,
                true,
                phase,
                terrain,
                view,
            );
            emit_ring(out, cx, cz, marker.inner.max(0.8), 24, rgb, true, phase, terrain, view);
        }
        MarkerKind::Occupy if marker.unit_target => {
            emit_ring(
                out,
                cx,
                cz,
                marker.inner.max(2.0),
                64,
                rgb,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
        MarkerKind::Occupy => {
            emit_ring(
                out,
                cx,
                cz,
                marker.inner.max(2.0),
                56,
                rgb,
                marker.preview,
                phase,
                terrain,
                view,
            );
            emit_ring(
                out,
                cx,
                cz,
                marker.outer.max(marker.inner + 1.0),
                112,
                rgb,
                true,
                phase,
                terrain,
                view,
            );
        }
        MarkerKind::Rally => {
            emit_ring(
                out,
                cx,
                cz,
                marker.inner.max(2.0),
                48,
                rgb,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
    }
}

fn push_frames_2d(
    out: &mut Vec<SurfaceStroke>,
    marker: &OrderMarker,
    frame: Option<&PresentationFrame>,
    terrain: Option<&ResolvedTerrainGrid>,
    phase: i32,
    wall_ms: u32,
    view: TacticalViewport,
) {
    let Some((cx, cz, _ground_y)) = marker_world_center(marker, frame, terrain) else {
        return;
    };
    let rgb = dimmed(marker);
    match marker.kind {
        MarkerKind::Strike if marker.unit_target => {
            // Rotating four-corner lock, centre diamond and a tiny cross.
            let angle = (wall_ms as f32 * 0.0016) % std::f32::consts::TAU;
            let corners = bracket_segments(cx, cz, 1.15, 0.45, angle);
            for (a, b) in corners {
                emit_world_segment(out, a, b, rgb, 2, marker.preview, phase, terrain, view);
            }
            emit_polygon(
                out,
                &diamond(cx, cz, 1.3),
                rgb,
                2,
                marker.preview,
                phase,
                terrain,
                view,
            );
            let arms = star_arms(cx, cz, 0.55, 0.9);
            for (a, b) in arms {
                emit_world_segment(out, a, b, rgb, 1, marker.preview, phase, terrain, view);
            }
        }
        MarkerKind::Strike => {
            let arms = star_arms(cx, cz, marker.inner.max(0.8) * 0.45, marker.inner.max(0.8));
            for (a, b) in arms {
                emit_world_segment(out, a, b, rgb, 2, marker.preview, phase, terrain, view);
            }
            emit_polygon(
                out,
                &diamond(cx, cz, 0.6),
                rgb,
                2,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
        MarkerKind::Occupy if marker.unit_target => {
            // Octagonal double guard frame: an axis square and a diamond.
            emit_polygon(
                out,
                &square(cx, cz, 1.25),
                rgb,
                2,
                marker.preview,
                phase,
                terrain,
                view,
            );
            emit_polygon(
                out,
                &diamond(cx, cz, 1.35),
                rgb,
                2,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
        MarkerKind::Occupy => {
            let arms = star_arms(cx, cz, 0.4, 1.15);
            for (a, b) in arms {
                emit_world_segment(out, a, b, rgb, 2, marker.preview, phase, terrain, view);
            }
            emit_polygon(
                out,
                &diamond(cx, cz, 1.35),
                rgb,
                2,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
        MarkerKind::Rally => {
            emit_polygon(
                out,
                &diamond(cx, cz, 1.0),
                rgb,
                2,
                marker.preview,
                phase,
                terrain,
                view,
            );
        }
    }
}

fn dimmed(marker: &OrderMarker) -> [u8; 3] {
    let rgb = marker.rgb();
    if marker.preview {
        [
            (u16::from(rgb[0]) * 3 / 4) as u8,
            (u16::from(rgb[1]) * 3 / 4) as u8,
            (u16::from(rgb[2]) * 3 / 4) as u8,
        ]
    } else {
        rgb
    }
}

fn project_world([x, y]: [f32; 2], terrain: Option<&ResolvedTerrainGrid>, view: TacticalViewport) -> [i32; 2] {
    let z = ground_z(terrain, x, y);
    let (sx, sy) = crate::util::lepton::absolute_leptons_to_screen(
        (x * LEPTONS_PER_CELL_I32 as f32).round() as i32,
        (y * LEPTONS_PER_CELL_I32 as f32).round() as i32,
        z,
    );
    [
        sx as i32 - view.camera[0] + view.clip[0],
        sy as i32 - view.camera[1] + view.clip[1],
    ]
}

fn emit_ring(
    out: &mut Vec<SurfaceStroke>,
    cx: f32,
    cz: f32,
    radius: f32,
    segments: usize,
    rgb: [u8; 3],
    dashed: bool,
    phase: i32,
    terrain: Option<&ResolvedTerrainGrid>,
    view: TacticalViewport,
) {
    if radius <= 0.05 || segments < 4 {
        return;
    }
    let points = circle_points(cx, cz, radius, segments);
    emit_polygon(out, &points, rgb, 1, dashed, phase, terrain, view);
}

fn emit_polygon(
    out: &mut Vec<SurfaceStroke>,
    points: &[[f32; 2]],
    rgb: [u8; 3],
    width: i32,
    dashed: bool,
    phase: i32,
    terrain: Option<&ResolvedTerrainGrid>,
    view: TacticalViewport,
) {
    if points.len() < 2 {
        return;
    }
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        emit_world_segment(
            out,
            a,
            b,
            rgb,
            width,
            dashed,
            phase,
            terrain,
            view,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_world_segment(
    out: &mut Vec<SurfaceStroke>,
    a: [f32; 2],
    b: [f32; 2],
    rgb: [u8; 3],
    width: i32,
    dashed: bool,
    phase: i32,
    terrain: Option<&ResolvedTerrainGrid>,
    view: TacticalViewport,
) {
    let from = project_world(a, terrain, view);
    let to = project_world(b, terrain, view);
    let word = RGB565.pack_rgb8(rgb);
    let minor = usize::from((to[1] - from[1]).abs() < (to[0] - from[0]).abs());
    if dashed {
        let mut start = from;
        let mut end = to;
        start[minor] += width / 2;
        end[minor] += width / 2;
        if clip_line(&mut start, &mut end, view.clip) {
            out.push(SurfaceStroke::patterned(
                start,
                end,
                &DASH,
                phase,
                word,
                StoreGate::All,
                view.camera,
            ));
        }
        return;
    }
    for offset in width / 2 - width + 1..=width / 2 {
        let mut start = from;
        let mut end = to;
        start[minor] += offset;
        end[minor] += offset;
        if clip_line(&mut start, &mut end, view.clip) {
            out.push(SurfaceStroke::solid(start, end, word, view.camera));
        }
    }
}

fn circle_points(cx: f32, cz: f32, radius: f32, segments: usize) -> Vec<[f32; 2]> {
    (0..segments)
        .map(|index| {
            let angle = index as f32 / segments as f32 * std::f32::consts::TAU;
            [cx + angle.cos() * radius, cz + angle.sin() * radius]
        })
        .collect()
}

fn diamond(cx: f32, cz: f32, radius: f32) -> [[f32; 2]; 4] {
    [
        [cx, cz - radius],
        [cx + radius, cz],
        [cx, cz + radius],
        [cx - radius, cz],
    ]
}

fn square(cx: f32, cz: f32, half: f32) -> [[f32; 2]; 4] {
    [
        [cx - half, cz - half],
        [cx + half, cz - half],
        [cx + half, cz + half],
        [cx - half, cz + half],
    ]
}

/// Eight radiating arms (plus and diagonal), each from `inner` to `outer`.
fn star_arms(cx: f32, cz: f32, inner: f32, outer: f32) -> [([f32; 2], [f32; 2]); 8] {
    std::array::from_fn(|index| {
        let angle = index as f32 * std::f32::consts::FRAC_PI_4;
        let (sin, cos) = angle.sin_cos();
        (
            [cx + cos * inner, cz + sin * inner],
            [cx + cos * outer, cz + sin * outer],
        )
    })
}

/// Four L-shaped lock corners rotated about the target.
fn bracket_segments(
    cx: f32,
    cz: f32,
    half: f32,
    arm: f32,
    angle: f32,
) -> [([f32; 2], [f32; 2]); 8] {
    let (sin, cos) = angle.sin_cos();
    let rotate = |x: f32, z: f32| [cx + x * cos - z * sin, cz + x * sin + z * cos];
    let mut out = [([0.0; 2], [0.0; 2]); 8];
    for (corner, (sx, sz)) in [(1.0f32, 1.0f32), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0)]
        .into_iter()
        .enumerate()
    {
        let anchor = rotate(sx * half, sz * half);
        let along_x = rotate(sx * half - sx * arm, sz * half);
        let along_z = rotate(sx * half, sz * half - sz * arm);
        out[corner * 2] = (anchor, along_x);
        out[corner * 2 + 1] = (anchor, along_z);
    }
    out
}

// ---------------------------------------------------------------------------
// Sidebar radar (2D) marker dots
// ---------------------------------------------------------------------------

/// Marker dots appended to the sidebar `viewport_rect` stream. They use the
/// minimap's own generated-primary projection, so they land on the same pixels
/// the radar picture does and clip at its letterbox margins.
pub(super) fn build_minimap_marker_instances(
    state: &AppState,
    minimap: &crate::render::radar::minimap::MinimapRenderer,
    rect: [f32; 4],
    camera: [f32; 2],
) -> Vec<SpriteInstance> {
    let mut out = Vec::new();
    let Some(marker) = active_marker(state) else {
        return out;
    };
    let terrain = battle_terrain(state);
    let frame = state.match_state.sim_runtime.frame();
    let Some((cx, cz, _ground_y)) = marker_world_center(&marker, frame, terrain) else {
        return out;
    };
    let rgb = marker.rgb();
    let push = |out: &mut Vec<SpriteInstance>, point: (f32, f32), size: f32, rgb: [u8; 3], alpha: f32| {
        out.push(SpriteInstance {
            position: [camera[0] + point.0 - size * 0.5, camera[1] + point.1 - size * 0.5],
            size: [size, size],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            depth: 0.0,
            tint: [
                f32::from(rgb[0]) / 255.0,
                f32::from(rgb[1]) / 255.0,
                f32::from(rgb[2]) / 255.0,
            ],
            alpha,
            ..Default::default()
        });
    };
    let project = |x: f32, z: f32| {
        minimap.world_leptons_screen_point_in_rect(
            (
                (x * LEPTONS_PER_CELL_I32 as f32).round() as i32,
                (z * LEPTONS_PER_CELL_I32 as f32).round() as i32,
            ),
            rect,
        )
    };

    let area = !marker.unit_target && marker.kind != MarkerKind::Rally;
    if area {
        let (rings, count): ([(f32, bool); 2], usize) = match marker.kind {
            MarkerKind::Strike => (
                [
                    (marker.inner.max(0.8), false),
                    (marker.outer.max(2.0), true),
                ],
                2,
            ),
            MarkerKind::Occupy => (
                [
                    (marker.inner.max(2.0), false),
                    (marker.outer.max(marker.inner + 1.0), true),
                ],
                2,
            ),
            MarkerKind::Rally => ([(0.0, false); 2], 0),
        };
        for &(radius, dashed) in &rings[..count] {
            let steps = 28usize;
            for index in 0..steps {
                if dashed && index % 2 != 0 {
                    continue;
                }
                let angle = index as f32 / steps as f32 * std::f32::consts::TAU;
                let x = cx + angle.cos() * radius;
                let z = cz + angle.sin() * radius;
                if let Some(point) = project(x, z) {
                    push(&mut out, point, 2.0, rgb, 0.92);
                }
            }
        }
        if let Some(point) = project(cx, cz) {
            push(&mut out, point, 3.6, rgb, 1.0);
        }
    } else {
        let Some(point) = project(cx, cz) else {
            return out;
        };
        for (dx, dy) in [(0.0, -5.0), (0.0, 5.0), (-5.0, 0.0), (5.0, 0.0)] {
            push(&mut out, (point.0 + dx, point.1 + dy), 2.2, rgb, 0.92);
        }
        push(&mut out, point, 4.6, rgb, 1.0);
        push(&mut out, point, 2.0, [255, 255, 255], 0.9);
    }
    out
}

// ---------------------------------------------------------------------------
// 3D / FPS world markers
// ---------------------------------------------------------------------------

/// Push the active or preview marker into the 3D effect vertex streams.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_marker_3d(
    marker: &OrderMarker,
    center: (f32, f32, f32),
    terrain: Option<&ResolvedTerrainGrid>,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    fps_self_1p: bool,
    time: f32,
    fx_solid: &mut Vec<FxVertex3D>,
    fx_add: &mut Vec<FxVertex3D>,
) {
    let (cx, cz, ground_y) = center;
    let base_col = marker.rgba();
    // Smooth 1.0 Hz cosine pulse (no discrete step-snapping) so dashed rings stay regular.
    let pulse = if marker.preview {
        0.66 + 0.34 * (time * std::f32::consts::TAU).cos()
    } else {
        0.82 + 0.18 * (time * std::f32::consts::TAU).cos()
    };
    let col = [
        base_col[0],
        base_col[1],
        base_col[2],
        (base_col[3] * pulse).clamp(0.15, 1.0),
    ];
    let dark = [col[0] * 0.25, col[1] * 0.25, col[2] * 0.25, col[3] * 0.55];
    let phase = 0;

    match marker.kind {
        MarkerKind::Strike if marker.unit_target => {
            if marker.preview {
                dashed_ground_ring(fx_solid, terrain, [cx, cz], 1.55, 40, 0.075, dark, 0.05, phase);
                dashed_ground_ring(fx_add, terrain, [cx, cz], 1.55, 40, 0.045, col, 0.06, phase);
            } else {
                ground_ring(fx_solid, terrain, [cx, cz], 1.55, 40, 0.075, dark, 0.05);
                ground_ring(fx_add, terrain, [cx, cz], 1.55, 40, 0.045, col, 0.06);
            }
            let angle = time * 1.9;
            let brackets = bracket_segments(cx, cz, 1.15, 0.45, angle);
            for (a, b) in brackets {
                ground_ribbon(fx_solid, terrain, a, b, 0.07, dark, 0.055);
                ground_ribbon(fx_add, terrain, a, b, 0.042, col, 0.065);
            }
            billboard_diamond(
                fx_add,
                Vec3::new(cx, ground_y + 1.45, cz),
                0.34,
                cam_right,
                cam_up,
                col,
            );
            vertical_beam(
                fx_add,
                cam_forward,
                cx,
                cz,
                ground_y,
                5.0,
                0.022,
                [col[0], col[1], col[2], col[3] * 0.75],
            );
        }
        MarkerKind::Strike => {
            let outer = marker.outer.max(2.0);
            let inner = marker.inner.max(0.8);
            dashed_ground_ring(fx_solid, terrain, [cx, cz], outer, 120, 0.07, dark, 0.05, phase);
            dashed_ground_ring(fx_add, terrain, [cx, cz], outer, 120, 0.04, col, 0.06, phase);
            ground_cross(fx_add, terrain, cx, cz, inner, 0.045, col, 0.07);
            vertical_beam(
                fx_add,
                cam_forward,
                cx,
                cz,
                ground_y,
                3.2,
                0.02,
                [col[0], col[1], col[2], col[3] * 0.8],
            );
        }
        MarkerKind::Occupy if marker.unit_target => {
            let radius = marker.inner.max(2.0);
            if marker.preview {
                dashed_ground_ring(fx_solid, terrain, [cx, cz], radius, 64, 0.08, dark, 0.05, phase);
                dashed_ground_ring(fx_add, terrain, [cx, cz], radius, 64, 0.045, col, 0.06, phase);
            } else {
                ground_ring(fx_solid, terrain, [cx, cz], radius, 64, 0.08, dark, 0.05);
                ground_ring(fx_add, terrain, [cx, cz], radius, 64, 0.045, col, 0.06);
            }
            for radius in [1.0, 1.45] {
                let points = diamond(cx, cz, radius);
                for index in 0..points.len() {
                    ground_ribbon(
                        fx_add,
                        terrain,
                        points[index],
                        points[(index + 1) % points.len()],
                        0.04,
                        col,
                        0.07,
                    );
                }
            }
            vertical_beam(fx_add, cam_forward, cx, cz, ground_y, 3.6, 0.022, col);
        }
        MarkerKind::Occupy => {
            let inner = marker.inner.max(2.0);
            let outer = marker.outer.max(inner + 1.0);
            ground_ring(fx_solid, terrain, [cx, cz], inner, 56, 0.08, dark, 0.05);
            ground_ring(fx_add, terrain, [cx, cz], inner, 56, 0.045, col, 0.06);
            dashed_ground_ring(fx_solid, terrain, [cx, cz], outer, 120, 0.07, dark, 0.05, phase);
            dashed_ground_ring(fx_add, terrain, [cx, cz], outer, 120, 0.04, col, 0.06, phase);
            ground_cross(fx_add, terrain, cx, cz, 1.15, 0.04, col, 0.07);
            vertical_beam(fx_add, cam_forward, cx, cz, ground_y, 3.8, 0.02, col);
            billboard_diamond(
                fx_add,
                Vec3::new(cx, ground_y + 3.9, cz),
                0.28,
                cam_right,
                cam_up,
                col,
            );
        }
        MarkerKind::Rally => {
            let radius = marker.inner.max(2.0);
            if fps_self_1p {
                // Never put a pole or a bright frame in the possessor's face:
                // just the soft gathering ring under the player's feet.
                ground_ring(
                    fx_add,
                    terrain,
                    [cx, cz],
                    radius,
                    48,
                    0.05,
                    [col[0], col[1], col[2], col[3] * 0.5],
                    0.06,
                );
            } else {
                if marker.preview {
                    dashed_ground_ring(fx_solid, terrain, [cx, cz], radius, 48, 0.08, dark, 0.05, phase);
                    dashed_ground_ring(fx_add, terrain, [cx, cz], radius, 48, 0.05, col, 0.06, phase);
                } else {
                    ground_ring(fx_solid, terrain, [cx, cz], radius, 48, 0.08, dark, 0.05);
                    ground_ring(fx_add, terrain, [cx, cz], radius, 48, 0.05, col, 0.06);
                }
                let points = diamond(cx, cz, 0.95);
                for index in 0..points.len() {
                    ground_ribbon(
                        fx_add,
                        terrain,
                        points[index],
                        points[(index + 1) % points.len()],
                        0.045,
                        col,
                        0.07,
                    );
                }
                vertical_beam(fx_add, cam_forward, cx, cz, ground_y, 2.4, 0.02, col);
                billboard_diamond(
                    fx_add,
                    Vec3::new(cx, ground_y + 2.5, cz),
                    0.3,
                    cam_right,
                    cam_up,
                    col,
                );
            }
        }
    }
}

/// A terrain-hugging ribbon between two world-XZ points.
fn ground_ribbon(
    out: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    a: [f32; 2],
    b: [f32; 2],
    half_width: f32,
    col: [f32; 4],
    lift: f32,
) {
    let dx = b[0] - a[0];
    let dz = b[1] - a[1];
    let length = (dx * dx + dz * dz).sqrt();
    if length < 1e-5 {
        return;
    }
    let nx = -dz / length * half_width;
    let nz = dx / length * half_width;
    let ya = sample_terrain_world_y(terrain, a[0], a[1]) + lift;
    let yb = sample_terrain_world_y(terrain, b[0], b[1]) + lift;
    let normal = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let v0 = FxVertex3D {
        pos: [a[0] - nx, ya, a[1] - nz],
        normal,
        color: col,
        uv,
    };
    let v1 = FxVertex3D {
        pos: [a[0] + nx, ya, a[1] + nz],
        normal,
        color: col,
        uv,
    };
    let v2 = FxVertex3D {
        pos: [b[0] + nx, yb, b[1] + nz],
        normal,
        color: col,
        uv,
    };
    let v3 = FxVertex3D {
        pos: [b[0] - nx, yb, b[1] - nz],
        normal,
        color: col,
        uv,
    };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

fn ground_ring(
    out: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    center: [f32; 2],
    radius: f32,
    segments: usize,
    half_width: f32,
    col: [f32; 4],
    lift: f32,
) {
    if radius <= 0.05 || segments < 4 {
        return;
    }
    for index in 0..segments {
        let next = (index + 1) % segments;
        let a0 = index as f32 / segments as f32 * std::f32::consts::TAU;
        let a1 = next as f32 / segments as f32 * std::f32::consts::TAU;
        ground_ribbon(
            out,
            terrain,
            [
                center[0] + a0.cos() * radius,
                center[1] + a0.sin() * radius,
            ],
            [
                center[0] + a1.cos() * radius,
                center[1] + a1.sin() * radius,
            ],
            half_width,
            col,
            lift,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn dashed_ground_ring(
    out: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    center: [f32; 2],
    radius: f32,
    segments: usize,
    half_width: f32,
    col: [f32; 4],
    lift: f32,
    phase: i32,
) {
    if radius <= 0.05 || segments < 4 {
        return;
    }
    for index in 0..segments {
        if (index as i32 + phase).rem_euclid(4) >= 2 {
            continue;
        }
        let a0 = index as f32 / segments as f32 * std::f32::consts::TAU;
        let a1 = (index + 1) as f32 / segments as f32 * std::f32::consts::TAU;
        ground_ribbon(
            out,
            terrain,
            [
                center[0] + a0.cos() * radius,
                center[1] + a0.sin() * radius,
            ],
            [
                center[0] + a1.cos() * radius,
                center[1] + a1.sin() * radius,
            ],
            half_width,
            col,
            lift,
        );
    }
}

/// Eight radiating arms on the ground (the strike aim star).
fn ground_cross(
    out: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    cx: f32,
    cz: f32,
    radius: f32,
    half_width: f32,
    col: [f32; 4],
    lift: f32,
) {
    for angle in (0..8).map(|index| index as f32 * std::f32::consts::FRAC_PI_4) {
        let (sin, cos) = angle.sin_cos();
        ground_ribbon(
            out,
            terrain,
            [cx + cos * radius * 0.3, cz + sin * radius * 0.3],
            [cx + cos * radius, cz + sin * radius],
            half_width,
            col,
            lift,
        );
    }
}

fn vertical_beam(
    out: &mut Vec<FxVertex3D>,
    cam_forward: Vec3,
    x: f32,
    z: f32,
    base_y: f32,
    height: f32,
    half_width: f32,
    col: [f32; 4],
) {
    push_beam_segment(
        out,
        Vec3::new(x, base_y, z),
        Vec3::new(x, base_y + height, z),
        cam_forward,
        half_width,
        col,
    );
}

fn billboard_diamond(
    out: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    col: [f32; 4],
) {
    let normal = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let top = FxVertex3D {
        pos: (center + cam_up * radius).to_array(),
        normal,
        color: col,
        uv,
    };
    let right = FxVertex3D {
        pos: (center + cam_right * radius).to_array(),
        normal,
        color: col,
        uv,
    };
    let bottom = FxVertex3D {
        pos: (center - cam_up * radius).to_array(),
        normal,
        color: col,
        uv,
    };
    let left = FxVertex3D {
        pos: (center - cam_right * radius).to_array(),
        normal,
        color: col,
        uv,
    };
    out.extend_from_slice(&[top, right, bottom, top, bottom, left]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_markers_only_cover_placed_directives() {
        let cell = Some((10, 10));
        assert!(marker_for(RtsDirective::Normal, cell, None, false).is_none());
        assert!(marker_for(RtsDirective::ActiveDefense, cell, None, false).is_none());
        assert!(marker_for(RtsDirective::PlannedAttack, cell, None, false).is_none());
        assert_eq!(
            marker_for(RtsDirective::PrecisionStrike(RtsTarget::Cell { rx: 10, ry: 10 }), cell, None, false)
                .unwrap()
                .outer,
            12.0
        );
        assert_eq!(
            marker_for(RtsDirective::Occupy(RtsTarget::Cell { rx: 10, ry: 10 }), cell, None, false)
                .unwrap()
                .inner,
            6.0
        );
    }

    #[test]
    fn brackets_draw_eight_corner_arms() {
        let segments = bracket_segments(0.0, 0.0, 1.0, 0.4, 0.0);
        assert_eq!(segments.len(), 8);
        assert_eq!(segments[0].0, [1.0, 1.0]);
        assert_eq!(segments[1].0, [1.0, 1.0]);
    }

    #[test]
    fn dashed_marker_phase_is_steady_without_irregular_stepping() {
        assert_eq!(projection_phase(0), 0);
        assert_eq!(projection_phase(16), 0);
        assert_eq!(projection_phase(1037), 0);
        assert_eq!(DASH.iter().filter(|&&b| b == 1).count(), 8);
    }
}