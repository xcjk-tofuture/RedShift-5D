//! 3D Tactical HUD & Gameplay Aids.
//!
//! Renders all 2D tactical overlays & visual indicators inside the 3D viewport:
//! - Primary factory gold outline & `"PRIMARY"` floating banner
//! - Factory rally lines, animated glowing paths & 3D waving pennant flags
//! - Multi-waypoint queued movement paths, attack lines, airstrike lasers & capture arcs
//! - Formation-line ground preview dots
//! - Sensor/turret/Gap/armed-building/superweapon terrain-hugging radial rings
//! - Guided tactical cursor tile brackets, hovered-object 3D corner highlight & beacons
//! - Per-entity status badges (veterancy rank, transport/ammo pips, repair wrench,
//!   offline lightning bolt, Crazy Ivan bomb warning)
//! - First-person unit roleplay aiming crosshair & rangefinder laser dot

use crate::app::AppState;
use crate::app::input::camera_3d;
use crate::app::presentation::frame::PresentationFrame;
use crate::app::presentation::instances::cell_shows_objects;
use crate::map::entities::EntityCategory;
use crate::map::resolved_terrain::{NativeCellQuery, ResolvedTerrainGrid};
use crate::map::terrain::ELEVATION_TO_WORLD;
use crate::render::palette_light::house_color_rgb;
use crate::render::world_3d::sample_terrain_world_y;
use crate::render::world_3d_fx::{FxVertex3D, push_beam_segment, push_glow_disc};
use crate::sim::components::{DriveCoord, NavTargetRef};
use crate::sim::movement::ground_pose::query_ground_height;
use crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS;
use glam::{Mat4, Vec3};
use std::collections::HashMap;

const LEPTONS_PER_CELL_F32: f32 = 256.0;

/// Exact 3D world anchor collected while gathering entity meshes in `view_3d.rs`.
pub(super) struct HudEntityAnchor {
    pub stable_id: u64,
    pub cx: f32,
    pub cz: f32,
    pub ground_y: f32,
    pub max_y: f32,
    pub fw: u16,
    pub fh: u16,
    pub house_rgb: [f32; 3],
    pub fog_visible: bool,
    pub selected: bool,
    pub hp_bar: Option<(f32, [f32; 3])>,
    pub garrison: Option<(u16, u16)>,
    pub is_friendly: bool,
    pub attacked_recently: bool,
    pub dist_to_focus: f32,
}

impl HudEntityAnchor {
    fn show_world_hp(&self, nearby: bool, player_target: bool, aimed: bool, fps: bool) -> bool {
        if !nearby {
            return self.selected || player_target;
        }
        self.selected
            || self.attacked_recently
            || aimed
            || (self.is_friendly && self.dist_to_focus <= 38.0)
            || self.dist_to_focus <= (if fps { 20.0 } else { 16.0 })
            || (self.hp_bar.is_some_and(|(ratio, _)| ratio < 0.999) && self.dist_to_focus <= 28.0)
    }

    fn show_world_hp_for_mode(
        &self,
        mode: crate::ui::main_menu_dialogs::options::HealthBarMode,
        nearby: bool,
        player_target: bool,
        aimed: bool,
        fps: bool,
        cam_distance: f32,
    ) -> bool {
        if self.selected || player_target {
            return true;
        }
        if fps {
            return self.show_world_hp(nearby, false, aimed, true);
        }
        use crate::ui::main_menu_dialogs::options::HealthBarMode;
        match mode {
            HealthBarMode::Always => {
                aimed || (cam_distance <= 72.0 && self.dist_to_focus <= 48.0)
            }
            HealthBarMode::AlwaysExceptFull => {
                let damaged = self.hp_bar.is_some_and(|(ratio, _)| ratio < 0.999)
                    || self.attacked_recently;
                aimed || (damaged && cam_distance <= 65.0 && self.dist_to_focus <= 44.0)
            }
            HealthBarMode::Vanilla => {
                if !nearby || cam_distance > 52.0 {
                    false
                } else {
                    self.show_world_hp(true, false, aimed, false)
                }
            }
        }
    }
}

#[cfg(all(test, tests_app_presentation_render))]
mod health_bar_tests {
    use super::HudEntityAnchor;
    use crate::render::world_3d_fx::Vfx3dState;
    use crate::ui::main_menu_dialogs::options::HealthBarMode;

    #[test]
    fn nearby_hp_off_ignores_hover_and_bystander_damage_but_keeps_personal_targets() {
        let mut fx = Vfx3dState::default();
        fx.mark_entity_attacked(9, 12.0);
        let mut anchor = HudEntityAnchor {
            stable_id: 9, cx: 0., cz: 0., ground_y: 0., max_y: 1., fw: 1, fh: 1,
            house_rgb: [1.; 3], fog_visible: true, selected: false,
            hp_bar: Some((0.5, [1.; 3])), garrison: Some((2, 5)), is_friendly: true,
            attacked_recently: fx.was_entity_attacked_recently(9, 1.), dist_to_focus: 3.,
        };
        assert!(anchor.show_world_hp(true, false, false, true));
        assert!(!anchor.show_world_hp(false, fx.was_player_target(9, 1.), true, true));
        fx.mark_player_target(9, 1.);
        assert!(anchor.show_world_hp(false, fx.was_player_target(9, 1.1), false, true));
        assert!(!anchor.show_world_hp(false, fx.was_player_target(9, 6.), false, false));
        anchor.selected = true;
        assert!(anchor.show_world_hp(false, false, false, false));
    }

    #[test]
    fn garrisoned_status_follows_health_bar_mode_and_zoom_out() {
        let mut anchor = HudEntityAnchor {
            stable_id: 42, cx: 0., cz: 0., ground_y: 0., max_y: 1., fw: 2, fh: 2,
            house_rgb: [1.; 3], fog_visible: true, selected: false,
            hp_bar: Some((1.0, [0., 1., 0.])), garrison: Some((1, 5)), is_friendly: true,
            attacked_recently: false, dist_to_focus: 10.,
        };
        // Vanilla + nearby off hides unselected garrisoned units/buildings.
        assert!(!anchor.show_world_hp_for_mode(HealthBarMode::Vanilla, false, false, false, false, 30.0));
        // Zoomed far out in Vanilla hides unselected garrisoned units/buildings even when nearby is on.
        assert!(!anchor.show_world_hp_for_mode(HealthBarMode::Vanilla, true, false, false, false, 60.0));
        // AlwaysExceptFull hides full-HP garrisoned units.
        assert!(!anchor.show_world_hp_for_mode(HealthBarMode::AlwaysExceptFull, true, false, false, false, 30.0));
        // Always shows within zoom threshold, and hides when zoomed far out.
        assert!(anchor.show_world_hp_for_mode(HealthBarMode::Always, false, false, false, false, 30.0));
        assert!(!anchor.show_world_hp_for_mode(HealthBarMode::Always, false, false, false, false, 80.0));
        // Selecting always shows regardless of mode or zoom.
        anchor.selected = true;
        assert!(anchor.show_world_hp_for_mode(HealthBarMode::Vanilla, false, false, false, false, 90.0));
    }
}

/// Palette IDs for the charged surfaces in fs_voxel. A lab's Force
/// Shield or a radar's paratroopers do not turn it into a superweapon.
pub(super) fn ready_super_palette(
    entity: &crate::app::presentation::frame::ObjectRecord,
    visible: bool,
) -> Option<u8> {
    if !visible || entity.category() != EntityCategory::Structure { return None; }
    entity.hud.super_charges().iter().find_map(|line|
        crate::app::presentation::ui_overlays::super_ready_material(line.ready_kind))
}

fn screen_to_ndc(viewport_rect: [u32; 4], px: f32, py: f32, ndc_z: f32) -> Vec3 {
    let vw = viewport_rect[2].max(1) as f32;
    let vh = viewport_rect[3].max(1) as f32;
    let sx = px.round();
    let sy = py.round();
    let nx = ((sx - viewport_rect[0] as f32) / vw) * 2.0 - 1.0;
    let ny = 1.0 - ((sy - viewport_rect[1] as f32) / vh) * 2.0;
    Vec3::new(nx, ny, ndc_z)
}

#[allow(clippy::too_many_arguments)]
fn push_ndc_rect(
    verts: &mut Vec<FxVertex3D>,
    viewport_rect: [u32; 4],
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    ndc_z: f32,
    col: [f32; 4],
) {
    let p00 = screen_to_ndc(viewport_rect, x0, y0, ndc_z);
    let p10 = screen_to_ndc(viewport_rect, x1, y0, ndc_z);
    let p11 = screen_to_ndc(viewport_rect, x1, y1, ndc_z);
    let p01 = screen_to_ndc(viewport_rect, x0, y1, ndc_z);
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, -10.0];
    let v00 = FxVertex3D { pos: p00.to_array(), normal: norm, uv, color: col };
    let v10 = FxVertex3D { pos: p10.to_array(), normal: norm, uv, color: col };
    let v11 = FxVertex3D { pos: p11.to_array(), normal: norm, uv, color: col };
    let v01 = FxVertex3D { pos: p01.to_array(), normal: norm, uv, color: col };
    verts.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
}

#[allow(clippy::too_many_arguments)]
fn push_ndc_text(
    solid_verts: &mut Vec<FxVertex3D>,
    viewport_rect: [u32; 4],
    txt: &str,
    cx: f32,
    cy: f32,
    px: f32,
    z_shadow: f32,
    z_fg: f32,
    shadow_col: [f32; 4],
    col: [f32; 4],
) {
    let px = px.round().max(1.0);
    let chars: Vec<char> = txt.chars().collect();
    if chars.is_empty() {
        return;
    }
    let total_w = chars.len() as f32 * (4.0 * px) - px;
    let start_x = (cx - total_w * 0.5).round();
    let top_y = (cy - 2.5 * px).round();
    for pass_fg in [false, true] {
        for (ci, &ch) in chars.iter().enumerate() {
            let rows = glyph_3x5(ch);
            let bx = start_x + ci as f32 * 4.0 * px;
            for (ry, &bits) in rows.iter().enumerate() {
                for rx in 0..3 {
                    if (bits & (1 << (2 - rx))) != 0 {
                        let x0 = bx + rx as f32 * px;
                        let y0 = top_y + ry as f32 * px;
                        if !pass_fg {
                            push_ndc_rect(
                                solid_verts,
                                viewport_rect,
                                x0 + 1.0,
                                y0 + 1.0,
                                x0 + px + 1.0,
                                y0 + px + 1.0,
                                z_shadow,
                                shadow_col,
                            );
                        } else {
                            push_ndc_rect(
                                solid_verts,
                                viewport_rect,
                                x0,
                                y0,
                                x0 + px,
                                y0 + px,
                                z_fg,
                                col,
                            );
                        }
                    }
                }
            }
        }
    }
}

struct ScreenHud {
    viewport_rect: [u32; 4],
    view_proj: Mat4,
}

impl ScreenHud {
    fn new(viewport_rect: [u32; 4], view_proj: Mat4) -> Self {
        Self {
            viewport_rect,
            view_proj,
        }
    }

    fn project_world(&self, world: Vec3) -> Option<[f32; 2]> {
        let clip = self.view_proj * glam::Vec4::new(world.x, world.y, world.z, 1.0);
        if clip.w <= 0.08 {
            return None;
        }
        let ndc_x = clip.x / clip.w;
        let ndc_y = clip.y / clip.w;
        if ndc_x.abs() > 1.08 || ndc_y.abs() > 1.08 {
            return None;
        }
        let vx0 = self.viewport_rect[0] as f32;
        let vy0 = self.viewport_rect[1] as f32;
        let vw = self.viewport_rect[2].max(1) as f32;
        let vh = self.viewport_rect[3].max(1) as f32;
        let sx = vx0 + (ndc_x * 0.5 + 0.5) * vw;
        let sy = vy0 + (0.5 - ndc_y * 0.5) * vh;
        Some([sx, sy])
    }

    #[allow(clippy::too_many_arguments)]
    fn rect(
        &self,
        verts: &mut Vec<FxVertex3D>,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        ndc_z: f32,
        col: [f32; 4],
    ) {
        push_ndc_rect(verts, self.viewport_rect, x0, y0, x1, y1, ndc_z, col);
    }

    fn project_world_unclipped(&self, world: Vec3) -> Option<[f32; 2]> {
        let clip = self.view_proj * glam::Vec4::new(world.x, world.y, world.z, 1.0);
        if clip.w <= 0.08 {
            return None;
        }
        let ndc_x = clip.x / clip.w;
        let ndc_y = clip.y / clip.w;
        let vx0 = self.viewport_rect[0] as f32;
        let vy0 = self.viewport_rect[1] as f32;
        let vw = self.viewport_rect[2].max(1) as f32;
        let vh = self.viewport_rect[3].max(1) as f32;
        Some([
            vx0 + (ndc_x * 0.5 + 0.5) * vw,
            vy0 + (0.5 - ndc_y * 0.5) * vh,
        ])
    }

    fn clip_segment_to_viewport(&self, a: [f32; 2], b: [f32; 2]) -> Option<([f32; 2], [f32; 2])> {
        let min_x = self.viewport_rect[0] as f32 - 8.0;
        let min_y = self.viewport_rect[1] as f32 - 8.0;
        let max_x = self.viewport_rect[0] as f32 + self.viewport_rect[2].max(1) as f32 + 8.0;
        let max_y = self.viewport_rect[1] as f32 + self.viewport_rect[3].max(1) as f32 + 8.0;
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let mut t0 = 0.0_f32;
        let mut t1 = 1.0_f32;
        for (p, q) in [
            (-dx, a[0] - min_x),
            (dx, max_x - a[0]),
            (-dy, a[1] - min_y),
            (dy, max_y - a[1]),
        ] {
            if p.abs() < 1e-6 {
                if q < 0.0 {
                    return None;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    if r > t1 { return None; }
                    t0 = t0.max(r);
                } else {
                    if r < t0 { return None; }
                    t1 = t1.min(r);
                }
            }
        }
        Some((
            [a[0] + dx * t0, a[1] + dy * t0],
            [a[0] + dx * t1, a[1] + dy * t1],
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn line_px(
        &self,
        verts: &mut Vec<FxVertex3D>,
        a: [f32; 2],
        b: [f32; 2],
        half_width: f32,
        ndc_z: f32,
        col: [f32; 4],
    ) {
        let Some((a, b)) = self.clip_segment_to_viewport(a, b) else {
            return;
        };
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            return;
        }
        let nx = (-dy / len) * half_width;
        let ny = (dx / len) * half_width;
        let p0 = screen_to_ndc(self.viewport_rect, a[0] - nx, a[1] - ny, ndc_z);
        let p1 = screen_to_ndc(self.viewport_rect, a[0] + nx, a[1] + ny, ndc_z);
        let p2 = screen_to_ndc(self.viewport_rect, b[0] + nx, b[1] + ny, ndc_z);
        let p3 = screen_to_ndc(self.viewport_rect, b[0] - nx, b[1] - ny, ndc_z);
        let norm = [0.0, 1.0, 0.0];
        let uv = [0.0, -10.0];
        let v0 = FxVertex3D { pos: p0.to_array(), normal: norm, uv, color: col };
        let v1 = FxVertex3D { pos: p1.to_array(), normal: norm, uv, color: col };
        let v2 = FxVertex3D { pos: p2.to_array(), normal: norm, uv, color: col };
        let v3 = FxVertex3D { pos: p3.to_array(), normal: norm, uv, color: col };
        verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }

    #[allow(clippy::too_many_arguments)]
    fn dashed_line_px(
        &self,
        verts: &mut Vec<FxVertex3D>,
        a: [f32; 2],
        b: [f32; 2],
        half_width: f32,
        dash_px: f32,
        gap_px: f32,
        phase_px: f32,
        ndc_z: f32,
        col: [f32; 4],
    ) {
        let Some((a, b)) = self.clip_segment_to_viewport(a, b) else {
            return;
        };
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            return;
        }
        let period = (dash_px + gap_px).max(2.0);
        let ux = dx / len;
        let uy = dy / len;
        let mut t = -phase_px.rem_euclid(period);
        while t < len {
            let s0 = t.max(0.0);
            let s1 = (t + dash_px).min(len);
            if s1 > s0 + 0.5 {
                self.line_px(
                    verts,
                    [a[0] + ux * s0, a[1] + uy * s0],
                    [a[0] + ux * s1, a[1] + uy * s1],
                    half_width,
                    ndc_z,
                    col,
                );
            }
            t += period;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn outline_px(
        &self,
        verts: &mut Vec<FxVertex3D>,
        cx: f32,
        cy: f32,
        size: f32,
        thickness: f32,
        ndc_z: f32,
        col: [f32; 4],
    ) {
        let h = size * 0.5;
        let x0 = (cx - h).round();
        let y0 = (cy - h).round();
        let x1 = x0 + size;
        let y1 = y0 + size;
        self.rect(verts, x0, y0, x1, y0 + thickness, ndc_z, col);
        self.rect(verts, x0, y1 - thickness, x1, y1, ndc_z, col);
        self.rect(verts, x0, y0, x0 + thickness, y1, ndc_z, col);
        self.rect(verts, x1 - thickness, y0, x1, y1, ndc_z, col);
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        shadow_verts: &mut Vec<FxVertex3D>,
        _verts: &mut Vec<FxVertex3D>,
        txt: &str,
        cx: f32,
        cy: f32,
        px: f32,
        z_shadow: f32,
        z_fg: f32,
        col: [f32; 4],
    ) {
        push_ndc_text(
            shadow_verts,
            self.viewport_rect,
            txt,
            cx,
            cy,
            px,
            z_shadow,
            z_fg,
            [0.02, 0.03, 0.04, 0.94],
            col,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn pill_badge(
        &self,
        solid: &mut Vec<FxVertex3D>,
        add: &mut Vec<FxVertex3D>,
        cx: f32,
        cy: f32,
        label: &str,
        px: f32,
        bg: [f32; 4],
        border: [f32; 4],
        fg: [f32; 4],
    ) {
        let label_w = (label.chars().count() as f32 * 4.0 - 1.0).max(1.0) * px;
        let hw = label_w * 0.5 + 5.0;
        let hh = 2.5 * px + 4.0;
        let x0 = (cx - hw).round();
        let x1 = (cx + hw).round();
        let y0 = (cy - hh).round();
        let y1 = (cy + hh).round();
        self.rect(solid, x0, y0, x1, y1, 0.245, bg);
        self.rect(add, x0, y0, x1, y0 + 1.5, 0.232, border);
        self.rect(add, x0, y1 - 1.5, x1, y1, 0.232, border);
        self.rect(add, x0, y0, x0 + 1.5, y1, 0.232, border);
        self.rect(add, x1 - 1.5, y0, x1, y1, 0.232, border);
        self.text(solid, add, label, cx, cy, px, 0.238, 0.228, fg);
    }
}

#[derive(Default)]
pub(super) struct Badges3d2d {
    pub white_rects: Vec<crate::render::batch::SpriteInstance>,
    pub font_glyphs: Vec<crate::render::batch::SpriteInstance>,
    pub pips: Vec<crate::render::batch::SpriteInstance>,
    pub pips2: Vec<crate::render::batch::SpriteInstance>,
    pub wrench: Vec<crate::render::batch::SpriteInstance>,
    pub power_off: Vec<crate::render::batch::SpriteInstance>,
    pub bomb_clock: Vec<crate::render::batch::SpriteInstance>,
    pub custom_insignias:
        std::collections::BTreeMap<String, Vec<crate::render::batch::SpriteInstance>>,
    pub custom_bombs:
        std::collections::BTreeMap<Vec<String>, Vec<crate::render::batch::SpriteInstance>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_3d_2d_badges_pass(
    state: &AppState,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    world_depth: &wgpu::TextureView,
    viewport_rect: [u32; 4],
    badges: &Badges3d2d,
) {
    let Some(overlay) = state.match_state.match_presentation.selection_overlay.as_ref() else {
        return;
    };
    let batch = &state.renderer.batch_renderer;
    let gpu = &state.renderer.gpu;
    let mut draw_items: Vec<(&crate::render::batch::BatchTexture, wgpu::Buffer, u32)> = Vec::new();
    let mut static_sources: Vec<(
        Option<&crate::render::batch::BatchTexture>,
        &[crate::render::batch::SpriteInstance],
    )> = vec![
        // Match 2D draw order: backing boxes -> text glyphs -> wrench -> power off -> bomb clock -> pips -> custom shapes
        (Some(overlay.white_texture()), &badges.white_rects),
        (Some(state.renderer.bit_font.atlas()), &badges.font_glyphs),
        (overlay.repair_wrench().map(|s| s.texture()), &badges.wrench),
        (overlay.power_off().map(|s| s.texture()), &badges.power_off),
        (overlay.bomb_clock().map(|s| s.texture()), &badges.bomb_clock),
    ];
    for (names, list) in &badges.custom_bombs {
        static_sources.push((overlay.bomb_image(names).map(|s| s.texture()), list));
    }
    static_sources.push((overlay.pips().map(|s| s.texture()), &badges.pips));
    static_sources.push((overlay.scale_pips().map(|s| s.texture()), &badges.pips2));
    for (name, list) in &badges.custom_insignias {
        static_sources.push((overlay.insignia_shape(name).map(|s| s.texture()), list));
    }
    for (tex, list) in static_sources {
        if let Some(t) = tex
            && let Some((buf, count)) = batch.create_instance_buffer(gpu, list)
        {
            draw_items.push((t, buf, count));
        }
    }
    if draw_items.is_empty() {
        return;
    }
    let mut pass = crate::app::presentation::sidebar_render::begin_main_load_pass(
        encoder,
        view,
        world_depth,
    );
    pass.set_scissor_rect(
        viewport_rect[0],
        viewport_rect[1],
        viewport_rect[2].max(1),
        viewport_rect[3].max(1),
    );
    let ui_cam_bg = batch.ui_camera_bind_group();
    for (tex, buf, count) in &draw_items {
        batch.draw_passthrough_range_bound(&mut pass, tex, buf, ui_cam_bg, 0, *count);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_3d_tactical_aids(
    state: &AppState,
    viewport_rect: [u32; 4],
    view_proj: Mat4,
    cam_right: Vec3,
    cam_up: Vec3,
    cam_forward: Vec3,
    now_secs: f64,
    fps_unit_id: Option<u64>,
    drag_rect_opt: Option<(f32, f32, f32, f32)>,
    entity_anchors: &[HudEntityAnchor],
    fx_solid_verts: &mut Vec<FxVertex3D>,
    fx_add_verts: &mut Vec<FxVertex3D>,
    hud_solid_verts: &mut Vec<FxVertex3D>,
    hud_add_verts: &mut Vec<FxVertex3D>,
    badges: &mut Badges3d2d,
) {
    // Always draw the 3D box-selection marquee in screen-space HUD (never fog-clipped or post-distorted).
    if let Some((b_min_x, b_min_y, b_max_x, b_max_y)) = drag_rect_opt {
        let vx0 = viewport_rect[0] as f32;
        let vy0 = viewport_rect[1] as f32;
        let vx1 = vx0 + viewport_rect[2].max(1) as f32;
        let vy1 = vy0 + viewport_rect[3].max(1) as f32;
        let x0 = b_min_x.min(b_max_x).clamp(vx0, vx1);
        let x1 = b_min_x.max(b_max_x).clamp(vx0, vx1);
        let y0 = b_min_y.min(b_max_y).clamp(vy0, vy1);
        let y1 = b_min_y.max(b_max_y).clamp(vy0, vy1);
        if x1 > x0 && y1 > y0 {
            let fill_col = [0.22_f32, 0.90, 0.38, 0.14];
            let edge_col = [0.36_f32, 1.0, 0.48, 0.94];
            let b = 2.0_f32;
            push_ndc_rect(hud_solid_verts, viewport_rect, x0, y0, x1, y1, 0.16, fill_col);
            push_ndc_rect(hud_solid_verts, viewport_rect, x0, y0, x1, (y0 + b).min(y1), 0.15, edge_col);
            push_ndc_rect(hud_solid_verts, viewport_rect, x0, (y1 - b).max(y0), x1, y1, 0.15, edge_col);
            push_ndc_rect(hud_solid_verts, viewport_rect, x0, y0, (x0 + b).min(x1), y1, 0.15, edge_col);
            push_ndc_rect(hud_solid_verts, viewport_rect, (x1 - b).max(x0), y0, x1, y1, 0.15, edge_col);
        }
    }
    let presentation = &state.match_state.match_presentation;
    let fps_active = state.match_state.input.camera_3d.fps_active;
    let cam_distance = state.match_state.input.camera_3d.distance;
    let health_bar_mode = state.health_bar_mode();
    let nearby_hp = state.persistence.options_profile.pilot.nearby_hp != 0;
    let Some(sim_pres) = state.match_state.sim_runtime.presentation() else {
        if fps_active {
            append_fps_crosshair(
                state,
                viewport_rect,
                view_proj,
                cam_right,
                cam_up,
                None,
                None,
                None,
                None,
                None,
                crate::sim::combat::veterancy::VeterancyRank::Rookie,
                now_secs,
                fx_add_verts,
                hud_solid_verts,
                hud_add_verts,
            );
        }
        return;
    };
    let Some(frame) = state.match_state.sim_runtime.frame() else {
        return;
    };

    let sim = &sim_pres.simulation;
    let rules = &sim_pres.resources.rules;
    let live_terrain = sim_pres.view().resolved_terrain();
    let cells_query = live_terrain.map(NativeCellQuery::isolated);
    let interner = sim.interner();
    let local_owner_name = crate::app::input::commands::preferred_local_owner_name(state);
    let viewer_id = local_owner_name
        .as_deref()
        .and_then(|name| interner.get(name))
        .filter(|&v| !sim.session().watcher_observes() && !sim.session().is_observer_house(v));
    let house_color_map = presentation.effective_house_color_map();
    let sandbox_full_visibility = state.match_state.sandbox_full_visibility;
    let fog_of_war = sim.session().game_options().fog_of_war;

    let mut anchor_by_id: HashMap<u64, &HudEntityAnchor> =
        HashMap::with_capacity(entity_anchors.len());
    for anchor in entity_anchors {
        anchor_by_id.insert(anchor.stable_id, anchor);
    }

    let show_action_lines = presentation
        .target_lines
        .is_selected_action_active(sim.session().binary_frame());
    let (fps_hijack_target, fps_aim_pick) = if fps_active {
        let (aim_x, aim_y) = camera_3d::fps_aim_screen_point(state);
        let ghost_pilot = fps_unit_id.is_none() && sim.network_local_fps_source().is_some();
        let hijack = if ghost_pilot {
            state.match_state.input.camera_3d.ghost_target.map(|(id, _)| id)
        } else {
            camera_3d::find_hijack_target_under_reticle(state)
        };
        // E may offer a nearby friendly unit. That wider cone must never
        // color the weapon reticle or put a target marker over that unit.
        let pick = if ghost_pilot {
            hijack
        } else if fps_unit_id.is_none() {
            camera_3d::pick_entity_id_under_ray(state, aim_x, aim_y, None).or(hijack)
        } else if matches!(state.match_state.input.camera_3d.fps_unit_type_upper.as_str(),
            "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI" | "SPY")
        {
            camera_3d::pick_entity_id_under_ray(state, aim_x, aim_y, fps_unit_id)
        } else {
            camera_3d::fps_weapon_pick(state)
        };
        (hijack, pick)
    } else {
        (None, None)
    };
    let time_f = now_secs as f32;
    let binary_frame_i32 = sim.session().binary_frame() as i32;
    let game_options = sim.session().game_options();
    let overlay_opt = presentation.selection_overlay.as_ref();
    let bit_font = &state.renderer.bit_font;
    let csf_opt = state.process_assets.csf.as_ref();
    let ui_cam = state.renderer.batch_renderer.ui_camera_uniform().camera_pos;
    let tactical_clip = [
        viewport_rect[0] as i32,
        viewport_rect[1] as i32,
        viewport_rect[2] as i32,
        viewport_rect[3] as i32,
    ];
    let cg_labels: HashMap<u64, char> = crate::app::presentation::ui_overlays::control_group_status_labels(
        sim,
        frame,
        &frame.scene.control_groups,
        fps_aim_pick,
        viewer_id,
        sandbox_full_visibility,
        Some(rules),
    )
    .into_iter()
    .collect();

    // -------------------------------------------------------------------------
    // 1. Per-entity Tactical Overlays (PRIMARY badge, status icons, rally, paths, radials)
    // -------------------------------------------------------------------------
    let screen_hud = ScreenHud::new(viewport_rect, view_proj);
    let local_owner_str = local_owner_name.as_deref();
    let push_2d_rank = |badges: &mut Badges3d2d,
                        entity: &crate::app::presentation::frame::ObjectRecord,
                        _focused_flag: bool,
                        px: f32,
                        py: f32| {
        let Some(overlay) = overlay_opt else {
            return false;
        };
        let disguised = viewer_id.is_some() && entity.seen.disguised_to_observer;
        if disguised || entity.seen.visual_character == 5 {
            return false;
        }
        let ares_form = rules.ares_form();
        #[cfg(feature = "phobos")]
        {
            if let Some((shape, frm, _pt, custom_name)) =
                crate::app::presentation::ui_overlays::phobos_insignia_draw(
                    sim,
                    entity,
                    rules,
                    overlay,
                    viewer_id,
                    disguised,
                    _focused_flag.then_some(entity.stable_id()),
                    px,
                    py,
                )
                && let Some(inst) = shape.instance(frm, (px + ui_cam[0], py + ui_cam[1]), 0.0)
            {
                if let Some(name) = custom_name {
                    badges.custom_insignias.entry(name).or_default().push(inst);
                } else {
                    badges.pips.push(inst);
                }
                return true;
            }
            let _ = ares_form;
            false
        }
        #[cfg(not(feature = "phobos"))]
        {
            if ares_form {
                if let Some(obj) = rules.object(interner.resolve(entity.type_ref()))
                    && let Some((shape, frm, custom_name)) =
                        crate::app::presentation::ui_overlays::ares_insignia_draw(
                            sim, entity, obj, rules, overlay, viewer_id,
                        )
                    && let Some(inst) = shape.instance(frm, (px + ui_cam[0], py + ui_cam[1]), 0.0)
                {
                    if let Some(name) = custom_name {
                        badges.custom_insignias.entry(name).or_default().push(inst);
                    } else {
                        badges.pips.push(inst);
                    }
                    return true;
                }
                false
            } else {
                let frm = crate::app::presentation::ui_overlays::stock_rank_frame(entity.veterancy.raw());
                if let (Some(f), Some(shape)) = (frm, overlay.pips())
                    && let Some(inst) = shape.instance(f, (px + ui_cam[0], py + ui_cam[1]), 0.0)
                {
                    badges.pips.push(inst);
                    return true;
                }
                false
            }
        }
    };
    let push_2d_status_box = |badges: &mut Badges3d2d,
                              entity: &crate::app::presentation::frame::ObjectRecord,
                              text: &str,
                              cx: f32,
                              cy: f32,
                              charged: bool| {
        let tint = if charged {
            crate::app::presentation::ui_overlays::SUPER_READY_GOLD
        } else {
            crate::app::presentation::ui_overlays::status_text_tint(
                sim,
                entity,
                house_color_map,
                &rules.house_color_ramps,
            )
        };
        let anchor = [cx.round() as i32, cy.round() as i32];
        let measure = bit_font.compute_text_rect(text, anchor, 0x149, [4, 2]);
        let clipped = crate::util::rect::clip_rect(measure, tactical_clip);
        if clipped[2] <= 0 || clipped[3] <= 0 {
            return;
        }
        let origin = [
            measure[0].wrapping_add(4) as f32 + ui_cam[0],
            measure[1].wrapping_add(2) as f32 + ui_cam[1],
        ];
        let label = crate::app::presentation::ui_overlays::status_text_instances(
            bit_font,
            text,
            origin,
            clipped,
            ui_cam,
            tint,
        );
        badges.white_rects.extend(label.rectangles);
        badges.font_glyphs.extend(label.text);
    };
    let cam_3d_hud = &state.match_state.input.camera_3d;
    let fps_possessors: std::collections::BTreeMap<u64, String> = if sim.network_crew_active() {
        crate::app::presentation::ui_overlays::pilot_labels(state, sim, frame)
    } else {
        sim
            .fps_possessed_actor_ids()
            .into_iter()
            .filter_map(|(opt_source, eid)| {
                let ent = frame
                    .object(eid)
                    .filter(|e| e.is_object_alive() && !e.in_limbo())?;
                let raw = interner.resolve(ent.type_ref());
                let unit_name = rules
                    .object(raw)
                    .map(|o| crate::assets::csf_file::type_ui_name(o.ui_name.as_deref(), csf_opt))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| raw.to_owned());
                let player_name = opt_source
                    .and_then(|src| {
                        crate::app::match_runtime::network_match::house_source(
                            &state.match_state.session,
                            sim,
                            i32::from(src),
                        )
                        .map(|idx| {
                            crate::app::match_runtime::network_match::participant_name(
                                &state.match_state.session,
                                idx,
                            )
                        })
                    })
                    .filter(|n| !n.is_empty())
                    .or_else(|| {
                        state
                            .match_state
                            .session
                            .local_player_name()
                            .map(str::to_owned)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or_else(|| crate::app::presentation::house_ui::house_ui_name(state, ent.owner()).unwrap_or_else(|| interner.resolve(ent.owner()).to_owned()));
                Some((eid, format!("{player_name} · {unit_name}")))
            })
            .collect()
    };
    for entity in frame.objects() {
        let id = entity.stable_id();
        let hide_local_1p =
            fps_active && !cam_3d_hud.fps_third_person && Some(id) == fps_unit_id;
        if !entity.is_object_alive()
            || entity.in_limbo()
            || hide_local_1p
            || (!cam_3d_hud.fps_third_person && cam_3d_hud.fps_garrison_host_id == Some(id))
        {
            continue;
        }
        let Some(anchor) = anchor_by_id.get(&id) else {
            continue;
        };
        let cat = entity.category();
        let owner_name = interner.resolve(entity.owner());
        let is_local_owner = local_owner_name.as_deref() == Some(owner_name);
        let obj_type = rules.object(interner.resolve(entity.type_ref()));
        let col = anchor.house_rgb;
        // Show PRIMARY factory & operational status reminders only for friendly forces.
        let is_primary = cat == EntityCategory::Structure
            && anchor.fog_visible
            && anchor.is_friendly
            && sim.production().is_primary_factory(id);

        // A. Primary Factory (`主要`): pulsing gold perimeter frame on ground
        if is_primary {
            let pulse = 0.78 + 0.22 * (time_f * 4.0).sin();
            let gold = [1.0, 0.86, 0.20, 0.96 * pulse];
            let w = f32::from(anchor.fw.max(1));
            let h = f32::from(anchor.fh.max(1));
            push_cell_corner_brackets(
                fx_add_verts,
                live_terrain,
                anchor.cx - w * 0.5,
                anchor.cz - h * 0.5,
                w,
                h,
                0.52,
                0.068,
                gold,
            );
        }

        // A2. Network FPS hero highlight: crisp pulsing gold ground brackets
        // visible to RTS commanders and other FPS players at any zoom distance.
        // (`hide_local_1p` was already filtered out above.)
        if anchor.fog_visible && sim.is_network_hero(id) && fps_possessors.contains_key(&id) {
            let pulse = 0.76 + 0.24 * (time_f * 3.5).sin();
            let gold = [1.0, 0.84, 0.22, 0.92 * pulse];
            let w = f32::from(anchor.fw.max(1)).max(1.1);
            let h = f32::from(anchor.fh.max(1)).max(1.1);
            push_cell_corner_brackets(
                fx_add_verts,
                live_terrain,
                anchor.cx - w * 0.5,
                anchor.cz - h * 0.5,
                w,
                h,
                0.38,
                0.06,
                gold,
            );
        }

        // B. Crisp Unoccluded Screen-Space Health Bars (focused & softened), Friendly Badges
        if anchor.fog_visible {
            if let Some(top_px) =
                screen_hud.project_world(Vec3::new(anchor.cx, anchor.max_y + 0.22, anchor.cz))
            {
                let sx = top_px[0].round();
                let mut stack_y = top_px[1].round();
                let is_aimed = Some(id) == fps_aim_pick;

                let is_fps_1p_self = fps_active
                    && !state.match_state.input.camera_3d.fps_third_person
                    && Some(id) == fps_unit_id;
                let in_screen = top_px[0] >= viewport_rect[0] as f32 - 36.0
                    && top_px[0] <= viewport_rect[0] as f32 + viewport_rect[2].max(1) as f32 + 36.0
                    && top_px[1] >= viewport_rect[1] as f32 - 24.0
                    && top_px[1] <= viewport_rect[1] as f32 + viewport_rect[3].max(1) as f32 + 36.0;
                // Unified screen-space Health + Garrison/Transport Status Bar
                // (obeys HealthBarMode, PilotNearbyHp, selection, and camera zoom).
                let mut bar_right_opt = None;
                let mut bar_left_top = None;
                let focused = anchor.selected || anchor.attacked_recently || is_aimed;
                if let Some((hp_ratio, hp_col)) = anchor.hp_bar {
                    let player_target = !nearby_hp && state.renderer.world_3d_renderer.as_ref()
                        .is_some_and(|world| world.vfx.was_player_target(id, now_secs));
                    let show_hp = !is_fps_1p_self
                        && in_screen
                        && anchor.show_world_hp_for_mode(
                            health_bar_mode,
                            nearby_hp,
                            player_target,
                            is_aimed,
                            fps_active,
                            cam_distance,
                        );
                    if show_hp {
                        let bar_focused = focused || player_target;
                        let garrison_strip = anchor
                            .garrison
                            .filter(|&(occ_cur, occ_max)| occ_max > 0 && (occ_cur > 0 || bar_focused));
                        let has_strip = garrison_strip.is_some();
                        let side = crate::app::presentation::ui_overlays::bar_side(sim, entity, viewer_id);
                        let alpha = if bar_focused { 0.98 } else { 0.80 };
                        let bg_alpha = if bar_focused { 0.95 } else { 0.82 };
                        let bar_w = match cat {
                            EntityCategory::Infantry => 22.0,
                            EntityCategory::Structure => {
                                let span = f32::from(anchor.fw.max(anchor.fh).max(1));
                                (span * 11.0).clamp(30.0, 56.0)
                            }
                            _ => if has_strip { 34.0 } else { 30.0 },
                        };
                        let hp_h = if bar_focused { 4.5 } else { 3.5 };
                        let strip_h = if has_strip { 3.5 } else { 0.0 };
                        let total_h = if has_strip { hp_h + 1.0 + strip_h } else { hp_h };
                        let x0 = (sx - bar_w * 0.5).round();
                        let x1 = x0 + bar_w;
                        let y0 = (stack_y - total_h).round();
                        let hp_y1 = y0 + hp_h;
                        let y1 = y0 + total_h;
                        let border_col = if anchor.selected {
                            [1.0, 0.96, 0.62, 0.90]
                        } else if let Some(side) = side {
                            let [r,g,b] = side.tint();
                            [r, g, b, if bar_focused { 1.0 } else { 0.87 }]
                        } else {
                            [0.03, 0.04, 0.06, bg_alpha]
                        };
                        // Single unified frame wrapping both HP row and integrated passenger/garrison strip
                        screen_hud.rect(hud_solid_verts, x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, 0.246, border_col);
                        screen_hud.rect(hud_solid_verts, x0, y0, x1, y1, 0.242, [0.05, 0.07, 0.10, bg_alpha]);
                        let swatch_w = 4.0;
                        screen_hud.rect(
                            hud_solid_verts,
                            x0,
                            y0,
                            x0 + swatch_w,
                            hp_y1,
                            0.236,
                            [anchor.house_rgb[0], anchor.house_rgb[1], anchor.house_rgb[2], alpha],
                        );
                        let track_x0 = x0 + swatch_w + 1.0;
                        let track_w = (x1 - track_x0).max(4.0);
                        let fill_w = (track_w * hp_ratio).max(2.0);
                        screen_hud.rect(
                            hud_solid_verts,
                            track_x0,
                            y0,
                            track_x0 + fill_w,
                            hp_y1,
                            0.232,
                            [hp_col[0], hp_col[1], hp_col[2], alpha],
                        );
                        // Integrated garrison / transport passenger pip row inside the same bar frame
                        if let Some((occ_cur, occ_max)) = garrison_strip {
                            let slots = usize::from(occ_max.max(occ_cur).min(10)).max(1);
                            let filled = (usize::from(occ_cur) * slots)
                                .div_ceil(usize::from(occ_max))
                                .min(slots);
                            let pip_y0 = hp_y1 + 1.0;
                            let pip_y1 = y1;
                            let gap = if slots >= 8 { 1.0 } else { 1.5 };
                            let sw = ((bar_w - gap * slots.saturating_sub(1) as f32) / slots as f32).max(1.0);
                            let [r, g, b] = anchor.house_rgb;
                            for i in 0..slots {
                                let left = x0 + i as f32 * (sw + gap);
                                let color = if i < filled {
                                    [r, g, b, alpha]
                                } else {
                                    [0.14, 0.17, 0.22, bg_alpha * 0.9]
                                };
                                screen_hud.rect(hud_solid_verts, left, pip_y0, left + sw, pip_y1, 0.230, color);
                            }
                            if occ_cur > 0 && bar_focused {
                                screen_hud.text(
                                    hud_solid_verts,
                                    hud_add_verts,
                                    &format!("{occ_cur}/{occ_max}"),
                                    sx,
                                    y1 + 5.5,
                                    1.1,
                                    0.226,
                                    0.220,
                                    [r, g, b, 0.96],
                                );
                            }
                        }
                        if let Some(side) = side {
                            crate::app::presentation::ui_overlays::relation_tab(side, |x,y,w,h,[r,g,b]| {
                                let tx = x0 - 6. + x;
                                let ty = ((y0 + y1) * 0.5).round() + y;
                                screen_hud.rect(hud_solid_verts, tx, ty, tx+w, ty+h, 0.224,
                                    [r, g, b, 1.]);
                            });
                        }
                        bar_right_opt = Some((x1 + 9.0, (y0 + y1) * 0.5));
                        bar_left_top = Some((x0, (y0 + y1) * 0.5));
                        stack_y = y0 - 7.0;
                    }
                }
                // Authentic 2D Veterancy Insignia (`PIPS.SHP` 14/15/19 or custom mod SHP)
                if anchor.is_friendly || focused {
                    if let Some((vx, vy)) = bar_right_opt {
                        push_2d_rank(badges, entity, focused, vx, vy);
                    } else if push_2d_rank(badges, entity, focused, sx, stack_y - 7.0) {
                        stack_y -= 15.0;
                    }
                }
                // Authentic 2D Control Group Digit (`1..9`)
                if (anchor.selected || is_aimed)
                    && let Some(&digit) = cg_labels.get(&id)
                {
                    let (gx, gy) = bar_left_top.unwrap_or((sx - 10.0, stack_y));
                    let d_txt = digit.to_string();
                    let tint = crate::app::presentation::ui_overlays::status_text_tint(
                        sim,
                        entity,
                        house_color_map,
                        &rules.house_color_ramps,
                    );
                    let measure = bit_font.compute_text_rect(&d_txt, [gx as i32 - 6, gy as i32 - 3], 0x49, [2, -2]);
                    let clipped = crate::util::rect::clip_rect(measure, tactical_clip);
                    if clipped[2] > 0 && clipped[3] > 0 {
                        let label = crate::app::presentation::ui_overlays::status_text_instances(
                            bit_font,
                            &d_txt,
                            [gx - 6.0 + ui_cam[0], gy - 3.0 + ui_cam[1]],
                            clipped,
                            ui_cam,
                            tint,
                        );
                        badges.white_rects.extend(label.rectangles);
                        badges.font_glyphs.extend(label.text);
                    }
                }

                // 2) Authentic 2D Building Status Text (`PRIMARY` / `主要` / Power / Fake / Money)
                if cat == EntityCategory::Structure
                    && let Some(obj) = obj_type
                    && let Some(lbl_kind) = crate::app::presentation::ui_overlays::building_status_text(
                        entity,
                        obj,
                        anchor.is_friendly,
                        is_primary,
                        rules.ares_form(),
                    )
                    && (is_primary || anchor.selected)
                {
                    let text: std::borrow::Cow<'_, str> = match lbl_kind {
                        crate::app::presentation::ui_overlays::BuildingStatusText::Primary => {
                            let key = if obj.foundation.dimensions().0 == 1 {
                                "TXT_PRI"
                            } else {
                                "TXT_PRIMARY"
                            };
                            csf_opt.map_or(std::borrow::Cow::Borrowed("PRIMARY"), |c| c.text(key))
                        }
                        crate::app::presentation::ui_overlays::BuildingStatusText::Power => {
                            let (output, drain) = crate::sim::production::power_balance_for_owner(
                                sim,
                                rules,
                                owner_name,
                            );
                            if let Some(c) = csf_opt {
                                std::borrow::Cow::Owned(crate::assets::csf_file::format_csf(
                                    &c.text("TXT_POWER_DRAIN2"),
                                    &[
                                        crate::assets::csf_file::CsfArg::Int(i64::from(output)),
                                        crate::assets::csf_file::CsfArg::Int(i64::from(drain)),
                                    ],
                                ))
                            } else {
                                std::borrow::Cow::Owned(format!("{output}/{drain}"))
                            }
                        }
                        crate::app::presentation::ui_overlays::BuildingStatusText::Fake => {
                            csf_opt.map_or(std::borrow::Cow::Borrowed("FAKE"), |c| c.text("TXT_FAKE"))
                        }
                        crate::app::presentation::ui_overlays::BuildingStatusText::Money => {
                            let avail = sim
                                .houses()
                                .get(&entity.owner())
                                .map_or(0, |h| h.economy().available_money());
                            if let Some(c) = csf_opt {
                                std::borrow::Cow::Owned(crate::assets::csf_file::format_csf(
                                    &c.text("TXT_MONEY_FORMAT_1"),
                                    &[crate::assets::csf_file::CsfArg::Int(i64::from(avail))],
                                ))
                            } else {
                                std::borrow::Cow::Owned(format!("${avail}"))
                            }
                        }
                    };
                    push_2d_status_box(badges, entity, &text, sx, stack_y - 9.0, false);
                    stack_y -= 18.0;
                }

                // Friendly supers remain legible without hovering. Hostile
                // providers still require the prior visibility and focus gates.
                if in_screen && (is_local_owner || anchor.is_friendly || anchor.selected || is_aimed)
                    && ready_super_palette(entity, anchor.fog_visible).is_some()
                {
                    let ready = csf_opt.map_or(std::borrow::Cow::Borrowed("READY"), |c| c.text("TXT_READY"));
                    push_2d_status_box(badges, entity, &ready, sx, stack_y - 9., true);
                    stack_y -= 18.;
                }

                // 3) Status Markers: Crisp contoured mechanic's wrench to LEFT of health bar for repair,
                //    plus POWEROFF.SHP / BOMBCURS.SHP above entity
                let repairing = crate::app::presentation::ui_overlays::repair_wrench_admitted(
                    sim,
                    entity,
                    Some(rules),
                    local_owner_str,
                );
                if repairing && in_screen && !is_fps_1p_self {
                    // 13x13 diagonal open-end + ring-end mechanic's wrench silhouette
                    const WRENCH_W: usize = 13;
                    const WRENCH_PIXELS: [u16; 13] = [
                        0b0000000111000, // upper open jaw tip
                        0b0000001111000, // upper open jaw
                        0b0000011100000, // open jaw throat (45-deg C notch)
                        0b0000011100011, // jaw spine + lower jaw tip
                        0b0000011110111, // jaw base + lower jaw
                        0b0000011111111, // wrench head / neck
                        0b0000111111100, // tapered neck
                        0b0001111000000, // diagonal handle
                        0b0011110000000, // diagonal handle
                        0b0111100000000, // diagonal handle
                        0b1111000000000, // lower handle
                        0b1011000000000, // box-end ring with eye hole
                        0b0110000000000, // ring-end bottom
                    ];
                    let bit_set = |x: isize, y: isize| -> bool {
                        if x < 0 || y < 0 || x >= WRENCH_W as isize || y >= WRENCH_PIXELS.len() as isize {
                            return false;
                        }
                        (WRENCH_PIXELS[y as usize] & (1 << (WRENCH_W - 1 - x as usize))) != 0
                    };
                    let (wx_right, wy_mid) = bar_left_top.unwrap_or((sx - 8.0, stack_y - 6.0));
                    let bx0 = (wx_right - 16.0).round();
                    let by0 = (wy_mid - (WRENCH_PIXELS.len() as f32 * 0.5)).round();
                    let pulse = 0.88 + 0.12 * (time_f * 5.0).sin();
                    let outline_col = [0.02, 0.05, 0.04, 0.94];
                    let body_col = [0.16 * pulse, 0.92 * pulse, 0.44 * pulse, 0.98];
                    let hi_col = [0.68, 1.0, 0.78, 0.98];
                    for ry in -1..=(WRENCH_PIXELS.len() as isize) {
                        for rx in -1..=(WRENCH_W as isize) {
                            let px0 = bx0 + rx as f32;
                            let py0 = by0 + ry as f32;
                            if bit_set(rx, ry) {
                                // Subtle upper-left metallic bevel highlight
                                let col = if !bit_set(rx - 1, ry) && !bit_set(rx, ry - 1) {
                                    hi_col
                                } else {
                                    body_col
                                };
                                screen_hud.rect(hud_solid_verts, px0, py0, px0 + 1.0, py0 + 1.0, 0.230, col);
                            } else if bit_set(rx - 1, ry)
                                || bit_set(rx + 1, ry)
                                || bit_set(rx, ry - 1)
                                || bit_set(rx, ry + 1)
                            {
                                screen_hud.rect(hud_solid_verts, px0, py0, px0 + 1.0, py0 + 1.0, 0.244, outline_col);
                            }
                        }
                    }
                }
                if let Some(overlay) = overlay_opt {
                    let ares_form = rules.ares_form();
                    let power_off = ares_form
                        && overlay.power_off().is_some()
                        && crate::app::presentation::ui_overlays::power_off_marker_admitted(
                            sim, entity,
                        );
                    let bomb = entity.hud.bomb();
                    let bomb_vis = bomb.is_some_and(|b| b.seen_by_observer());
                    if power_off && let Some(shape) = overlay.power_off() {
                        let frm = crate::app::presentation::ui_overlays::ares_status_marker_frame(
                            binary_frame_i32,
                            game_options,
                            shape.frame_count(),
                        );
                        if let Ok(f) = usize::try_from(frm)
                            && let Some(inst) = shape.instance(
                                f,
                                (sx + ui_cam[0], stack_y - 10.0 + ui_cam[1]),
                                0.0,
                            )
                        {
                            badges.power_off.push(inst);
                        }
                        stack_y -= 20.0;
                    }
                    if bomb_vis && let Some(b) = bomb {
                        let images: &[String] = if ares_form { &b.images[..] } else { &[] };
                        if let Some(shape) = overlay.bomb_image(images)
                            && let Some(frm) = b.clock_frame(
                                binary_frame_i32,
                                shape.frame_count(),
                                ares_form,
                            )
                            && let Ok(f) = usize::try_from(frm)
                            && let Some(inst) = shape.instance(
                                f,
                                (sx + ui_cam[0], stack_y - 10.0 + ui_cam[1]),
                                0.0,
                            )
                        {
                            if !images.is_empty() && overlay.insignia_shape(&images[0]).is_none() {
                                badges
                                    .custom_bombs
                                    .entry(images.to_vec())
                                    .or_default()
                                    .push(inst);
                            } else {
                                badges.bomb_clock.push(inst);
                            }
                            stack_y -= 20.0;
                        }
                    }
                }

                // 3b) The pilot badge and name are independent of veterancy.
                if in_screen && !is_fps_1p_self
                    && let Some(name) = fps_possessors.get(&id)
                {
                    if sim.is_network_hero(id) {
                        let label = crate::app::presentation::ui_overlays::pilot_nameplate(
                            bit_font, name, sx + ui_cam[0], stack_y - 11. + ui_cam[1],
                        );
                        badges.white_rects.extend(label.rectangles);
                        badges.font_glyphs.extend(label.text);
                    } else {
                        push_2d_status_box(badges, entity, name, sx, stack_y - 11., false);
                    }
                }
            }

            // 4) Authentic 2D Cargo / Ammo / Harvester / Garrison Pips (`PIPS.SHP` / `PIPS2.SHP`)
            if anchor.selected && let Some(overlay) = overlay_opt {
                let pips = crate::app::presentation::ui_overlays::scale_pip_draws(
                    sim, entity, fps_aim_pick, viewer_id, rules,
                );
                if !pips.is_empty() {
                    let (shape_opt, dst_is_pips1) = if cat == EntityCategory::Structure {
                        (overlay.pips(), true)
                    } else {
                        (overlay.scale_pips(), false)
                    };
                    if let Some(shape) = shape_opt
                        && let Some(base_px) =
                            screen_hud.project_world(Vec3::new(anchor.cx, anchor.max_y + 0.08, anchor.cz))
                    {
                        let shown = pips.len().min(10);
                        let step_x = 5.0_f32;
                        let total_w = (shown as f32 - 1.0) * step_x;
                        for (i, pip) in pips.iter().take(shown).enumerate() {
                            let ox = base_px[0] + i as f32 * step_x - total_w * 0.5 + ui_cam[0];
                            let oy = base_px[1] + ui_cam[1];
                            if let Some(inst) = shape.instance(pip.frame, (ox, oy), 0.0) {
                                if dst_is_pips1 {
                                    badges.pips.push(inst);
                                } else {
                                    badges.pips2.push(inst);
                                }
                            }
                        }
                    }
                }
            }
        }

        // C. Selected Factory Rally Line & Animated Waving Flag
        if anchor.selected
            && is_local_owner
            && cat == EntityCategory::Structure
            && obj_type.is_some_and(|o| o.has_rally_line())
            && let Some([start, target]) = entity.place.rally_line
        {
            let p_start = drive_coord_to_world(start, live_terrain, 0.08);
            let p_end = drive_coord_to_world(target, live_terrain, 0.08);
            push_terrain_dashed_path(
                fx_solid_verts,
                fx_add_verts,
                live_terrain,
                &[p_start, p_end],
                cam_forward,
                [col[0], col[1], col[2], 0.94],
                0.045,
                0.45,
                time_f * 2.2,
            );
            push_rally_flag_3d(
                fx_solid_verts,
                fx_add_verts,
                p_end,
                col,
                time_f,
            );
        }

        // D. Sensor / Turret / Gap Generator Radial Rings (Selected local/allied buildings)
        if anchor.selected
            && cat == EntityCategory::Structure
            && entity.building_online()
            && sim.house_is_human_player(entity.owner())
            && entity.hud.sensor_range() > 0
        {
            let range = entity.hud.sensor_range() as f32;
            let center_xz = [anchor.cx, anchor.cz];
            push_terrain_ring(
                fx_add_verts,
                live_terrain,
                center_xz,
                range,
                64,
                0.05,
                [col[0], col[1], col[2], 0.65],
                0.10,
            );
            if obj_type.is_some_and(|o| o.concentric_radial_indicator()) {
                let phase = (time_f * 0.45).fract();
                let wave_r = (range * phase).max(0.4);
                push_terrain_ring(
                    fx_add_verts,
                    live_terrain,
                    center_xz,
                    wave_r,
                    48,
                    0.04,
                    [col[0], col[1], col[2], (1.0 - phase) * 0.72],
                    0.12,
                );
            }
        }

        // E. Unit Queued Movement Paths & Attack Target Lines
        if show_action_lines && ((anchor.selected && is_local_owner) || entity.place.psychically_detected)
        {
            let start_pos = Vec3::new(anchor.cx, anchor.ground_y + 0.14, anchor.cz);
            let mut draw_move_chain = true;

            // Attack line
            if let Some((atk_start_dc, end_dc)) = entity.action_line_attack_coords() {
                let atk_start = atk_start_dc.map_or(start_pos, |c| {
                    drive_coord_to_world(c, live_terrain, 0.18)
                });
                let atk_end = drive_coord_to_world(end_dc, live_terrain, 0.16);
                let atk_col = if entity.place.psychically_detected && !is_local_owner {
                    [0.86, 0.34, 1.0, 0.88]
                } else {
                    [1.0, 0.24, 0.22, 0.92]
                };
                push_terrain_dashed_path(
                    fx_solid_verts,
                    fx_add_verts,
                    live_terrain,
                    &[atk_start, atk_end],
                    cam_forward,
                    atk_col,
                    0.04,
                    0.40,
                    time_f * 3.0,
                );
                push_target_reticle_3d(fx_add_verts, atk_end, 0.32, atk_col, time_f);
                draw_move_chain = !entity.navigation.nav_queue().is_empty();
            }

            // Move / Waypoint queue chain
            if draw_move_chain {
                let mut waypoints: Vec<Vec3> = Vec::new();
                waypoints.push(start_pos);
                if let Some(nav_com) = entity.navigation.nav_com()
                    && let Some(wp) = nav_target_world(nav_com, frame, live_terrain, cells_query.as_ref())
                {
                    waypoints.push(wp);
                }
                for &q in entity.navigation.nav_queue() {
                    if let Some(wp) = nav_target_world(q, frame, live_terrain, cells_query.as_ref()) {
                        waypoints.push(wp);
                    }
                }
                if waypoints.len() >= 2 {
                    let path_col = if entity.place.psychically_detected && !is_local_owner {
                        [0.84, 0.36, 1.0, 0.84]
                    } else {
                        [0.24, 0.96, 0.42, 0.88]
                    };
                    push_terrain_dashed_path(
                        fx_solid_verts,
                        fx_add_verts,
                        live_terrain,
                        &waypoints,
                        cam_forward,
                        path_col,
                        0.036,
                        0.42,
                        time_f * 2.4,
                    );
                    for (wi, &wp) in waypoints.iter().skip(1).enumerate() {
                        let is_final = wi + 2 == waypoints.len();
                        push_terrain_ring(
                            fx_add_verts,
                            live_terrain,
                            [wp.x, wp.z],
                            if is_final { 0.28 } else { 0.18 },
                            16,
                            0.03,
                            path_col,
                            0.08,
                        );
                        push_diamond_billboard(
                            fx_add_verts,
                            wp + Vec3::Y * 0.16,
                            if is_final { 0.12 } else { 0.085 },
                            cam_right,
                            cam_up,
                            path_col,
                        );
                    }
                }
            }
        }

        // F. Boris Airstrike Designation Laser + Reticle
        if let Some(air) = entity.place.airstrike_designation {
            let target = drive_coord_to_world(air.coords[1], live_terrain, 0.25);
            let first_person = fps_unit_id == Some(entity.stable_id())
                && !state.match_state.input.camera_3d.fps_third_person;
            // `cam_forward` points from the scene toward the camera, so the
            // view direction is its negation. In 1P the continuous laser starts
            // at an ergonomic hand/barrel emitter just ahead of the eye and runs
            // straight onto the designated building center; in 3P it still
            // starts at the unit's designation origin.
            let view_fwd = -cam_forward;
            let from = if first_person {
                state
                    .match_state
                    .input
                    .camera_3d
                    .fps_vm_muzzle_world
                    .or_else(|| {
                        camera_3d::active_camera_state_and_vp(state).map(|(eye, _, _)| {
                            eye + view_fwd * 0.55 + cam_right * 0.14 - cam_up * 0.12
                        })
                    })
                    .unwrap_or_else(|| drive_coord_to_world(air.coords[0], live_terrain, 0.28))
            } else {
                drive_coord_to_world(air.coords[0], live_terrain, 0.28)
            };
            #[cfg(feature = "phobos")]
            let resolved_color = air.color;
            #[cfg(not(feature = "phobos"))]
            let resolved_color = [255_u8, 36, 26];
            // Resolved airstrike tint, falling back to the classic Boris red
            // when the rules leave the line color unset.
            let acol = if resolved_color == [0, 0, 0] {
                [1.0_f32, 0.14, 0.10, 0.95]
            } else {
                [
                    f32::from(resolved_color[0]) / 255.0,
                    f32::from(resolved_color[1]) / 255.0,
                    f32::from(resolved_color[2]) / 255.0,
                    0.95,
                ]
            };
            // The naive billboard axis collapses when the beam points straight
            // down the view ray (exactly the 1P case), so use the camera's up
            // axis there to keep the ribbon visible.
            let beam_axis = if first_person { cam_up } else { cam_forward };
            push_beam_segment(fx_add_verts, from, target, beam_axis, 0.06, acol);
            push_beam_segment(
                fx_add_verts,
                from,
                target,
                beam_axis,
                0.022,
                [1.0, 0.52, 0.40, 0.92],
            );
            if first_person {
                push_glow_disc(
                    fx_add_verts,
                    from,
                    0.09,
                    cam_right,
                    cam_up,
                    [1.0, 0.36, 0.22, 0.82],
                );
            }
            // Pulsing red designation ring/glow on the target, in 1P and 3P.
            let pulse = 0.5 + 0.5 * (time_f * 6.0).sin();
            push_target_reticle_3d(
                fx_add_verts,
                target,
                0.42 + 0.10 * pulse,
                [1.0, 0.18 + 0.14 * pulse, 0.12, 0.78 + 0.20 * pulse],
                time_f * 1.4,
            );
            push_terrain_ring(
                fx_add_verts,
                live_terrain,
                [target.x, target.z],
                0.52 + 0.16 * pulse,
                20,
                0.035,
                [1.0, 0.16, 0.12, 0.45 + 0.30 * pulse],
                0.09,
            );
        }

        // G. Yuri Mind-Control / Capture Arc Links
        if anchor.fog_visible {
            let links = entity.hud.capture_links();
            for link in links {
                let p0 = drive_coord_to_world(link.from, live_terrain, 0.25);
                let p1 = drive_coord_to_world(link.to, live_terrain, 0.25);
                push_parabolic_arc(
                    fx_add_verts,
                    p0,
                    p1,
                    cam_forward,
                    0.55,
                    12,
                    0.045,
                    [0.92, 0.24, 1.0, 0.85],
                    time_f,
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // 2. Formation Line Drag Preview Dots
    // -------------------------------------------------------------------------
    let dots = state
        .match_state
        .input
        .formation_line
        .path()
        .map(|p| p.dots())
        .unwrap_or_default();
    if !dots.is_empty() {
        let mut prev_pos: Option<Vec3> = None;
        for (wx, wy) in dots {
            let (fx, fz) = crate::map::terrain::screen_to_iso(wx, wy);
            let gy = sample_terrain_world_y(live_terrain, fx, fz);
            let pt = Vec3::new(fx, gy + 0.10, fz);
            push_terrain_ring(
                fx_add_verts,
                live_terrain,
                [fx, fz],
                0.22,
                12,
                0.028,
                [0.25, 0.95, 0.85, 0.90],
                0.08,
            );
            push_diamond_billboard(
                fx_add_verts,
                pt + Vec3::Y * 0.08,
                0.09,
                cam_right,
                cam_up,
                [0.45, 1.0, 0.92, 0.92],
            );
            if let Some(prev) = prev_pos {
                push_beam_segment(
                    fx_add_verts,
                    prev,
                    pt,
                    cam_forward,
                    0.025,
                    [0.25, 0.95, 0.85, 0.55],
                );
            }
            prev_pos = Some(pt);
        }
    }

    // -------------------------------------------------------------------------
    // 3. Tactical Multiplayer Beacons
    // -------------------------------------------------------------------------
    for (house, _, beacon) in presentation.beacons.iter() {
        if !crate::app::match_runtime::beacons::visible_to_player(state, house, beacon) {
            continue;
        }
        let house_rgb = sim
            .houses()
            .order()
            .get(house)
            .map(|&hid| {
                let hname = interner.resolve(hid);
                let hc = house_color_map.get(hname).copied().unwrap_or_default();
                house_color_rgb(&rules.house_color_ramps, hc)
            })
            .unwrap_or([255_u8, 224, 64]);
        let bcol = [
            f32::from(house_rgb[0]) / 255.0,
            f32::from(house_rgb[1]) / 255.0,
            f32::from(house_rgb[2]) / 255.0,
        ];
        let [bx, by, bz] = beacon.coord;
        let wx = bx as f32 / LEPTONS_PER_CELL_F32;
        let wz = by as f32 / LEPTONS_PER_CELL_F32;
        let gy = ((bz as f32 / GROUND_LEVEL_HEIGHT_LEPTONS as f32) * ELEVATION_TO_WORLD)
            .max(sample_terrain_world_y(live_terrain, wx, wz));
        let base = Vec3::new(wx, gy + 0.06, wz);
        let top = base + Vec3::Y * 3.4;
        push_beam_segment(
            fx_add_verts,
            base,
            top,
            cam_forward,
            0.09,
            [bcol[0], bcol[1], bcol[2], 0.72],
        );
        let pulse = (time_f * 1.4).fract();
        push_terrain_ring(
            fx_add_verts,
            live_terrain,
            [wx, wz],
            0.45 + pulse * 0.9,
            24,
            0.04,
            [bcol[0], bcol[1], bcol[2], (1.0 - pulse) * 0.85],
            0.08,
        );
        push_terrain_ring(
            fx_add_verts,
            live_terrain,
            [wx, wz],
            0.42,
            24,
            0.035,
            [bcol[0], bcol[1], bcol[2], 0.92],
            0.08,
        );
    }

    // -------------------------------------------------------------------------
    // 4. Guided Tactical Cursor, Armed Building/Superweapon Rings & Hover Brackets
    // -------------------------------------------------------------------------
    let cursor_x = state.match_state.input.cursor_x;
    let cursor_y = state.match_state.input.cursor_y;
    let hover_obj = if !fps_active {
        crate::app::input::cursor::CursorTargets::read(state).hover
    } else {
        None
    };

    if !fps_active
        && let Some((hx, hz, _)) = camera_3d::screen_to_ray_world_cell(state, cursor_x, cursor_y)
    {
        let cell_x = hx.floor().max(0.0);
        let cell_z = hz.floor().max(0.0);
        let cx_mid = cell_x + 0.5;
        let cz_mid = cell_z + 0.5;
        let cell_in_fog = !sandbox_full_visibility
            && state.match_state.input.camera_3d.fog_enabled
            && viewer_id.is_some_and(|v| {
                !cell_shows_objects(v, sim.fog(), cell_x as u16, cell_z as u16, fog_of_war)
            });

        // A. Armed Superweapon Crosshair & Blast Ring
        if let Some(sw_name) = state.armed_super_weapon_type() {
            let sw_radius = rules
                .super_weapon(sw_name)
                .map(|sw| sw.range)
                .filter(|&r| r > 0.5)
                .unwrap_or(5.0);
            let gy = sample_terrain_world_y(live_terrain, cx_mid, cz_mid);
            let center = Vec3::new(cx_mid, gy + 0.14, cz_mid);
            let pulse = 0.72 + 0.28 * (time_f * 6.0).sin();
            let sw_col = [1.0, 0.30, 0.18, 0.92 * pulse];
            push_terrain_ring(
                fx_add_verts,
                live_terrain,
                [cx_mid, cz_mid],
                sw_radius,
                64,
                0.06,
                [1.0, 0.36, 0.18, 0.78],
                0.10,
            );
            push_terrain_ring(
                fx_add_verts,
                live_terrain,
                [cx_mid, cz_mid],
                (sw_radius * 0.45).max(0.9),
                32,
                0.045,
                sw_col,
                0.10,
            );
            push_target_reticle_3d(fx_add_verts, center, 0.75, sw_col, time_f * 2.0);
        }
        // B. Armed Building Sensor / Turret Range Ring
        else if let Some(armed) = state.armed_building_type() {
            if let Some(obj) = rules.object(armed) {
                let weapon_range = crate::sim::combat::combat_weapon::fresh_object_current_weapon(obj, rules)
                    .map(|w| w.range_leptons);
                let range = obj.building_sensor_range(false, weapon_range, rules.ares());
                if range > 0 {
                    let (fw, fh) = obj.foundation.dimensions();
                    let bx = cell_x + fw.max(1) as f32 * 0.5;
                    let bz = cell_z + fh.max(1) as f32 * 0.5;
                    push_terrain_ring(
                        fx_add_verts,
                        live_terrain,
                        [bx, bz],
                        range as f32,
                        64,
                        0.055,
                        [0.35, 0.92, 1.0, 0.72],
                        0.10,
                    );
                }
            }
        }
        // C. Standard Guided Cursor Ground Tile Brackets + Hovered Entity Highlight
        else if !cell_in_fog || hover_obj.is_none() {
            let hovered_enemy = hover_obj.and_then(|h| {
                let hid = h.id();
                frame.object(hid).map(|e| {
                    local_owner_name
                        .as_deref()
                        .is_some_and(|local| interner.resolve(e.owner()) != local)
                })
            });
            let cursor_col = match hovered_enemy {
                Some(true) => [1.0, 0.28, 0.24, 0.92],
                Some(false) => [0.32, 1.0, 0.48, 0.88],
                None => [0.42, 0.88, 1.0, 0.70],
            };
            push_cell_corner_brackets(
                fx_add_verts,
                live_terrain,
                cell_x,
                cell_z,
                1.0,
                1.0,
                0.22,
                0.032,
                cursor_col,
            );
            if let Some(hover) = hover_obj
                && let Some(anchor) = anchor_by_id.get(&hover.id())
                && anchor.fog_visible
            {
                let span_w = if anchor.fw > 0 {
                    f32::from(anchor.fw)
                } else {
                    0.82
                };
                let span_h = if anchor.fh > 0 {
                    f32::from(anchor.fh)
                } else {
                    0.82
                };
                push_cell_corner_brackets(
                    fx_add_verts,
                    live_terrain,
                    anchor.cx - span_w * 0.5,
                    anchor.cz - span_h * 0.5,
                    span_w,
                    span_h,
                    0.28,
                    0.042,
                    cursor_col,
                );
            }
        }
    }

    // Z-Key Waypoint Planning Mode & Ferry Order Lines / Markers / Pointers in 3D mode
    // (drawn in unoccluded screen-space HUD so lines never clip under terrain, fog or mc_post!)
    append_3d_planning_and_ferry_lines(
        state,
        sim,
        frame,
        rules,
        live_terrain,
        &screen_hud,
        now_secs,
        hud_solid_verts,
    );

    // Screen-projected Floating Enemy Hit Damage Popups ("-35", "-120") in BOTH 3D RTS & FPS modes
    if state.match_state.input.camera_3d.damage_popups_enabled
        && !state.match_state.input.camera_3d.fps_damage_popups.is_empty()
    {
        let cam_3d = &state.match_state.input.camera_3d;
        let vx0_pop = viewport_rect[0] as f32;
        let vy0_pop = viewport_rect[1] as f32;
        let vpw_pop = viewport_rect[2].max(1) as f32;
        let vph_pop = viewport_rect[3].max(1) as f32;
        let pop_digit = |px_solid: &mut Vec<FxVertex3D>,
                         _px_add: &mut Vec<FxVertex3D>,
                         txt: &str,
                         cx: f32,
                         cy: f32,
                         px: f32,
                         col: [f32; 4]| {
            let shadow_col = [0.02, 0.03, 0.04, 0.92 * col[3]];
            push_ndc_text(
                px_solid,
                viewport_rect,
                txt,
                cx,
                cy,
                px,
                0.018,
                0.008,
                shadow_col,
                col,
            );
        };
        let pop_fog_enabled = cam_3d.fog_enabled && !state.match_state.sandbox_full_visibility;
        let pop_sim = state.match_state.sim_runtime.presentation().map(|rt| &rt.simulation);
        let pop_viewer = pop_sim.and_then(|s| {
            crate::app::input::commands::preferred_local_owner(state)
                .as_deref()
                .and_then(|owner| s.interner().get(owner))
                .or_else(|| s.session().current_house())
        });
        for &(hit_pos, dmg, killed, born) in &cam_3d.fps_damage_popups {
            let age = (now_secs - born) as f32;
            if !(0.0..=0.95).contains(&age) {
                continue;
            }
            if pop_fog_enabled
                && !fps_active
                && let (Some(s), Some(viewer)) = (pop_sim, pop_viewer)
            {
                let rx = hit_pos.x.floor().max(0.0) as u16;
                let ry = hit_pos.z.floor().max(0.0) as u16;
                let fog_of_war = s.session().game_options().fog_of_war;
                if !crate::app::presentation::instances::cell_shows_objects(
                    viewer,
                    s.fog(),
                    rx,
                    ry,
                    fog_of_war,
                ) {
                    continue;
                }
            }
            let pos = hit_pos + Vec3::Y * (0.20 + age * 0.95);
            let clip = view_proj * glam::Vec4::new(pos.x, pos.y, pos.z, 1.0);
            if clip.w <= 0.05 {
                continue;
            }
            let ndc = clip.truncate() / clip.w;
            if ndc.z < 0.0 || ndc.z > 1.0 || ndc.x.abs() > 1.1 || ndc.y.abs() > 1.1 {
                continue;
            }
            let sx = vx0_pop + (ndc.x * 0.5 + 0.5) * vpw_pop;
            let sy = vy0_pop + (0.5 - ndc.y * 0.5) * vph_pop;
            let alpha = (1.0 - age / 0.95).clamp(0.0, 1.0);
            let dist = (pos.x - cam_3d.target_cell[0])
                .hypot(pos.z - cam_3d.target_cell[1])
                .max(3.5);
            let px = (2.6 - dist * 0.045).clamp(1.25, 2.2) * if killed { 1.12 } else { 1.0 };
            let col = if killed {
                [1.0, 0.24, 0.16, alpha]
            } else {
                [1.0, 0.88, 0.24, alpha]
            };
            let txt = format!("-{dmg}");
            pop_digit(hud_solid_verts, hud_add_verts, &txt, sx, sy, px, col);
        }
    }

    if !fps_active && state.match_state.input.camera_3d.rts_view_locked {
        let cx = viewport_rect[0] as f32 + viewport_rect[2].max(1) as f32 * 0.5;
        let cy = viewport_rect[1] as f32 + 18.0;
        screen_hud.pill_badge(
            hud_solid_verts,
            hud_add_verts,
            cx,
            cy,
            "VIEW LOCKED  ~  2D HOTKEYS",
            1.8,
            [0.04, 0.07, 0.11, 0.88],
            [0.32, 0.82, 1.0, 0.92],
            [0.92, 0.97, 1.0, 1.0],
        );
    }

    // -------------------------------------------------------------------------
    // 5. Standalone 3D FPS Aiming Crosshair, ADS Scope & Cockpit Status HUD
    // -------------------------------------------------------------------------
    if fps_active {
        let hijack_target = fps_hijack_target;
        let pick = fps_aim_pick;
        let aim_is_enemy = pick.and_then(|pid| frame.object(pid))
            .and_then(|obj| crate::app::presentation::ui_overlays::bar_side(sim, obj, viewer_id))
            .map(|side| side == crate::app::presentation::ui_overlays::BarSide::Enemy);
        let aim_is_hijackable = hijack_target.is_some()
            && sim.network_local_fps_source().is_none_or(|source| {
                sim.network_pilot_cooldown(source) == 0 && !cam_3d_hud.waiting_for_pilot()
            });
        if (fps_unit_id.is_none() || camera_3d::fps_uses_target_lock(state))
            && let Some(pid) = pick
            && let Some(anchor) = anchor_by_id.get(&pid)
        {
            let lock_col = match aim_is_enemy {
                Some(true) => [1.0, 0.22, 0.18, 0.95],
                Some(false) => [1.0, 0.85, 0.22, 0.92],
                None => [0.35, 0.95, 1.0, 0.90],
            };
            push_target_reticle_3d(
                fx_add_verts,
                Vec3::new(anchor.cx, anchor.max_y + 0.18, anchor.cz),
                0.52,
                lock_col,
                time_f * 2.5,
            );
        }
        let cockpit_hp = fps_unit_id
            .and_then(|uid| frame.object(uid))
            .and_then(|ent| {
                let raw = interner.resolve(ent.type_ref());
                let max_hp = rules.object(raw)?.strength.max(1);
                let ratio = (ent.health.current() as f32 / max_hp as f32).clamp(0.0, 1.0);
                let hc = house_color_map
                    .get(interner.resolve(ent.owner()))
                    .copied()
                    .unwrap_or_default();
                let rgb = house_color_rgb(&rules.house_color_ramps, hc);
                let raw_upper = raw.to_ascii_uppercase();
                let label = if raw_upper.len() <= 8 {
                    raw_upper
                } else {
                    raw_upper[..8].to_string()
                };
                Some((
                    ratio,
                    [
                        f32::from(rgb[0]) / 255.0,
                        f32::from(rgb[1]) / 255.0,
                        f32::from(rgb[2]) / 255.0,
                    ],
                    label,
                    ent.category(),
                    ent.veterancy.rank_kind(),
                ))
            });
        let (cockpit_hp_val, cockpit_label_str, cockpit_cat_val, cockpit_vet_rank) = match cockpit_hp {
            Some((r, c, lbl, cat, vet)) => (Some((r, c)), Some(lbl), Some(cat), vet),
            None => (
                None,
                Some("GHOST".to_string()),
                None,
                crate::sim::combat::veterancy::VeterancyRank::Rookie,
            ),
        };
        append_fps_crosshair(
            state,
            viewport_rect,
            view_proj,
            cam_right,
            cam_up,
            aim_is_enemy,
            aim_is_hijackable.then_some("E"),
            cockpit_hp_val,
            cockpit_label_str.as_deref(),
            cockpit_cat_val,
            cockpit_vet_rank,
            now_secs,
            fx_add_verts,
            hud_solid_verts,
            hud_add_verts,
        );
        if fps_unit_id.is_none() && cam_3d_hud.fps_hud_radar_visible
            && let Some((uid, aimed)) = cam_3d_hud.ghost_target
            && let Some(ent) = frame.object(uid)
        {
            let lay = camera_3d::fps_pip_hud_layout(viewport_rect);
            let raw = interner.resolve(ent.type_ref());
            let obj = rules.object(raw);
            let name = obj.map(|o| crate::assets::csf_file::type_ui_name(o.ui_name.as_deref(), csf_opt))
                .filter(|name| !name.is_empty()).unwrap_or_else(|| raw.to_owned());
            let health = (ent.health.current() as f32 / obj.map_or(1, |o| o.strength.max(1)) as f32)
                .clamp(0., 1.);
            let accent = if aim_is_hijackable { [0.38, 1., 0.72, 1.] } else { [1., 0.76, 0.3, 1.] };
            let x = (lay.st_x0 + lay.st_x1) * 0.5;
            let y = lay.card_y0 + (lay.card_y1 - lay.card_y0) * 0.35;
            let s = lay.scale;
            screen_hud.rect(hud_solid_verts, lay.ic_x0, lay.card_y0, lay.st_x1, lay.card_y1,
                0.060, [0.025, 0.055, 0.075, 0.97]);
            screen_hud.rect(hud_add_verts, lay.ic_x0, lay.card_y0, lay.st_x1, lay.card_y0 + 2.,
                0.012, accent);
            let label = if bit_font.compute_text_rect(&name, [0, 0], 0x149, [4, 2])[2] as f32
                <= lay.st_x1 - lay.st_x0 { name.as_str() } else { raw };
            push_2d_status_box(badges, ent, label, x, y, false);
            if presentation.sidebar_cameo_atlas.as_ref()
                .is_none_or(|atlas| atlas.cameo(raw, false).is_none())
            {
                screen_hud.text(hud_solid_verts, hud_add_verts, raw, (lay.ic_x0 + lay.ic_x1) * 0.5,
                    (lay.card_y0 + lay.card_y1) * 0.5, (1.55 * s).max(1.), 0.02, 0.01, accent);
            }
            let hint = if cam_3d_hud.waiting_for_pilot() { "SYNC" }
                else if !aim_is_hijackable { "WAIT" }
                else if aimed { "V  POSSESS" } else { "V  NEAREST" };
            screen_hud.text(hud_solid_verts, hud_add_verts, hint, x, lay.card_y1 - (17. * s).max(14.),
                (1.7 * s).max(1.25), 0.02, 0.01, accent);
            screen_hud.rect(hud_solid_verts, lay.hp_bar_x0, lay.card_y1 - 7.,
                lay.hp_bar_x1, lay.card_y1 - 3., 0.02, [0.17, 0.18, 0.22, 1.]);
            screen_hud.rect(hud_solid_verts, lay.hp_bar_x0, lay.card_y1 - 7.,
                lay.hp_bar_x0 + health * (lay.hp_bar_x1 - lay.hp_bar_x0),
                lay.card_y1 - 3., 0.01, accent);
        }
        if let Some(uid) = fps_unit_id
            && let Some(ent) = frame.object(uid)
        {
            let lay = camera_3d::fps_pip_hud_layout(viewport_rect);
            let rx = lay.st_x0 + 18.0 * lay.scale;
            let ry = lay.card_y0 + 16.0 * lay.scale;
            push_2d_rank(badges, ent, true, rx, ry);
        }
    }

    // -------------------------------------------------------------------------
    // 6. AI tactical directive markers (active + pending hover preview)
    // -------------------------------------------------------------------------
    append_ai_order_markers(
        state,
        frame,
        live_terrain,
        fps_unit_id,
        time_f,
        cam_forward,
        cam_right,
        cam_up,
        fx_solid_verts,
        fx_add_verts,
    );
}

/// Draw the active delegated directive and the pending `Alt+4..6` hover
/// preview as terrain-hugging rings, lock frames and thin vertical beams.
#[allow(clippy::too_many_arguments)]
fn append_ai_order_markers(
    state: &AppState,
    frame: &crate::app::presentation::frame::PresentationFrame,
    terrain: Option<&ResolvedTerrainGrid>,
    fps_unit_id: Option<u64>,
    time_f: f32,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    fx_solid_verts: &mut Vec<FxVertex3D>,
    fx_add_verts: &mut Vec<FxVertex3D>,
) {
    use super::ai_order_markers::{self, MarkerKind, OrderMarker};
    let fps_1p = state.match_state.input.camera_3d.fps_active
        && !state.match_state.input.camera_3d.fps_third_person;
    let draw = |marker: &OrderMarker,
                    fx_solid: &mut Vec<FxVertex3D>,
                    fx_add: &mut Vec<FxVertex3D>| {
        let Some(center) = ai_order_markers::marker_world_center(marker, Some(frame), terrain) else {
            return;
        };
        // Never put a rally pole in the possessor's own first-person view.
        let self_1p = fps_1p
            && marker.kind == MarkerKind::Rally
            && marker.entity.is_some_and(|id| Some(id) == fps_unit_id);
        ai_order_markers::push_marker_3d(
            marker,
            center,
            terrain,
            cam_forward,
            cam_right,
            cam_up,
            self_1p,
            time_f,
            fx_solid,
            fx_add,
        );
    };
    if let Some(marker) = ai_order_markers::active_marker(state) {
        draw(&marker, fx_solid_verts, fx_add_verts);
    }
    if let Some(marker) = ai_order_markers::pending_preview(state) {
        draw(&marker, fx_solid_verts, fx_add_verts);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_fps_crosshair(
    state: &AppState,
    viewport_rect: [u32; 4],
    view_proj: Mat4,
    cam_right: Vec3,
    cam_up: Vec3,
    aim_is_enemy: Option<bool>,
    hijack_hint: Option<&str>,
    cockpit_hp: Option<(f32, [f32; 3])>,
    cockpit_label: Option<&str>,
    cockpit_cat: Option<EntityCategory>,
    vet_rank: crate::sim::combat::veterancy::VeterancyRank,
    now_secs: f64,
    world_fx_add_verts: &mut Vec<FxVertex3D>,
    fx_solid_verts: &mut Vec<FxVertex3D>,
    fx_add_verts: &mut Vec<FxVertex3D>,
) {
    let mid_x = viewport_rect[0] as f32 + viewport_rect[2].max(1) as f32 * 0.5;
    let mid_y = viewport_rect[1] as f32 + viewport_rect[3].max(1) as f32 * 0.5;
    let cam_3d = &state.match_state.input.camera_3d;
    let ads_held = cam_3d.fps_ads_held;
    let firing_held = cam_3d.fps_firing_held;
    let live_terrain = state
        .match_state
        .sim_runtime
        .presentation()
        .and_then(|rt| rt.view().resolved_terrain());
    let ret_col = match aim_is_enemy {
        Some(true) => [1.0, 0.24, 0.20, 0.96],
        Some(false) => [1.0, 0.85, 0.22, 0.94],
        None => [0.35, 1.0, 0.62, 0.92],
    };

    let unit_code = cockpit_label.unwrap_or("").trim();
    let is_melee = matches!(unit_code, "BRUT" | "DOG" | "ADOG" | "YDOG" | "YADOG" | "DRON");
    let is_kirov = unit_code == "ZEP";
    let gunner = cam_3d.fps_unit_id.and_then(|id| {
        state
            .match_state
            .sim_runtime
            .frame()?
            .object(id)?
            .fps_gunner_shot()
    });
    let is_missile = if let Some(shot) = gunner {
        shot == crate::sim::world::GunnerShot::Missile
    } else { matches!(
        unit_code,
        "DREAD" | "DRED" | "VLAD" | "BSUB" | "V3" | "AEGIS" | "DEST" | "SUB" | "SQD" | "DLPH" | "FV" | "HTK"
    ) };
    // Spring open only for a confirmed shot; holding fire during reload
    // must not keep the sight expanded or pulse the weapon model.
    let shot_age = (now_secs - cam_3d.fps_last_shot_secs) as f32;
    let recovery = if matches!(unit_code, "APOC" | "MTNK" | "HTNK" | "LTNK" | "SNIPE" | "VIRUS") {
        0.30
    } else { 0.16 };
    let shot_kick = (1.0 - shot_age.max(0.) / recovery).clamp(0., 1.).powi(2);

    // World laser / bomb-drop / melee range reticle on ground along the crosshair ray
    let mut melee_in_range = true;
    if is_kirov {
        // Kirov Airship: show downward ground blast drop ring directly beneath airship
        let bx = cam_3d.target_cell[0];
        let bz = cam_3d.target_cell[1];
        let ty = sample_terrain_world_y(live_terrain, bx, bz) + 0.10;
        let drop_pos = Vec3::new(bx, ty, bz);
        push_terrain_ring(
            world_fx_add_verts,
            live_terrain,
            [bx, bz],
            2.2,
            28,
            0.055,
            [1.0, 0.62, 0.16, 0.85],
            0.08,
        );
        push_target_reticle_3d(world_fx_add_verts, drop_pos, 0.50, [1.0, 0.82, 0.24, 0.94], now_secs as f32 * 2.0);
    } else if let Some((tx, tz, _)) = camera_3d::screen_to_ray_world_cell(state, mid_x, mid_y) {
        let in_bounds = live_terrain.map_or(true, |t| {
            tx >= 0.0
                && tz >= 0.0
                && tx <= f32::from(t.width())
                && tz <= f32::from(t.height())
        });
        let dx = tx - cam_3d.target_cell[0];
        let dz = tz - cam_3d.target_cell[1];
        let dist_sq = dx * dx + dz * dz;
        if is_melee && dist_sq > 2.8 * 2.8 {
            melee_in_range = false;
        }
        let max_range = if is_melee { 3.2 } else { 75.0 };
        if in_bounds && dist_sq <= max_range * max_range {
            let ty = sample_terrain_world_y(live_terrain, tx, tz) + 0.10;
            let hit_pos = Vec3::new(tx, ty, tz);
            push_target_reticle_3d(world_fx_add_verts, hit_pos, 0.34, ret_col, now_secs as f32 * 1.8);
            push_glow_disc(
                world_fx_add_verts,
                hit_pos,
                0.15,
                cam_right,
                cam_up,
                [ret_col[0], ret_col[1], ret_col[2], 0.52],
            );
        }
    }

    // Crisp pixel-snapped HUD reticle + cockpit status panel rendered in pure NDC space
    let vp_w = viewport_rect[2].max(1) as f32;
    let vp_h = viewport_rect[3].max(1) as f32;
    let unproj_z = |px: f32, py: f32, ndc_z: f32| -> Vec3 {
        screen_to_ndc(viewport_rect, px, py, ndc_z)
    };
    let push_hud_rect = |verts: &mut Vec<FxVertex3D>,
                         x0: f32,
                         y0: f32,
                         x1: f32,
                         y1: f32,
                         ndc_z: f32,
                         col: [f32; 4]| {
        push_ndc_rect(verts, viewport_rect, x0, y0, x1, y1, ndc_z, col);
    };
    let push_hud_text = |shadow_verts: &mut Vec<FxVertex3D>,
                         _verts: &mut Vec<FxVertex3D>,
                         txt: &str,
                         cx: f32,
                         cy: f32,
                         px: f32,
                         col: [f32; 4]| {
        push_ndc_text(
            shadow_verts,
            viewport_rect,
            txt,
            cx,
            cy,
            px,
            0.022,
            0.016,
            [0.02, 0.03, 0.04, 0.96],
            col,
        );
    };

    if let Some(rt) = state.match_state.sim_runtime.presentation()
        && let Some(source) = rt.simulation.network_local_fps_source()
        && let Some(settings) = rt.simulation.network_hero_settings()
    {
        let remaining = rt.simulation.network_cooldown_seconds(source);
        let ghost = cam_3d.fps_unit_id.is_none();
        let label = if cam_3d.waiting_for_pilot() {
            "FPS   SYNC".to_owned()
        } else if remaining > 0 {
            let action = if ghost { "GHOST   RESPAWN" } else { "HERO   SWITCH" };
            format!("{action}   {}S", remaining)
        } else if ghost {
            "GHOST   V   POSSESS".to_owned()
        } else {
            format!("HERO   DMG {}%   ARM {}%", settings.damage_percent, settings.armor_percent)
        };
        let y = viewport_rect[1] as f32 + 27.0;
        let pixel = if viewport_rect[2] >= 1152 { 3.0 } else { 2.0 };
        let half = 2.0 * pixel * label.len() as f32 + 12.0;
        let color = if ghost { [0.4, 0.92, 1., 1.] } else { [1., 0.86, 0.24, 1.] };
        push_hud_rect(fx_solid_verts, mid_x - half, y - 14., mid_x + half, y + 14.,
            0.035, [0.03, 0.06, 0.10, 0.90]);
        push_hud_text(fx_solid_verts, fx_add_verts, &label, mid_x, y, pixel, color);
        if remaining > 0 {
            let duration = if ghost { settings.death_seconds } else { settings.switch_seconds };
            let progress = 1.0 - (remaining as f32 / (f32::from(duration) * 15.).max(1.)).clamp(0., 1.);
            push_hud_rect(fx_solid_verts, mid_x - half, y + 13., mid_x - half + 2. * half * progress,
                y + 15., 0.028, color);
        }
    }

    let push_hud_quad = |verts: &mut Vec<FxVertex3D>,
                         x0: f32,
                         y0: f32,
                         z0: f32,
                         x1: f32,
                         y1: f32,
                         z1: f32,
                         x2: f32,
                         y2: f32,
                         z2: f32,
                         x3: f32,
                         y3: f32,
                         z3: f32,
                         col: [f32; 4]| {
        let p0 = unproj_z(x0, y0, z0);
        let p1 = unproj_z(x1, y1, z1);
        let p2 = unproj_z(x2, y2, z2);
        let p3 = unproj_z(x3, y3, z3);
        let norm = [0.0, 1.0, 0.0];
        let uv = [0.0, -10.0];
        let v0 = FxVertex3D { pos: p0.to_array(), normal: norm, uv, color: col };
        let v1 = FxVertex3D { pos: p1.to_array(), normal: norm, uv, color: col };
        let v2 = FxVertex3D { pos: p2.to_array(), normal: norm, uv, color: col };
        let v3 = FxVertex3D { pos: p3.to_array(), normal: norm, uv, color: col };
        verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    };

    // Steady status bar: a thin matte frame, an opaque track, and a solid fill.
    // Rendered strictly in NDC solid pass (`hud_cam_bind_group`, identity VP,
    // no world unprojection round-trip and no additive blending) so bars never flicker.
    let push_status_bar = |verts: &mut Vec<FxVertex3D>,
                           x0: f32,
                           y0: f32,
                           x1: f32,
                           y1: f32,
                           ratio: f32,
                           fill_col: [f32; 4]| {
        let bx0 = x0.round();
        let by0 = y0.round();
        let bx1 = x1.round();
        let by1 = y1.round();
        push_hud_rect(
            verts,
            bx0 - 1.0,
            by0 - 1.0,
            bx1 + 1.0,
            by1 + 1.0,
            0.040,
            [0.01, 0.015, 0.02, 0.98],
        );
        push_hud_rect(verts, bx0, by0, bx1, by1, 0.036, [0.10, 0.12, 0.14, 0.98]);
        let fill_w = ((bx1 - bx0) * ratio.clamp(0.0, 1.0)).round();
        if fill_w >= 1.0 {
            push_hud_rect(verts, bx0, by0, bx0 + fill_w, by1, 0.026, fill_col);
        }
    };

    let is_air_craft_viewmodel = cockpit_cat == Some(EntityCategory::Aircraft)
        || matches!(
            cockpit_label.unwrap_or("").trim(),
            "SHAD" | "ZEP" | "BEAG" | "ORCA" | "PDPLANE" | "DISK"
        );
    let viewmodel_cat = if is_air_craft_viewmodel {
        Some(EntityCategory::Aircraft)
    } else {
        cockpit_cat
    };
    let has_3d_viewmodel = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .is_some_and(|w| w.has_active_viewmodel());
    // Live docked spawner stock (`ORD cur/max`) for the piloted unit. The 1P
    // deck/rail viewmodel reads this instead of the shot timer, so a missile
    // disappears exactly when its slot empties and returns when it reloads.
    let spawner_ammo = cam_3d.fps_unit_id.and_then(|uid| {
        let rt = state.match_state.sim_runtime.presentation()?;
        let frame = state.match_state.sim_runtime.frame()?;
        frame
            .fps_hud_telemetry(uid, &rt.simulation, &rt.resources.rules)
            .ammo
    });
    // Non-combat units (MCV/engineer/spy/unarmed miner, deployed structure)
    // keep a clean 1P view: no weapon/tool/arm viewmodel at all.
    let combat_capable = cam_3d
        .fps_unit_id
        .is_none_or(|uid| camera_3d::fps_unit_has_combat_capability(state, uid));
    let using_unit_model_fp = cam_3d.fps_use_model_fp
        && (viewmodel_cat.is_some_and(|c| c != EntityCategory::Infantry)
            || cam_3d.fps_fp_eye_local.is_some());
    // Do not draw the generic human fallback over an animal POV.
    let animal_view = matches!(cam_3d.fps_unit_type_upper.as_str(),
        "COW" | "ALL" | "JOSH" | "CAML" | "POLARB" | "DNOA" | "DNOB");
    if let Some(cat) = viewmodel_cat
        && combat_capable && !animal_view
        && !cam_3d.fps_third_person
        && !has_3d_viewmodel
        && !using_unit_model_fp
        && !(ads_held && cam_3d.is_sniper_unit())
    {
        let unit_code = cockpit_label.unwrap_or("").trim();
        let team_rgb = cockpit_hp
            .map(|(_, rgb)| rgb)
            .unwrap_or([0.36, 0.88, 1.0]);
        let vet_is_vet = vet_rank == crate::sim::combat::veterancy::VeterancyRank::Veteran;
        let vet_is_elite = vet_rank == crate::sim::combat::veterancy::VeterancyRank::Elite;
        let moving = cam_3d.fps_was_moving_keys;
        let phase = now_secs as f32 * if moving { 9.5 } else { 2.0 };
        let bob_x = if moving { phase.cos() * 7.5 } else { phase.cos() * 1.2 };
        let bob_y = if moving { (phase * 2.0).sin().abs() * 6.5 } else { phase.sin() * 1.0 };
        let fire_pulse = shot_kick;
        let recoil_y = fire_pulse * 14.0;
        let recoil_x = fire_pulse * 9.0;
        let vx0 = viewport_rect[0] as f32;
        let vy0 = viewport_rect[1] as f32;
        let bot_y = vy0 + vp_h + 6.0;
        let hull_dark = [0.16, 0.18, 0.21, 1.0];
        let steel_mid = if vet_is_elite {
            [0.52, 0.42, 0.22, 1.0]
        } else if vet_is_vet {
            [0.44, 0.44, 0.36, 1.0]
        } else {
            [0.34, 0.37, 0.42, 1.0]
        };
        let steel_hi = if vet_is_elite {
            [0.86, 0.68, 0.26, 1.0]
        } else if vet_is_vet {
            [0.72, 0.68, 0.46, 1.0]
        } else {
            [0.54, 0.58, 0.64, 1.0]
        };
        let wood_col = [0.46, 0.26, 0.14, 1.0];
        let glove_col = [0.14, 0.14, 0.16, 1.0];
        let skin_col = [0.76, 0.58, 0.46, 1.0];
        let paint = [team_rgb[0] * 0.85, team_rgb[1] * 0.85, team_rgb[2] * 0.85, 1.0];
        let sleeve_col = [
            (team_rgb[0] * 0.52 + 0.14).min(1.0),
            (team_rgb[1] * 0.52 + 0.14).min(1.0),
            (team_rgb[2] * 0.52 + 0.14).min(1.0),
            1.0,
        ];

        match cat {
            EntityCategory::Unit => {
                // Armored lower turret hood / glacis shared foundation
                let is_mirage = matches!(unit_code, "MGTK");
                let is_prism = matches!(unit_code, "SREF");
                let is_miner = matches!(unit_code, "HARV" | "CMIN");
                let hood_col = if is_mirage {
                    [0.14, 0.24, 0.14, 1.0]
                } else if is_prism {
                    [0.24, 0.28, 0.36, 1.0]
                } else if is_miner {
                    [0.26, 0.22, 0.15, 1.0]
                } else {
                    hull_dark
                };
                push_hud_quad(
                    fx_solid_verts,
                    vx0 + vp_w * 0.10, bot_y - 38.0 + bob_y * 0.5, 0.10,
                    vx0 + vp_w * 0.90, bot_y - 38.0 + bob_y * 0.5, 0.10,
                    vx0 + vp_w * 0.96, bot_y + 4.0, 0.08,
                    vx0 + vp_w * 0.04, bot_y + 4.0, 0.08,
                    hood_col,
                );
                push_hud_quad(
                    fx_solid_verts,
                    vx0 + vp_w * 0.14, bot_y - 34.0 + bob_y * 0.5, 0.092,
                    vx0 + vp_w * 0.86, bot_y - 34.0 + bob_y * 0.5, 0.092,
                    vx0 + vp_w * 0.86, bot_y - 27.0 + bob_y * 0.5, 0.092,
                    vx0 + vp_w * 0.14, bot_y - 27.0 + bob_y * 0.5, 0.092,
                    paint,
                );

                match unit_code {
                    // Apocalypse Heavy Tank: twin side-by-side cannons + top-left AA rocket pod corner
                    "APOC" => {
                        for (dx_tip, dx_base) in [(-42.0_f32, -88.0_f32), (48.0_f32, 92.0_f32)] {
                            let tip_x = mid_x + dx_tip + bob_x * 0.4 + recoil_x * 0.45;
                            let tip_y = mid_y + vp_h * 0.13 + bob_y * 0.4 + recoil_y * 0.7;
                            let base_x = mid_x + dx_base + bob_x + recoil_x;
                            let base_y = bot_y + bob_y + recoil_y;
                            push_hud_quad(
                                fx_solid_verts,
                                tip_x - 9.0, tip_y, 0.18,
                                tip_x + 9.0, tip_y, 0.18,
                                base_x + 28.0, base_y, 0.085,
                                base_x - 28.0, base_y, 0.085,
                                steel_mid,
                            );
                            push_hud_quad(
                                fx_solid_verts,
                                tip_x - 3.5, tip_y, 0.175,
                                tip_x + 3.5, tip_y, 0.175,
                                base_x + 10.0, base_y, 0.082,
                                base_x - 10.0, base_y, 0.082,
                                steel_hi,
                            );
                            push_hud_quad(
                                fx_solid_verts,
                                tip_x - 12.0, tip_y - 6.0, 0.17,
                                tip_x + 12.0, tip_y - 6.0, 0.17,
                                tip_x + 13.0, tip_y + 9.0, 0.17,
                                tip_x - 13.0, tip_y + 9.0, 0.17,
                                hull_dark,
                            );
                            if fire_pulse > 0.32 {
                                push_hud_rect(
                                    fx_add_verts,
                                    tip_x - 22.0, tip_y - 22.0,
                                    tip_x + 22.0, tip_y + 16.0,
                                    0.080,
                                    [1.0, 0.65, 0.22, 0.88],
                                );
                            }
                        }
                        // Upper-left mammoth rocket pod edge
                        push_hud_quad(
                            fx_solid_verts,
                            vx0, bot_y - 125.0 + bob_y, 0.09,
                            vx0 + 78.0, bot_y - 110.0 + bob_y, 0.09,
                            vx0 + 68.0, bot_y - 36.0 + bob_y, 0.085,
                            vx0, bot_y - 30.0 + bob_y, 0.085,
                            steel_mid,
                        );
                    }
                    // Prism Tank: optical reflector collar + central glowing blue crystal emitter
                    "SREF" => {
                        let cx = mid_x + bob_x * 0.45 + recoil_x * 0.25;
                        let cy = mid_y + vp_h * 0.14 + bob_y * 0.45 + recoil_y * 0.35;
                        let bx = mid_x + bob_x;
                        let by = bot_y + bob_y;
                        push_hud_quad(
                            fx_solid_verts,
                            cx - 18.0, cy + 8.0, 0.17,
                            cx + 18.0, cy + 8.0, 0.17,
                            bx + 44.0, by, 0.085,
                            bx - 44.0, by, 0.085,
                            steel_hi,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            cx - 30.0, cy - 12.0, 0.16,
                            cx + 30.0, cy - 12.0, 0.16,
                            cx + 22.0, cy + 16.0, 0.16,
                            cx - 22.0, cy + 16.0, 0.16,
                            [0.20, 0.24, 0.30, 1.0],
                        );
                        push_hud_rect(
                            fx_add_verts,
                            cx - 14.0, cy - 10.0,
                            cx + 14.0, cy + 10.0,
                            0.080,
                            [0.32, 0.88, 1.0, 0.55 + fire_pulse * 0.45],
                        );
                    }
                    // Tesla Tank: twin copper coils + crackling electric arc
                    "TTNK" => {
                        let lx = mid_x - 62.0 + bob_x * 0.45;
                        let rx = mid_x + 62.0 + bob_x * 0.45;
                        let ty = mid_y + vp_h * 0.12 + bob_y * 0.45;
                        for sx in [lx, rx] {
                            push_hud_quad(
                                fx_solid_verts,
                                sx - 9.0, ty, 0.17,
                                sx + 9.0, ty, 0.17,
                                sx + 18.0, bot_y + bob_y, 0.085,
                                sx - 18.0, bot_y + bob_y, 0.085,
                                [0.64, 0.38, 0.18, 1.0],
                            );
                            push_hud_rect(
                                fx_solid_verts,
                                sx - 15.0, ty + 10.0,
                                sx + 15.0, ty + 18.0,
                                0.15,
                                steel_hi,
                            );
                        }
                        let arc_a = 0.45 + fire_pulse * 0.55;
                        push_hud_rect(
                            fx_add_verts,
                            lx + 8.0, ty - 2.0 + ((now_secs * 35.0).sin() as f32) * 3.0,
                            rx - 8.0, ty + 3.0 + ((now_secs * 35.0).sin() as f32) * 3.0,
                            0.080,
                            [0.35, 0.88, 1.0, arc_a],
                        );
                    }
                    // V3 Rocket Launcher: massive crimson-tipped V3 rocket rail on right side.
                    // The live rocket is shown while the docked spawner still has a
                    // round ready (not merely for a short post-shot timer), and the
                    // empty rail is drawn during reload so the viewmodel tracks stock.
                    "V3" => {
                        let rounds_ready = spawner_ammo
                            .map_or(!(0.0..1.35).contains(&shot_age), |(cur, _max, _)| cur > 0);
                        let rx = mid_x + 68.0 + bob_x * 0.4;
                        let ry = mid_y + vp_h * 0.04 + bob_y * 0.4;
                        if rounds_ready {
                            push_hud_quad(
                                fx_solid_verts,
                                rx, ry - 26.0, 0.17,
                                rx + 18.0, ry + 12.0, 0.16,
                                rx + 64.0, bot_y + bob_y, 0.085,
                                rx - 14.0, bot_y + bob_y, 0.085,
                                [0.74, 0.18, 0.14, 1.0],
                            );
                            push_hud_quad(
                                fx_solid_verts,
                                rx + 2.0, ry - 30.0, 0.17,
                                rx + 12.0, ry - 2.0, 0.165,
                                rx + 14.0, ry + 10.0, 0.16,
                                rx - 2.0, ry + 6.0, 0.16,
                                [1.0, 0.42, 0.24, 1.0],
                            );
                        } else {
                            // Empty launch rail / reloading cradle.
                            push_hud_quad(
                                fx_solid_verts,
                                rx, ry - 20.0, 0.17,
                                rx + 12.0, ry + 4.0, 0.16,
                                rx + 46.0, bot_y + bob_y, 0.085,
                                rx - 8.0, bot_y + bob_y, 0.085,
                                [0.20, 0.16, 0.17, 1.0],
                            );
                        }
                        push_hud_quad(
                            fx_solid_verts,
                            rx + 14.0, ry + 12.0, 0.15,
                            rx + 36.0, ry + 48.0, 0.13,
                            rx + 78.0, bot_y + bob_y, 0.082,
                            rx + 28.0, bot_y + bob_y, 0.082,
                            steel_mid,
                        );
                    }
                    // Dreadnought / Boomer missile deck: each tube tracks its live
                    // docked spawner slot (`ReadyDocked`) without camera recoil kick.
                    "DREAD" | "DRED" | "VLAD" | "BSUB" => {
                        let (cur, max) = spawner_ammo.map_or((0, 0), |(c, m, _)| {
                            (c.max(0), m.max(0))
                        });
                        let slot_ready_mask: Option<Vec<bool>> = cam_3d.fps_unit_id.and_then(|uid| {
                            let ent = state.match_state.sim_runtime.frame()?.object(uid)?;
                            let sm = ent.spawn_manager.as_ref()?;
                            let mask = sm.ready_mask();
                            Some(
                                (0..sm.total().min(8))
                                    .map(|idx| (mask & (1_u8 << idx)) != 0)
                                    .collect(),
                            )
                        });
                        let tubes = slot_ready_mask
                            .as_ref()
                            .map(|m| m.len() as i32)
                            .unwrap_or(max)
                            .clamp(2, 8);
                        let ready = cur.min(tubes);
                        let deck_y = mid_y + vp_h * 0.16 + bob_y * 0.35;
                        let x_step = 26.0;
                        let x_start = mid_x - (tubes as f32 - 1.0) * x_step * 0.5;
                        for tube in 0..tubes {
                            let px = x_start + tube as f32 * x_step + bob_x * 0.3;
                            let is_ready = slot_ready_mask
                                .as_ref()
                                .and_then(|m| m.get(tube as usize).copied())
                                .unwrap_or(tube < ready);
                            let tube_col = if is_ready {
                                [0.82, 0.24, 0.18, 1.0]
                            } else {
                                [0.15, 0.17, 0.21, 1.0]
                            };
                            push_hud_quad(
                                fx_solid_verts,
                                px - 5.0, deck_y - 34.0, 0.17,
                                px + 5.0, deck_y - 34.0, 0.17,
                                px + 7.0, deck_y + 10.0, 0.10,
                                px - 7.0, deck_y + 10.0, 0.10,
                                tube_col,
                            );
                            if is_ready {
                                push_hud_rect(
                                    fx_add_verts,
                                    px - 5.0, deck_y - 40.0,
                                    px + 5.0, deck_y - 34.0,
                                    0.090,
                                    [1.0, 0.45, 0.22, 0.80],
                                );
                            }
                        }
                    }
                    // IFV / Flak Track / Mirage: agile twin autocannon or slender masked barrel
                    "FV" | "HTK" if is_missile => {
                        for dx in [-14.0_f32, 16.0_f32] {
                            let tip_x = mid_x + 36.0 + dx + bob_x * 0.4 + recoil_x * 0.5;
                            let tip_y = mid_y + vp_h * 0.15 + bob_y * 0.4 + recoil_y * 0.6;
                            let bx = mid_x + vp_w * 0.16 + dx * 1.6 + bob_x + recoil_x;
                            push_hud_quad(
                                fx_solid_verts,
                                tip_x - 4.5, tip_y, 0.18,
                                tip_x + 4.5, tip_y, 0.18,
                                bx + 11.0, bot_y + bob_y + recoil_y, 0.085,
                                bx - 11.0, bot_y + bob_y + recoil_y, 0.085,
                                steel_mid,
                            );
                        }
                        if fire_pulse > 0.30 {
                            push_hud_rect(
                                fx_add_verts,
                                mid_x + 18.0, mid_y + vp_h * 0.11,
                                mid_x + 60.0, mid_y + vp_h * 0.20,
                                0.080,
                                [1.0, 0.80, 0.32, 0.85],
                            );
                        }
                    }
                    // Ore Miners: heavy front ore scoop forks + twin worklamps
                    "HARV" | "CMIN" => {
                        for side in [-1.0_f32, 1.0_f32] {
                            let fx = mid_x + side * 120.0 + bob_x * 0.6;
                            push_hud_quad(
                                fx_solid_verts,
                                fx - 16.0, bot_y - 78.0 + bob_y, 0.13,
                                fx + 16.0, bot_y - 78.0 + bob_y, 0.13,
                                fx + 28.0, bot_y - 26.0, 0.09,
                                fx - 28.0, bot_y - 26.0, 0.09,
                                [0.76, 0.56, 0.14, 1.0],
                            );
                            push_hud_rect(
                                fx_add_verts,
                                fx - 10.0, bot_y - 68.0 + bob_y,
                                fx + 10.0, bot_y - 54.0 + bob_y,
                                0.080,
                                [1.0, 0.86, 0.35, 0.72],
                            );
                        }
                    }
                    // Standard MBTs (Rhino HTNK / Grizzly MTNK / Lasher LTNK / Mirage MGTK): main gun + coaxial MG
                    _ => {
                        let base_x = mid_x + vp_w * 0.16 + bob_x + recoil_x;
                        let base_y = bot_y + bob_y + recoil_y;
                        let tip_x = mid_x + 34.0 + bob_x * 0.4 + recoil_x * 0.45;
                        let tip_y = mid_y + vp_h * 0.14 + bob_y * 0.4 + recoil_y * 0.6;
                        let barrel_col = if is_mirage { [0.22, 0.34, 0.22, 1.0] } else { steel_mid };
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 10.0, tip_y, 0.18,
                            tip_x + 10.0, tip_y, 0.18,
                            base_x + 32.0, base_y, 0.085,
                            base_x - 32.0, base_y, 0.085,
                            barrel_col,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 4.0, tip_y, 0.175,
                            tip_x + 4.0, tip_y, 0.175,
                            base_x + 12.0, base_y, 0.082,
                            base_x - 12.0, base_y, 0.082,
                            steel_hi,
                        );
                        // Coaxial secondary machine gun beside main tube
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 24.0, tip_y + 18.0, 0.17,
                            tip_x - 18.0, tip_y + 18.0, 0.17,
                            base_x - 38.0, base_y, 0.085,
                            base_x - 46.0, base_y, 0.085,
                            hull_dark,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 13.0, tip_y - 6.0, 0.17,
                            tip_x + 13.0, tip_y - 6.0, 0.17,
                            tip_x + 14.0, tip_y + 10.0, 0.17,
                            tip_x - 14.0, tip_y + 10.0, 0.17,
                            hull_dark,
                        );
                        if fire_pulse > 0.35 {
                            push_hud_rect(
                                fx_add_verts,
                                tip_x - 22.0, tip_y - 22.0,
                                tip_x + 22.0, tip_y + 16.0,
                                0.080,
                                [1.0, 0.78, 0.25, 0.85],
                            );
                        }
                    }
                }
            }
            EntityCategory::Infantry => {
                let glove_hi = [0.23, 0.24, 0.28, 1.0];
                let glove_sh = [0.09, 0.10, 0.12, 1.0];
                let sleeve_sh = [sleeve_col[0] * 0.65, sleeve_col[1] * 0.65, sleeve_col[2] * 0.65, 1.0];
                let skin_sh = [skin_col[0] * 0.72, skin_col[1] * 0.68, skin_col[2] * 0.66, 1.0];

                match unit_code {
                    // Tanya: Dual chrome pistols + multi-segmented articulated tactical gloves
                    "TANY" => {
                        let alt_r = if fire_pulse > 0.08 && (now_secs * 10.0) as i32 % 2 == 0 { 1.0 } else { 0.4 };
                        let alt_l = if fire_pulse > 0.08 { 1.4 - alt_r } else { 0.0 };
                        for (side, kick) in [(-1.0_f32, fire_pulse * alt_l), (1.0_f32, fire_pulse * alt_r)] {
                            let gx = mid_x + side * (vp_w * 0.21) + bob_x + side * kick * 7.0;
                            let gy = mid_y + vp_h * 0.15 + bob_y + kick * 13.0;
                            // Shaded forearm + sleeve cuff
                            push_hud_quad(
                                fx_solid_verts,
                                gx - 17.0, gy + 30.0, 0.145,
                                gx + 17.0, gy + 30.0, 0.145,
                                gx + side * 48.0 + 30.0, bot_y, 0.08,
                                gx + side * 48.0 - 30.0, bot_y, 0.08,
                                sleeve_col,
                            );
                            push_hud_quad(
                                fx_solid_verts,
                                gx - 18.0, gy + 24.0, 0.138,
                                gx + 18.0, gy + 24.0, 0.138,
                                gx + 20.0, gy + 38.0, 0.135,
                                gx - 20.0, gy + 38.0, 0.135,
                                glove_sh,
                            );
                            // Articulated palm + 3 curled knuckle bands + inner thumb
                            push_hud_quad(
                                fx_solid_verts,
                                gx - 15.0, gy + 4.0, 0.115,
                                gx + 15.0, gy + 4.0, 0.115,
                                gx + 17.0, gy + 30.0, 0.115,
                                gx - 17.0, gy + 30.0, 0.115,
                                glove_col,
                            );
                            for fi in 0..3 {
                                let fy = gy + 6.0 + fi as f32 * 6.5;
                                push_hud_rect(fx_solid_verts, gx - 14.0, fy, gx + 14.0, fy + 4.5, 0.110, glove_hi);
                            }
                            push_hud_rect(
                                fx_solid_verts,
                                gx - side * 14.0 - 4.0, gy - 4.0,
                                gx - side * 14.0 + 4.0, gy + 14.0,
                                0.108,
                                glove_hi,
                            );
                            // Beveled chrome pistol slide + ejection port + rear iron sights
                            push_hud_quad(
                                fx_solid_verts,
                                gx - 8.5, gy - 32.0 + kick * 8.0, 0.16,
                                gx + 8.5, gy - 32.0 + kick * 8.0, 0.16,
                                gx + 12.0, gy + 12.0 + kick * 6.0, 0.125,
                                gx - 12.0, gy + 12.0 + kick * 6.0, 0.125,
                                steel_mid,
                            );
                            push_hud_quad(
                                fx_solid_verts,
                                gx - 4.5, gy - 32.0 + kick * 8.0, 0.155,
                                gx + 4.5, gy - 32.0 + kick * 8.0, 0.155,
                                gx + 6.5, gy + 10.0 + kick * 6.0, 0.122,
                                gx - 6.5, gy + 10.0 + kick * 6.0, 0.122,
                                steel_hi,
                            );
                            push_hud_rect(fx_solid_verts, gx - 5.0, gy + 4.0, gx - 1.5, gy + 9.0, 0.118, hull_dark);
                            push_hud_rect(fx_solid_verts, gx + 1.5, gy + 4.0, gx + 5.0, gy + 9.0, 0.118, hull_dark);
                            if kick > 0.28 {
                                push_hud_rect(fx_add_verts, gx - 16.0, gy - 44.0, gx + 16.0, gy - 16.0, 0.080, [1.0, 0.86, 0.36, 0.90]);
                            }
                        }
                    }
                    // Yuri / Yuri Prime / Initiate / Psi-Corp: Articulated psionic palms & fingers + glowing energy orbs
                    "YURI" | "YURIPR" | "INIT" | "PTROOP" => {
                        let psi_col = [0.90, 0.28, 1.0, 0.65 + fire_pulse * 0.35];
                        for side in [-1.0_f32, 1.0_f32] {
                            let hx = mid_x + side * 124.0 + bob_x - side * fire_pulse * 26.0;
                            let hy = mid_y + vp_h * 0.16 + bob_y - fire_pulse * 18.0;
                            // Sleeve + gold/purple cuff trim
                            push_hud_quad(
                                fx_solid_verts,
                                hx - 18.0, hy + 20.0, 0.145,
                                hx + 18.0, hy + 20.0, 0.145,
                                hx + side * 56.0 + 28.0, bot_y, 0.08,
                                hx + side * 56.0 - 28.0, bot_y, 0.08,
                                [0.34, 0.12, 0.36, 1.0],
                            );
                            push_hud_rect(fx_solid_verts, hx - 20.0, hy + 16.0, hx + 20.0, hy + 26.0, 0.135, [0.76, 0.60, 0.24, 1.0]);
                            // Palm base + inner palm shading
                            push_hud_quad(
                                fx_solid_verts,
                                hx - 18.0, hy - 14.0, 0.125,
                                hx + 18.0, hy - 14.0, 0.125,
                                hx + 16.0, hy + 18.0, 0.125,
                                hx - 16.0, hy + 18.0, 0.125,
                                skin_sh,
                            );
                            push_hud_rect(fx_solid_verts, hx - 14.0, hy - 10.0, hx + 14.0, hy + 14.0, 0.120, skin_col);
                            // 4 splayed segmented fingers + inward thumb
                            for fi in 0..4 {
                                let fx = hx - 14.0 + fi as f32 * 8.5;
                                let bend = (fi as f32 - 1.5) * 2.2;
                                push_hud_quad(
                                    fx_solid_verts,
                                    fx + bend, hy - 36.0, 0.12,
                                    fx + 5.5 + bend, hy - 36.0, 0.12,
                                    fx + 6.0, hy - 12.0, 0.12,
                                    fx, hy - 12.0, 0.12,
                                    skin_col,
                                );
                                push_hud_rect(fx_solid_verts, fx + bend * 0.5, hy - 25.0, fx + 5.5 + bend * 0.5, hy - 23.0, 0.115, skin_sh);
                            }
                            push_hud_quad(
                                fx_solid_verts,
                                hx - side * 24.0, hy - 18.0, 0.12,
                                hx - side * 16.0, hy - 18.0, 0.12,
                                hx - side * 12.0, hy + 6.0, 0.12,
                                hx - side * 19.0, hy + 6.0, 0.12,
                                skin_col,
                            );
                            // Orbiting psionic energy ring
                            push_hud_rect(fx_add_verts, hx - 26.0, hy - 30.0, hx + 26.0, hy + 6.0, 0.080, psi_col);
                            push_hud_rect(fx_add_verts, hx - 12.0, hy - 20.0, hx + 12.0, hy - 4.0, 0.075, [1.0, 0.85, 1.0, 0.92]);
                        }
                    }
                    // Tesla Trooper: heavy segmented armored gauntlets + twin copper prongs + electric arc
                    "SHK" | "TESLA" => {
                        let base_x = mid_x + vp_w * 0.22 + bob_x + recoil_x;
                        let base_y = bot_y + bob_y + recoil_y;
                        let tip_x = mid_x + 42.0 + bob_x * 0.4 + recoil_x * 0.4;
                        let tip_y = mid_y + vp_h * 0.12 + bob_y * 0.4 + recoil_y * 0.5;
                        // Left articulated support arm + rubberized armored fingers
                        push_hud_quad(
                            fx_solid_verts,
                            mid_x - 98.0 + bob_x, bot_y - 124.0 + bob_y, 0.12,
                            mid_x - 42.0 + bob_x, bot_y - 124.0 + bob_y, 0.12,
                            mid_x - 24.0 + bob_x, bot_y, 0.08,
                            mid_x - 144.0 + bob_x, bot_y, 0.08,
                            [0.24, 0.28, 0.34, 1.0],
                        );
                        for ki in 0..4 {
                            let kx = mid_x - 94.0 + ki as f32 * 12.0 + bob_x;
                            push_hud_rect(fx_solid_verts, kx, bot_y - 134.0 + bob_y, kx + 9.0, bot_y - 118.0 + bob_y, 0.115, [0.42, 0.46, 0.52, 1.0]);
                        }
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 16.0, tip_y + 12.0, 0.16,
                            tip_x + 18.0, tip_y + 12.0, 0.16,
                            base_x + 36.0, base_y, 0.082,
                            base_x - 32.0, base_y, 0.082,
                            hull_dark,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 8.0, tip_y + 12.0, 0.155,
                            tip_x + 8.0, tip_y + 12.0, 0.155,
                            base_x + 14.0, base_y, 0.080,
                            base_x - 14.0, base_y, 0.080,
                            steel_mid,
                        );
                        for dx in [-11.0_f32, 11.0_f32] {
                            push_hud_rect(fx_solid_verts, tip_x + dx - 4.5, tip_y - 18.0, tip_x + dx + 4.5, tip_y + 14.0, 0.15, [0.76, 0.46, 0.20, 1.0]);
                            push_hud_rect(fx_solid_verts, tip_x + dx - 6.5, tip_y - 6.0, tip_x + dx + 6.5, tip_y - 1.0, 0.145, steel_hi);
                        }
                        push_hud_rect(
                            fx_add_verts,
                            tip_x - 12.0, tip_y - 16.0,
                            tip_x + 12.0, tip_y - 9.0,
                            0.080,
                            [0.32, 0.92, 1.0, 0.55 + fire_pulse * 0.45],
                        );
                    }
                    // Desolator: hazmat segmented gauntlets + bulky radiation barrel + glowing canister
                    "DESO" => {
                        let base_x = mid_x + vp_w * 0.24 + bob_x + recoil_x;
                        let base_y = bot_y + bob_y + recoil_y;
                        let tip_x = mid_x + 48.0 + bob_x * 0.4 + recoil_x * 0.5;
                        let tip_y = mid_y + vp_h * 0.14 + bob_y * 0.4 + recoil_y * 0.6;
                        let haz_col = [0.46, 0.52, 0.16, 1.0];
                        let haz_hi = [0.62, 0.68, 0.22, 1.0];
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 30.0, tip_y + 42.0, 0.125,
                            tip_x - 2.0, tip_y + 42.0, 0.125,
                            mid_x - 32.0 + bob_x, bot_y, 0.08,
                            mid_x - 96.0 + bob_x, bot_y, 0.08,
                            haz_col,
                        );
                        for fi in 0..4 {
                            let fy = tip_y + 26.0 + fi as f32 * 5.0;
                            push_hud_rect(fx_solid_verts, tip_x - 24.0, fy, tip_x - 4.0, fy + 3.5, 0.115, haz_hi);
                        }
                        push_hud_rect(fx_solid_verts, base_x - 48.0, base_y - 68.0, base_x + 14.0, base_y, 0.09, haz_col);
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 15.0, tip_y, 0.16,
                            tip_x + 15.0, tip_y, 0.16,
                            base_x + 38.0, base_y, 0.082,
                            base_x - 28.0, base_y, 0.082,
                            [0.24, 0.28, 0.20, 1.0],
                        );
                        push_hud_rect(fx_add_verts, tip_x - 10.0, tip_y + 12.0, tip_x + 10.0, tip_y + 44.0, 0.080, [0.35, 1.0, 0.22, 0.72 + fire_pulse * 0.28]);
                    }
                    // Navy SEAL / Chrono Commando: detailed knife-grip left hand + suppressed MP5 right hand
                    "GHOST" | "CCOMAND" => {
                        let kx = mid_x - 135.0 + bob_x - fire_pulse * 8.0;
                        let ky = mid_y + vp_h * 0.20 + bob_y;
                        push_hud_quad(
                            fx_solid_verts,
                            kx - 16.0, ky + 12.0, 0.125,
                            kx + 18.0, ky + 12.0, 0.125,
                            kx + 10.0, bot_y, 0.08,
                            kx - 48.0, bot_y, 0.08,
                            sleeve_col,
                        );
                        push_hud_rect(fx_solid_verts, kx - 15.0, ky - 2.0, kx + 18.0, ky + 22.0, 0.118, glove_col);
                        for ki in 0..4 {
                            let ky_f = ky + ki as f32 * 5.0;
                            push_hud_rect(fx_solid_verts, kx + 4.0, ky_f, kx + 18.0, ky_f + 3.5, 0.112, glove_hi);
                        }
                        push_hud_quad(
                            fx_solid_verts,
                            kx + 6.0, ky - 46.0, 0.14,
                            kx + 24.0, ky - 22.0, 0.14,
                            kx + 12.0, ky + 14.0, 0.13,
                            kx - 1.0, ky + 14.0, 0.13,
                            steel_hi,
                        );
                        // Suppressed MP5 + trigger hand
                        let base_x = mid_x + vp_w * 0.24 + bob_x + recoil_x;
                        let base_y = bot_y + bob_y + recoil_y;
                        let tip_x = mid_x + (if ads_held { 14.0 } else { 40.0 }) + bob_x * 0.4 + recoil_x * 0.5;
                        let tip_y = mid_y + (if ads_held { 32.0 } else { vp_h * 0.11 }) + bob_y * 0.4 + recoil_y * 0.6;
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 6.0, tip_y, 0.18,
                            tip_x + 6.0, tip_y, 0.18,
                            tip_x + 11.0, tip_y + 34.0, 0.16,
                            tip_x - 9.0, tip_y + 34.0, 0.16,
                            hull_dark,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 10.0, tip_y + 34.0, 0.16,
                            tip_x + 12.0, tip_y + 34.0, 0.16,
                            base_x + 26.0, base_y, 0.084,
                            base_x - 24.0, base_y, 0.084,
                            steel_mid,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            base_x - 18.0, base_y - 58.0, 0.082,
                            base_x + 22.0, base_y - 58.0, 0.082,
                            base_x + 58.0, bot_y, 0.076,
                            base_x + 4.0, bot_y, 0.076,
                            sleeve_col,
                        );
                        push_hud_rect(fx_solid_verts, base_x - 20.0, base_y - 70.0, base_x + 18.0, base_y - 42.0, 0.074, glove_col);
                        for ki in 0..3 {
                            let fy = base_y - 66.0 + ki as f32 * 6.0;
                            push_hud_rect(fx_solid_verts, base_x - 22.0, fy, base_x - 4.0, fy + 4.0, 0.072, glove_hi);
                        }
                        if fire_pulse > 0.35 {
                            push_hud_rect(fx_add_verts, tip_x - 12.0, tip_y - 12.0, tip_x + 12.0, tip_y + 8.0, 0.080, [1.0, 0.80, 0.32, 0.78]);
                        }
                    }
                    // Brute / Guard Dog: articulated knuckles/paws with shading
                    "BRUTE" | "DOG" | "ADOG" | "YDOG" | "YADOG" => {
                        let is_dog = matches!(unit_code, "DOG" | "ADOG" | "YDOG" | "YADOG");
                        let paw_col = if is_dog { [0.42, 0.28, 0.16, 1.0] } else { [0.58, 0.45, 0.36, 1.0] };
                        let paw_hi = if is_dog { [0.54, 0.38, 0.24, 1.0] } else { [0.70, 0.56, 0.46, 1.0] };
                        for side in [-1.0_f32, 1.0_f32] {
                            let fx = mid_x + side * 122.0 + bob_x - side * fire_pulse * 34.0;
                            let fy = mid_y + vp_h * 0.24 + bob_y - fire_pulse * 28.0;
                            push_hud_quad(
                                fx_solid_verts,
                                fx - 26.0, fy + 10.0, 0.13,
                                fx + 26.0, fy + 10.0, 0.13,
                                fx + side * 44.0 + 32.0, bot_y, 0.08,
                                fx + side * 44.0 - 32.0, bot_y, 0.08,
                                paw_col,
                            );
                            for ki in 0..4 {
                                let kx = fx - 20.0 + ki as f32 * 11.0;
                                push_hud_rect(fx_solid_verts, kx, fy - 4.0, kx + 8.5, fy + 14.0, 0.12, paw_hi);
                            }
                        }
                    }
                    // Crazy Ivan: red dynamite bundle + detonator with gloved finger grips
                    "IVAN" | "CIVAN" => {
                        let hx = mid_x + 95.0 + bob_x + recoil_x;
                        let hy = mid_y + vp_h * 0.15 + bob_y + recoil_y;
                        push_hud_rect(fx_solid_verts, hx - 18.0, hy + 18.0, hx + 20.0, bot_y, 0.10, glove_col);
                        for ki in 0..3 {
                            push_hud_rect(fx_solid_verts, hx - 16.0, hy + 2.0 + ki as f32 * 7.0, hx + 6.0, hy + 7.0 + ki as f32 * 7.0, 0.095, glove_hi);
                        }
                        push_hud_rect(fx_solid_verts, hx - 14.0, hy - 22.0, hx + 14.0, hy + 22.0, 0.13, [0.85, 0.16, 0.14, 1.0]);
                        push_hud_rect(fx_add_verts, hx - 4.0, hy - 34.0, hx + 6.0, hy - 22.0, 0.080, [1.0, 0.85, 0.25, 0.95]);
                        let lx = mid_x - 110.0 + bob_x;
                        push_hud_rect(fx_solid_verts, lx - 22.0, bot_y - 76.0 + bob_y, lx + 22.0, bot_y, 0.10, steel_mid);
                        push_hud_rect(fx_solid_verts, lx - 8.0, bot_y - 98.0 + bob_y, lx + 8.0, bot_y - 76.0 + bob_y, 0.11, wood_col);
                    }
                    // Engineer: silver heavy wrench + yellow safety glove with finger ridges
                    "ENGINEER" | "SENGINEER" | "YENGINEER" | "SLAV" => {
                        let hx = mid_x + 96.0 + bob_x + recoil_x;
                        let hy = mid_y + vp_h * 0.16 + bob_y + recoil_y;
                        push_hud_rect(fx_solid_verts, hx - 18.0, hy + 10.0, hx + 20.0, bot_y, 0.09, [0.88, 0.72, 0.16, 1.0]);
                        for ki in 0..4 {
                            push_hud_rect(fx_solid_verts, hx - 16.0, hy + 6.0 + ki as f32 * 6.5, hx + 8.0, hy + 11.0 + ki as f32 * 6.5, 0.085, [0.98, 0.84, 0.30, 1.0]);
                        }
                        push_hud_quad(
                            fx_solid_verts,
                            hx - 18.0, hy - 32.0, 0.14,
                            hx + 18.0, hy - 32.0, 0.14,
                            hx + 10.0, bot_y, 0.11,
                            hx - 10.0, bot_y, 0.11,
                            steel_hi,
                        );
                    }
                    // Sniper / Virus / Boris / Chrono Legionnaire / E1 / E2 / others: articulated shaded hands + detailed rifle
                    _ => {
                        let is_sniper = matches!(unit_code, "SNIPE" | "VIRUS");
                        let is_soviet_wood = matches!(unit_code, "E2" | "FLAKT" | "BORIS");
                        let is_chrono = matches!(unit_code, "CLEG");
                        let ads_t = if ads_held { 1.0_f32 } else { 0.0_f32 };
                        let base_x = mid_x + vp_w * (0.23 - ads_t * 0.12) + bob_x * (1.0 - ads_t * 0.65) + recoil_x;
                        let base_y = bot_y + bob_y * (1.0 - ads_t * 0.6) + recoil_y;
                        let tip_x = mid_x + (if ads_held { 8.0 } else { 44.0 }) + bob_x * 0.35 + recoil_x * 0.45;
                        let tip_y = mid_y + (if ads_held { 28.0 } else { vp_h * 0.11 }) + bob_y * 0.35 + recoil_y * 0.55;
                        let stock_col = if is_soviet_wood {
                            wood_col
                        } else if is_chrono {
                            [0.74, 0.80, 0.88, 1.0]
                        } else {
                            hull_dark
                        };

                        // Left sleeve (two-tone shaded forearm) + wrist cuff + articulated support hand gripping handguard
                        let l_hand_x = tip_x - 8.0 + (base_x - tip_x) * 0.28;
                        let l_hand_y = tip_y + 22.0 + (base_y - tip_y) * 0.16;
                        push_hud_quad(
                            fx_solid_verts,
                            l_hand_x - 16.0, l_hand_y + 12.0, 0.135,
                            l_hand_x + 12.0, l_hand_y + 12.0, 0.135,
                            mid_x - 32.0 + bob_x, bot_y, 0.08,
                            mid_x - 98.0 + bob_x, bot_y, 0.08,
                            sleeve_col,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            l_hand_x - 16.0, l_hand_y + 12.0, 0.132,
                            l_hand_x - 4.0, l_hand_y + 12.0, 0.132,
                            mid_x - 74.0 + bob_x, bot_y, 0.078,
                            mid_x - 98.0 + bob_x, bot_y, 0.078,
                            sleeve_sh,
                        );
                        // Tactical glove cuff + palm under handguard
                        push_hud_quad(
                            fx_solid_verts,
                            l_hand_x - 17.0, l_hand_y - 2.0, 0.125,
                            l_hand_x + 14.0, l_hand_y - 2.0, 0.125,
                            l_hand_x + 14.0, l_hand_y + 20.0, 0.125,
                            l_hand_x - 19.0, l_hand_y + 20.0, 0.125,
                            glove_col,
                        );
                        // 4 wrapped fingers & top thumb gripping along barrel side
                        for fi in 0..4 {
                            let fx = l_hand_x - 12.0 + fi as f32 * 6.5;
                            push_hud_rect(fx_solid_verts, fx, l_hand_y - 9.0, fx + 4.8, l_hand_y + 5.0, 0.118, glove_hi);
                        }
                        push_hud_quad(
                            fx_solid_verts,
                            l_hand_x + 6.0, l_hand_y - 14.0, 0.112,
                            l_hand_x + 18.0, l_hand_y - 10.0, 0.112,
                            l_hand_x + 15.0, l_hand_y + 6.0, 0.112,
                            l_hand_x + 4.0, l_hand_y + 6.0, 0.112,
                            glove_hi,
                        );

                        // Right forearm + shaded trigger glove + curved pistol grip + index finger on trigger
                        push_hud_quad(
                            fx_solid_verts,
                            base_x - 16.0, base_y - 54.0, 0.086,
                            base_x + 26.0, base_y - 54.0, 0.086,
                            base_x + 68.0, bot_y, 0.076,
                            base_x + 6.0, bot_y, 0.076,
                            sleeve_col,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            base_x + 6.0, base_y - 54.0, 0.084,
                            base_x + 26.0, base_y - 54.0, 0.084,
                            base_x + 68.0, bot_y, 0.074,
                            base_x + 40.0, bot_y, 0.074,
                            sleeve_sh,
                        );
                        push_hud_rect(fx_solid_verts, base_x - 20.0, base_y - 72.0, base_x + 20.0, base_y - 40.0, 0.072, glove_col);
                        for ki in 0..3 {
                            let ky = base_y - 68.0 + ki as f32 * 7.0;
                            push_hud_rect(fx_solid_verts, base_x - 24.0, ky, base_x - 6.0, ky + 4.5, 0.070, glove_hi);
                        }
                        // Trigger finger reaching forward
                        push_hud_quad(
                            fx_solid_verts,
                            base_x - 32.0, base_y - 84.0, 0.068,
                            base_x - 16.0, base_y - 80.0, 0.068,
                            base_x - 12.0, base_y - 68.0, 0.068,
                            base_x - 28.0, base_y - 70.0, 0.068,
                            glove_hi,
                        );

                        // Receiver lower shadow body + upper beveled metallic rail
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 10.0, tip_y + 18.0, 0.16,
                            tip_x + 15.0, tip_y + 18.0, 0.16,
                            base_x + 32.0, base_y, 0.084,
                            base_x - 26.0, base_y, 0.084,
                            stock_col,
                        );
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 3.5, tip_y + 16.0, 0.152,
                            tip_x + 6.5, tip_y + 16.0, 0.152,
                            base_x + 10.0, base_y - 6.0, 0.082,
                            base_x - 12.0, base_y - 6.0, 0.082,
                            steel_hi,
                        );
                        // Recoiling bolt / charging handle stub
                        push_hud_rect(
                            fx_solid_verts,
                            tip_x + 8.0 + recoil_x * 0.4, tip_y + 42.0 + recoil_y * 0.5,
                            tip_x + 17.0 + recoil_x * 0.4, tip_y + 52.0 + recoil_y * 0.5,
                            0.140,
                            steel_mid,
                        );
                        // Magazine jutting below receiver
                        push_hud_quad(
                            fx_solid_verts,
                            l_hand_x + 18.0, l_hand_y + 16.0, 0.158,
                            l_hand_x + 34.0, l_hand_y + 16.0, 0.158,
                            l_hand_x + 26.0, l_hand_y + 58.0, 0.158,
                            l_hand_x + 8.0, l_hand_y + 58.0, 0.158,
                            hull_dark,
                        );
                        // Upper barrel + front sight post
                        push_hud_quad(
                            fx_solid_verts,
                            tip_x - 5.0, tip_y, 0.18,
                            tip_x + 5.0, tip_y, 0.18,
                            tip_x + 11.0, tip_y + 28.0, 0.15,
                            tip_x - 9.0, tip_y + 28.0, 0.15,
                            steel_mid,
                        );
                        push_hud_rect(fx_solid_verts, tip_x - 1.5, tip_y - 6.0, tip_x + 1.5, tip_y + 2.0, 0.175, hull_dark);

                        // Sniper top scope / Chrono blue core / Faction handguard strip
                        if is_sniper {
                            push_hud_quad(
                                fx_solid_verts,
                                tip_x - 11.0, tip_y - 8.0, 0.145,
                                tip_x + 9.0, tip_y - 8.0, 0.145,
                                base_x + 4.0, base_y - 48.0, 0.11,
                                base_x - 18.0, base_y - 48.0, 0.11,
                                hull_dark,
                            );
                            push_hud_rect(fx_add_verts, tip_x - 7.0, tip_y - 6.0, tip_x + 5.0, tip_y + 4.0, 0.080, [0.25, 0.85, 0.72, 0.65]);
                        } else if is_chrono {
                            push_hud_rect(
                                fx_add_verts,
                                tip_x - 6.0, tip_y + 14.0,
                                tip_x + 6.0, tip_y + 42.0,
                                0.080,
                                [0.30, 0.90, 1.0, 0.85],
                            );
                        } else {
                            push_hud_quad(
                                fx_solid_verts,
                                tip_x - 2.0, tip_y + 14.0, 0.145,
                                tip_x + 10.0, tip_y + 14.0, 0.145,
                                base_x + 14.0, base_y - 10.0, 0.080,
                                base_x - 10.0, base_y - 10.0, 0.080,
                                paint,
                            );
                        }
                        if fire_pulse > 0.30 {
                            let flash_col = if is_chrono {
                                [0.35, 0.92, 1.0, 0.90]
                            } else {
                                [1.0, 0.84, 0.38, 0.88]
                            };
                            push_hud_rect(fx_add_verts, tip_x - 18.0, tip_y - 5.0, tip_x + 18.0, tip_y + 3.0, 0.080, flash_col);
                            push_hud_rect(fx_add_verts, tip_x - 4.0, tip_y - 19.0, tip_x + 4.0, tip_y + 17.0, 0.080, flash_col);
                        }
                    }
                }
            }
            EntityCategory::Aircraft => {
                // Fighter canopy struts or Kirov gondola brass crossbars
                let strut_col = if unit_code == "ZEP" {
                    [0.42, 0.28, 0.14, 1.0]
                } else {
                    hull_dark
                };
                push_hud_quad(
                    fx_solid_verts,
                    vx0 + vp_w * 0.16, vy0, 0.12,
                    vx0 + vp_w * 0.18, vy0, 0.12,
                    vx0 + vp_w * 0.08, bot_y, 0.09,
                    vx0 + vp_w * 0.05, bot_y, 0.09,
                    strut_col,
                );
                push_hud_quad(
                    fx_solid_verts,
                    vx0 + vp_w * 0.82, vy0, 0.12,
                    vx0 + vp_w * 0.84, vy0, 0.12,
                    vx0 + vp_w * 0.95, bot_y, 0.09,
                    vx0 + vp_w * 0.92, bot_y, 0.09,
                    strut_col,
                );
                // Underwing cannon/missile pod silhouettes at bottom left/right
                for sx in [vx0 + vp_w * 0.18, vx0 + vp_w * 0.82] {
                    push_hud_quad(
                        fx_solid_verts,
                        sx - 10.0, bot_y - 68.0 + bob_y, 0.12,
                        sx + 10.0, bot_y - 68.0 + bob_y, 0.12,
                        sx + 20.0, bot_y, 0.09,
                        sx - 20.0, bot_y, 0.09,
                        steel_mid,
                    );
                }
            }
            _ => {}
        }
    }

    // Softened Player Damage Vignette + Directional Hit Arcs toward attacking directions
    let dmg_rem = (cam_3d.fps_damage_flash_until_secs - now_secs) as f32;
    if dmg_rem > 0.0 {
        let da = (dmg_rem / 0.24).clamp(0.0, 1.0);
        let vx0 = viewport_rect[0] as f32;
        let vy0 = viewport_rect[1] as f32;
        let vx1 = vx0 + vp_w;
        let vy1 = vy0 + vp_h;
        let outer = [0.85, 0.08, 0.08, 0.20 * da];
        let inner = [0.75, 0.05, 0.05, 0.07 * da];
        let edge = 20.0_f32;
        let edge2 = 42.0_f32;
        push_hud_rect(fx_add_verts, vx0, vy0, vx1, vy0 + edge, 0.014, outer);
        push_hud_rect(fx_add_verts, vx0, vy1 - edge, vx1, vy1, 0.014, outer);
        push_hud_rect(fx_add_verts, vx0, vy0 + edge, vx0 + edge, vy1 - edge, 0.014, outer);
        push_hud_rect(fx_add_verts, vx1 - edge, vy0 + edge, vx1, vy1 - edge, 0.014, outer);
        push_hud_rect(fx_add_verts, vx0 + edge, vy0 + edge, vx1 - edge, vy0 + edge2, 0.015, inner);
        push_hud_rect(fx_add_verts, vx0 + edge, vy1 - edge2, vx1 - edge, vy1 - edge, 0.015, inner);
    }

    // Directional hit indicator arcs showing where incoming enemy fire struck from
    if !cam_3d.fps_damage_indicators.is_empty() {
        let cam_fwd_xz = cam_3d.flat_forward();
        let cam_right_xz = cam_3d.flat_right();
        let r_in = 90.0_f32;
        let r_out = 104.0_f32;
        let half_ang = 0.26_f32;
        for &(dir, expires, _dmg) in &cam_3d.fps_damage_indicators {
            let rem = (expires - now_secs) as f32;
            if rem <= 0.0 {
                continue;
            }
            let alpha = (rem / 1.15).clamp(0.0, 1.0) * 0.85;
            let rel_x = dir.dot(cam_right_xz);
            let rel_fwd = dir.dot(cam_fwd_xz);
            // Screen coordinates: +sx = right (+rel_x), +sy = down (-rel_fwd)
            let ang = (-rel_fwd).atan2(rel_x);
            let col = [1.0, 0.20, 0.14, alpha];
            let segs = 3;
            for s in 0..segs {
                let t0 = -half_ang + (2.0 * half_ang) * (s as f32 / segs as f32);
                let t1 = -half_ang + (2.0 * half_ang) * ((s + 1) as f32 / segs as f32);
                let a0 = ang + t0;
                let a1 = ang + t1;
                push_hud_quad(
                    fx_add_verts,
                    mid_x + a0.cos() * r_in, mid_y + a0.sin() * r_in, 0.011,
                    mid_x + a0.cos() * r_out, mid_y + a0.sin() * r_out, 0.011,
                    mid_x + a1.cos() * r_out, mid_y + a1.sin() * r_out, 0.011,
                    mid_x + a1.cos() * r_in, mid_y + a1.sin() * r_in, 0.011,
                    col,
                );
            }
        }
    }

    // Clean unit-archetype dynamic reticle
    let effective_ret_col = if is_melee && !melee_in_range && aim_is_enemy.is_none() {
        [0.55, 0.60, 0.64, 0.58]
    } else if is_kirov {
        [1.0, 0.72, 0.22, 0.92]
    } else {
        ret_col
    };
    let dark = [0.04, 0.06, 0.05, 0.68];
    if is_melee {
        // Compact close-quarters claw/chevron bracket reticle
        let s = if firing_held { 10.0 } else { 14.0 };
        for (x0, y0, x1, y1) in [
            (mid_x - 2.0, mid_y - 2.0, mid_x + 2.0, mid_y + 2.0),
            (mid_x - s - 6.0, mid_y - 1.0, mid_x - s, mid_y + 1.0),
            (mid_x + s, mid_y - 1.0, mid_x + s + 6.0, mid_y + 1.0),
            (mid_x - s - 2.0, mid_y - 7.0, mid_x - s, mid_y + 7.0),
            (mid_x + s, mid_y - 7.0, mid_x + s + 2.0, mid_y + 7.0),
        ] {
            push_hud_rect(fx_solid_verts, x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, 0.030, dark);
            push_hud_rect(fx_add_verts, x0, y0, x1, y1, 0.012, effective_ret_col);
        }
    } else if is_kirov {
        // Bomb-bay circular ring + downward drop lead indicator
        let r = 16.0_f32;
        for (x0, y0, x1, y1) in [
            (mid_x - 2.0, mid_y - 2.0, mid_x + 2.0, mid_y + 2.0),
            (mid_x - r, mid_y - r, mid_x + r, mid_y - r + 1.8),
            (mid_x - r, mid_y + r - 1.8, mid_x + r, mid_y + r),
            (mid_x - 1.0, mid_y + 6.0, mid_x + 1.0, mid_y + r + 8.0),
            (mid_x - 5.0, mid_y + r + 5.0, mid_x + 5.0, mid_y + r + 7.0),
        ] {
            push_hud_rect(fx_solid_verts, x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, 0.030, dark);
            push_hud_rect(fx_add_verts, x0, y0, x1, y1, 0.012, effective_ret_col);
        }
    } else {
        let gap = if ads_held { 4.0 + 1.4 * shot_kick } else { 6.0 + 4.5 * shot_kick };
        let len = if ads_held { 18.0 } else if is_missile { 11.0 } else { 10.0 };
        let thick = if ads_held { 1.5 } else { 1.7 };
        for (x0, y0, x1, y1) in [
            (mid_x - 1.5, mid_y - 1.5, mid_x + 1.5, mid_y + 1.5),
            (mid_x - gap - len, mid_y - thick * 0.5, mid_x - gap, mid_y + thick * 0.5),
            (mid_x + gap, mid_y - thick * 0.5, mid_x + gap + len, mid_y + thick * 0.5),
            (mid_x - thick * 0.5, mid_y - gap - len, mid_x + thick * 0.5, mid_y - gap),
            (mid_x - thick * 0.5, mid_y + gap, mid_x + thick * 0.5, mid_y + gap + len),
        ] {
            push_hud_rect(fx_solid_verts, x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, 0.030, dark);
            push_hud_rect(fx_add_verts, x0, y0, x1, y1, 0.012, effective_ret_col);
        }
        if is_missile {
            let b = gap + len + 4.0;
            for sx in [-1.0_f32, 1.0] {
                push_hud_rect(
                    fx_add_verts,
                    mid_x + sx * b - 1.0,
                    mid_y - 6.0,
                    mid_x + sx * b + 1.0,
                    mid_y + 6.0,
                    0.012,
                    effective_ret_col,
                );
            }
        }
    }

    // Gattling Ramp-Up Heat / Firepower Gauge below crosshair in 1st/3rd person FPS
    if let Some((gat_stage, gat_val, s1, s2, cap)) = cam_3d.fps_unit_id.and_then(|uid| {
        let rt = state.match_state.sim_runtime.presentation()?;
        let ent = state.match_state.sim_runtime.frame()?.object(uid)?;
        let obj = rt
            .resources
            .rules
            .object(rt.simulation.interner().resolve(ent.type_ref()))?;
        if !obj.is_gattling {
            return None;
        }
        let elite =
            ent.veterancy.rank_kind() == crate::sim::combat::veterancy::VeterancyRank::Elite;
        let s1 = obj.gattling_stages.threshold(1, elite).max(60) as f32;
        let s2 = obj.gattling_stages.threshold(2, elite).max(s1 as i32 + 60) as f32;
        let cap = obj.gattling_stages.threshold(3, elite).max(s2 as i32 + 60) as f32;
        Some((ent.gattling_stage(), ent.gattling_value() as f32, s1, s2, cap))
    }) {
        let bw = 54.0_f32;
        let bh = 5.0_f32;
        let bx0 = (mid_x - bw * 0.5).round();
        let by0 = (mid_y + 34.0).round();
        push_hud_rect(fx_solid_verts, bx0 - 1.0, by0 - 1.0, bx0 + bw + 1.0, by0 + bh + 1.0, 0.030, dark);
        let fill = (gat_val / cap).clamp(0.0, 1.0);
        let gcol = match gat_stage {
            0 => [1.0, 0.86, 0.34, 0.90],
            1 => [1.0, 0.56, 0.16, 0.94],
            _ => [1.0, 0.24, 0.10, 0.98],
        };
        if fill > 0.01 {
            push_hud_rect(fx_add_verts, bx0, by0, bx0 + bw * fill, by0 + bh, 0.012, gcol);
        }
        // Threshold notches for Stage 1 and Stage 2
        for thresh in [s1, s2] {
            let nx = (bx0 + bw * (thresh / cap).clamp(0.05, 0.95)).round();
            push_hud_rect(fx_solid_verts, nx, by0 - 1.0, nx + 1.0, by0 + bh + 1.0, 0.011, [0.95, 0.98, 1.0, 0.72]);
        }
    }

    // Keep the center clear. White confirms damage, red confirms a kill.
    let hit_rem = (cam_3d.fps_hitmarker_until_secs - now_secs) as f32;
    if hit_rem > 0.0 {
        let is_kill = cam_3d.fps_hit_was_kill;
        let ha = (hit_rem / if is_kill { 0.22 } else { 0.14 }).clamp(0.0, 1.0);
        let pop = 0.90 + 0.26 * ha * ha;
        let hcol = if is_kill {
            [1.0, 0.18, 0.14, 0.98 * ha]
        } else if cam_3d.fps_last_hit_damage > 0 {
            [0.98, 0.99, 1.0, 0.96 * ha]
        } else {
            [0.75, 0.80, 0.88, 0.72 * ha]
        };
        let h_in = 5.5_f32 * pop;
        let h_out = (if is_kill { 17.0_f32 } else { 12.0_f32 }) * pop;
        let hw = if is_kill { 2.1_f32 } else { 1.6_f32 };
        let h_dark = [0.02, 0.02, 0.03, 0.80 * ha];
        for (sx, sy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let p0x = mid_x + sx * h_in;
            let p0y = mid_y + sy * h_in;
            let p1x = mid_x + sx * h_out;
            let p1y = mid_y + sy * h_out;
            let nx = -sy * hw;
            let ny = sx * hw;
            push_hud_quad(
                fx_solid_verts,
                p0x - nx * 1.45, p0y - ny * 1.45, 0.020,
                p0x + nx * 1.45, p0y + ny * 1.45, 0.020,
                p1x + nx * 1.45, p1y + ny * 1.45, 0.020,
                p1x - nx * 1.45, p1y - ny * 1.45, 0.020,
                h_dark,
            );
            push_hud_quad(
                fx_add_verts,
                p0x - nx, p0y - ny, 0.010,
                p0x + nx, p0y + ny, 0.010,
                p1x + nx, p1y + ny, 0.010,
                p1x - nx, p1y - ny, 0.010,
                hcol,
            );
        }
        if is_kill {
            push_hud_text(
                fx_solid_verts,
                fx_add_verts,
                "KILL",
                mid_x,
                mid_y - 34.0,
                2.8,
                [1.0, 0.24, 0.18, 0.98 * ha],
            );
        }
    }

    // Floating Damage Popups are drawn globally in append_3d_tactical_aids for both RTS & FPS
    let _ = (cam_right, cam_up, view_proj);

    // Battlefield-style Kill Score Reward Feed & Persistent FPS Score below center reticle
    let mut y_off = 0.0_f32;
    if !cam_3d.fps_kill_feed.is_empty() {
        for (idx, entry) in cam_3d.fps_kill_feed.iter().rev().enumerate() {
            let age = (now_secs - entry.born) as f32;
            let max_age = if entry.human_kill { 3.60 } else { 2.60 };
            if !(0.0..=max_age).contains(&age) || idx >= 4 {
                continue;
            }
            let fade_start = max_age - 0.95;
            let alpha = if age < 0.12 {
                (age / 0.12).clamp(0.0, 1.0)
            } else {
                (1.0 - ((age - fade_start) / 0.95).max(0.0)).clamp(0.0, 1.0)
            };
            let pop_slide = (1.0 - (age / 0.18).min(1.0)) * 10.0;
            let cy = mid_y + 74.0 + y_off + pop_slide;
            let banner = if entry.points > 0 {
                format!("{}  +{}", entry.label, entry.points)
            } else {
                entry.label.clone()
            };
            let col = if entry.human_kill {
                [1.0, 0.86, 0.24, alpha]
            } else if idx == 0 {
                [1.0, 0.78, 0.20, alpha]
            } else {
                [0.92, 0.95, 1.0, alpha * 0.88]
            };
            let half_w = if entry.human_kill {
                ((banner.chars().count() as f32 * 4.5) + 28.0).max(162.0)
            } else {
                148.0
            };
            let bg_col = if entry.human_kill {
                [0.14, 0.04, 0.04, 0.84 * alpha]
            } else {
                [0.03, 0.05, 0.07, 0.72 * alpha]
            };
            push_hud_rect(
                fx_solid_verts,
                mid_x - half_w,
                cy - 10.0,
                mid_x + half_w,
                cy + 10.0,
                0.048,
                bg_col,
            );
            if entry.human_kill {
                let border = [1.0, 0.74, 0.16, 0.95 * alpha];
                push_hud_rect(fx_add_verts, mid_x - half_w, cy - 10.0, mid_x + half_w, cy - 8.5, 0.02, border);
                push_hud_rect(fx_add_verts, mid_x - half_w, cy + 8.5, mid_x + half_w, cy + 10.0, 0.02, border);
                push_hud_rect(fx_add_verts, mid_x - half_w, cy - 10.0, mid_x - half_w + 3.0, cy + 10.0, 0.02, border);
                push_hud_rect(fx_add_verts, mid_x + half_w - 3.0, cy - 10.0, mid_x + half_w, cy + 10.0, 0.02, border);
            }
            // Match the pixel HUD without relying on an installed emoji font.
            let text_x = if entry.headshot {
                let left = (mid_x - (banner.chars().count() as f32 * 4.0 + 10.0)).round();
                let top = cy.round() - 7.;
                const SKULL: [u16; 14] = [
                    0b000111111000, 0b001111111100, 0b011111111110, 0b111111111111,
                    0b111111111111, 0b100011110001, 0b100011110001, 0b110011110011,
                    0b011110011110, 0b001100001100, 0b000111111000, 0b000101101000,
                    0b000101101000, 0b000101101000,
                ];
                for (row, bits) in SKULL.into_iter().enumerate() {
                    for x in 0..12 {
                        if bits & (1 << x) != 0 {
                            let px = left + x as f32;
                            let py = top + row as f32;
                            push_hud_rect(fx_solid_verts, px, py, px + 1., py + 1., 0.016,
                                [1., 0.88, 0.62, alpha]);
                        }
                    }
                }
                mid_x + 9.
            } else {
                mid_x
            };
            push_hud_text(fx_solid_verts, fx_add_verts, &banner, text_x, cy, 2.2, col);
            y_off += 21.0;
        }
    }
    if cam_3d.fps_total_score > 0 {
        let score_age = (now_secs - cam_3d.fps_last_score_secs).max(0.0) as f32;
        let pulse = (1.0 - (score_age / 1.4).min(1.0)).clamp(0.0, 1.0);
        let s_alpha = 0.78 + 0.20 * pulse;
        let score_txt = format!("SCORE {}", cam_3d.fps_total_score);
        let score_col = [
            0.42 + 0.58 * pulse * 0.45,
            0.96,
            1.0 - 0.35 * pulse,
            s_alpha,
        ];
        push_hud_text(
            fx_solid_verts,
            fx_add_verts,
            &score_txt,
            mid_x,
            mid_y + 74.0 + y_off + 4.0,
            2.0 + 0.25 * pulse,
            score_col,
        );
    }

    // Bottom-Left Stacked FPS HUD:
    //   - Very bottom-left: Authentic 2D PiP Minimap [vx0+14 .. vx0+234, vp_h-174 .. vp_h-14]
    //   - Directly ABOVE Minimap: Unit Cameo Frame [68x56] + Unit ID / HP / ADS status card
    //   - Toggled cleanly with `M` key (`fps_hud_radar_visible`)
    {
        let vx0 = viewport_rect[0] as f32;
        let vy0 = viewport_rect[1] as f32;
        let accent = cockpit_hp
            .map(|(_, rgb)| [rgb[0], rgb[1], rgb[2], 0.94])
            .unwrap_or([0.36, 0.90, 1.0, 0.90]);
        let mode_lbl = cockpit_label.unwrap_or("FPS");
        if cam_3d.fps_hud_radar_visible {
            let lay = camera_3d::fps_pip_hud_layout(viewport_rect);
            let s = lay.scale;
            let rad_x0 = lay.rad_x0;
            let rad_y0 = lay.rad_y0;
            let rad_x1 = lay.rad_x1;
            let rad_y1 = lay.rad_y1;
            let card_y0 = lay.card_y0;
            let card_y1 = lay.card_y1;
            let ic_x0 = lay.ic_x0;
            let ic_x1 = lay.ic_x1;
            let st_x0 = lay.st_x0;
            let st_x1 = lay.st_x1;

            if cam_3d.fps_unit_id.is_some() {
                let promo_rem = cam_3d
                    .fps_promote_banner
                    .map(|(_, exp)| (exp - now_secs) as f32)
                    .unwrap_or(0.0);
                let rank_col = match vet_rank {
                    crate::sim::combat::veterancy::VeterancyRank::Elite => [1.0, 0.34, 0.16, 0.98],
                    crate::sim::combat::veterancy::VeterancyRank::Veteran => [1.0, 0.86, 0.22, 0.96],
                    crate::sim::combat::veterancy::VeterancyRank::Rookie => accent,
                };
                push_hud_rect(fx_solid_verts, ic_x0, card_y0, ic_x1, card_y1, 0.060, [0.03, 0.05, 0.07, 0.94]);
                push_hud_rect(fx_add_verts, ic_x0, card_y0, ic_x1, card_y0 + 2.0, 0.012, rank_col);
                push_hud_rect(fx_add_verts, ic_x0, card_y1 - 2.0, ic_x1, card_y1, 0.012, rank_col);
                push_hud_rect(fx_add_verts, ic_x0, card_y0, ic_x0 + 2.0, card_y1, 0.012, rank_col);
                push_hud_rect(fx_add_verts, ic_x1 - 2.0, card_y0, ic_x1, card_y1, 0.012, rank_col);

                push_hud_rect(fx_solid_verts, st_x0, card_y0, st_x1, card_y1, 0.060, [0.04, 0.05, 0.07, 0.97]);
                if promo_rem > 0.0 {
                    let pulse = (0.5 + 0.5 * (now_secs as f32 * 10.0).sin())
                        * (promo_rem / 3.2).clamp(0.0, 1.0);
                    push_hud_rect(
                        fx_add_verts,
                        st_x0,
                        card_y0,
                        st_x1,
                        card_y1,
                        0.048,
                        [rank_col[0], rank_col[1], rank_col[2], 0.32 * pulse],
                    );
                }
                push_hud_rect(fx_add_verts, st_x0, card_y0, st_x0 + 4.0 * s, card_y1, 0.012, rank_col);
                push_hud_rect(fx_add_verts, st_x0, card_y0, st_x1, card_y0 + 2.0, 0.012, [rank_col[0], rank_col[1], rank_col[2], 0.65]);
                push_hud_text(
                    fx_solid_verts,
                    fx_add_verts,
                    mode_lbl,
                    st_x0 + 52.0 * s,
                    card_y0 + 16.0 * s,
                    (2.3 * s).max(1.4),
                    [0.95, 0.98, 1.0, 0.98],
                );
                let (rank_lbl, rank_txt_col) = match vet_rank {
                    crate::sim::combat::veterancy::VeterancyRank::Elite => ("*** ELITE", [1.0, 0.42, 0.18, 0.98]),
                    crate::sim::combat::veterancy::VeterancyRank::Veteran => ("* VET", [1.0, 0.88, 0.22, 0.98]),
                    crate::sim::combat::veterancy::VeterancyRank::Rookie => ("ROOKIE", [0.66, 0.78, 0.88, 0.86]),
                };
                push_hud_text(
                    fx_solid_verts,
                    fx_add_verts,
                    rank_lbl,
                    st_x0 + 36.0 * s,
                    card_y0 + 31.0 * s,
                    (1.5 * s).max(1.0),
                    rank_txt_col,
                );
                let view_tag = if cam_3d.fps_third_person { "3P" } else { "1P" };
                push_hud_text(
                    fx_solid_verts,
                    fx_add_verts,
                    view_tag,
                    st_x1 - 16.0 * s,
                    card_y0 + 31.0 * s,
                    (1.6 * s).max(1.1),
                    [0.72, 0.88, 0.96, 0.88],
                );
                if let Some(hid) = cam_3d.fps_garrison_host_id
                    && let Some(host_counts) = state.match_state.sim_runtime.frame().and_then(|f| {
                        let he = f.object(hid)?;
                        let rt = state.match_state.sim_runtime.presentation()?;
                        let hobj = rt.resources.rules.object(rt.simulation.interner().resolve(he.type_ref()));
                        let (cur, max) = match cam_3d.fps_embarked_kind {
                            Some(crate::sim::world::FpsEmbarkedKind::Garrison) => (
                                he.passenger_role.occupants_count(),
                                hobj.map_or(0, |o| o.max_number_occupants as u16)
                                    .max(he.passenger_role.occupants_count()),
                            ),
                            Some(crate::sim::world::FpsEmbarkedKind::Bunker) => {
                                (u16::from(he.passenger_role.bunker_occupied()), 1)
                            }
                            Some(crate::sim::world::FpsEmbarkedKind::Transport) | None => (
                                he.passenger_role.cargo_count(),
                                hobj.map_or(0, |o| o.passengers.max(0) as u16)
                                    .max(he.passenger_role.cargo_count()),
                            ),
                        };
                        Some((cur, max))
                    })
                {
                    let is_tr = cam_3d.fps_embarked_kind
                        == Some(crate::sim::world::FpsEmbarkedKind::Transport);
                    let badge = if is_tr {
                        format!("CARGO {}/{}", host_counts.0, host_counts.1)
                    } else {
                        format!("GARR {}/{}", host_counts.0, host_counts.1)
                    };
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        if is_tr { "G EXIT" } else { "F EXIT" },
                        st_x1 - 54.0 * s,
                        card_y0 + 31.0 * s,
                        (1.45 * s).max(1.05),
                        [0.36, 0.98, 0.72, 0.96],
                    );
                    push_hud_rect(
                        fx_solid_verts,
                        st_x0,
                        card_y0 - 15.0 * s,
                        st_x0 + 102.0 * s,
                        card_y0 - 2.0 * s,
                        0.055,
                        [0.03, 0.08, 0.09, 0.90],
                    );
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        &badge,
                        st_x0 + 51.0 * s,
                        card_y0 - 8.5 * s,
                        (1.45 * s).max(1.05),
                        [0.38, 1.0, 0.76, 0.98],
                    );
                } else if cam_3d.fps_unit_is_transport {
                    let hint = if cam_3d.fps_unit_manual_vtol_capable && !cam_3d.fps_unit_air_landed {
                        "F LAND"
                    } else {
                        "F LOAD  R OUT"
                    };
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        hint,
                        st_x1 - 88.0 * s,
                        card_y0 + 31.0 * s,
                        (1.25 * s).max(0.9),
                        [0.86, 0.88, 0.36, 0.92],
                    );
                } else if cam_3d.fps_unit_manual_vtol_capable {
                    let air_tag = if cam_3d.fps_unit_air_landed { "F LAND" } else { "F AIR" };
                    let air_col = if cam_3d.fps_unit_air_landed {
                        [1.0, 0.78, 0.28, 0.95]
                    } else {
                        [0.36, 0.95, 1.0, 0.95]
                    };
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        air_tag,
                        st_x1 - 56.0 * s,
                        card_y0 + 31.0 * s,
                        (1.5 * s).max(1.1),
                        air_col,
                    );
                } else if cam_3d.fps_unit_air_capable {
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        "R RTB",
                        st_x1 - 52.0 * s,
                        card_y0 + 31.0 * s,
                        (1.5 * s).max(1.1),
                        [0.36, 0.95, 1.0, 0.95],
                    );
                } else if cam_3d.fps_unit_is_deployed {
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        "DEP",
                        st_x1 - 48.0 * s,
                        card_y0 + 31.0 * s,
                        (1.6 * s).max(1.1),
                        [0.36, 0.96, 0.56, 0.95],
                    );
                } else if matches!(
                    unit_code,
                    "E1" | "GGI" | "DESO" | "AMCV" | "SMCV" | "PCV"
                ) {
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        "G DEP",
                        st_x1 - 54.0 * s,
                        card_y0 + 31.0 * s,
                        (1.5 * s).max(1.1),
                        [0.70, 0.78, 0.86, 0.82],
                    );
                }
                if ads_held {
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        "ADS",
                        st_x1 - 24.0 * s,
                        card_y0 + 16.0 * s,
                        (2.1 * s).max(1.3),
                        [0.36, 0.95, 1.0, 0.98],
                    );
                } else if firing_held {
                    push_hud_text(
                        fx_solid_verts,
                        fx_add_verts,
                        "FIRE",
                        st_x1 - 28.0 * s,
                        card_y0 + 16.0 * s,
                        (2.1 * s).max(1.3),
                        [1.0, 0.36, 0.22, 0.98],
                    );
                }
                if let Some((hp_ratio, _)) = cockpit_hp {
                    let hp_col = if hp_ratio < 0.28 {
                        [0.98, 0.22, 0.18, 0.96]
                    } else if hp_ratio < 0.55 {
                        [0.98, 0.84, 0.16, 0.96]
                    } else {
                        [0.24, 0.94, 0.36, 0.96]
                    };
                    push_status_bar(
                        fx_solid_verts,
                        lay.hp_bar_x0,
                        lay.hp_bar_y0,
                        lay.hp_bar_x1,
                        lay.hp_bar_y1,
                        hp_ratio,
                        hp_col,
                    );
                }
                if let Some(uid) = cam_3d.fps_unit_id
                    && let Some(sim_pres) = state.match_state.sim_runtime.presentation()
                    && let Some(frame) = state.match_state.sim_runtime.frame()
                {
                    let telem = frame.fps_hud_telemetry(
                        uid,
                        &sim_pres.simulation,
                        &sim_pres.resources.rules,
                    );
                    let bx0 = lay.hp_bar_x0;
                    let bx1 = lay.hp_bar_x1;
                    let by0 = lay.bar2_y0;
                    let by1 = lay.bar2_y1;
                    let lbl_x = bx0 + (bx1 - bx0) * 0.5;
                    let lbl_sz = (1.25 * s).max(0.95);
                    let mut drew_bar = false;
                    if let Some((cur_a, max_a, progress, docked)) = telem.rtb_reload {
                        // Only a bay that is actually charging with missing rounds
                        // gets the RELOAD bar. A full bay (`cur_a >= max_a`) falls
                        // cleanly through to the steady ORDNANCE readout.
                        if docked && cur_a < max_a {
                            // Rounds ready plus the most-advanced charging
                            // slot. Across a slot completing this only moves
                            // forward (ready +1, its charge leaves), so the
                            // fill never strobes backwards.
                            let ratio = if max_a > 0 {
                                ((cur_a as f32 + progress.clamp(0.0, 1.0))
                                    / max_a as f32)
                                    .clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let col = [0.25, 0.92, 1.0, 0.96];
                            push_status_bar(fx_solid_verts, bx0, by0, bx1, by1, ratio, col);
                            let pct = (ratio * 100.0).round().clamp(0.0, 100.0) as i32;
                            let lbl = format!("RELOAD {cur_a}/{max_a} {pct:>3}%");
                            push_hud_text(
                                fx_solid_verts,
                                fx_add_verts,
                                &lbl,
                                lbl_x,
                                by0 - 5.0 * s,
                                lbl_sz,
                                col,
                            );
                            drew_bar = true;
                        } else if !docked {
                            // Inbound to an airfield/bay: steady RTB readout
                            // (no percentage until the pad actually charges).
                            let ratio = if max_a > 0 {
                                (cur_a as f32 / max_a as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let col = [1.0, 0.72, 0.20, 0.94];
                            push_status_bar(fx_solid_verts, bx0, by0, bx1, by1, ratio, col);
                            let lbl = format!("RTB {cur_a}/{max_a}");
                            push_hud_text(
                                fx_solid_verts,
                                fx_add_verts,
                                &lbl,
                                lbl_x,
                                by0 - 5.0 * s,
                                lbl_sz,
                                col,
                            );
                            drew_bar = true;
                        }
                    }
                    if !drew_bar {
                        if let Some((cur_a, max_a, is_spawner)) = telem.ammo {
                            let ratio = if max_a > 0 {
                                (cur_a as f32 / max_a as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let col = if cur_a == 0 {
                                [0.98, 0.26, 0.20, 0.96]
                            } else {
                                [1.0, 0.78, 0.22, 0.96]
                            };
                            push_status_bar(fx_solid_verts, bx0, by0, bx1, by1, ratio, col);
                            let lbl = if is_spawner {
                                format!("ORD {cur_a}/{max_a}")
                            } else {
                                format!("AMMO {cur_a}/{max_a}")
                            };
                            push_hud_text(
                                fx_solid_verts,
                                fx_add_verts,
                                &lbl,
                                lbl_x,
                                by0 - 5.0 * s,
                                lbl_sz,
                                [0.98, 0.90, 0.62, 0.95],
                            );
                        } else if let Some((stored, bales, max_bales)) = telem.miner_cargo {
                            let ratio = (bales as f32 / max_bales.max(1) as f32).clamp(0.0, 1.0);
                            let col = if bales >= max_bales {
                                [0.36, 0.98, 0.45, 0.96]
                            } else {
                                [1.0, 0.80, 0.18, 0.96]
                            };
                            push_status_bar(fx_solid_verts, bx0, by0, bx1, by1, ratio, col);
                            let funds = telem.treasury.map_or(0, |(c, _)| c);
                            let lbl = format!("ORE ${stored} ({bales}/{max_bales}) BANK ${funds}");
                            push_hud_text(
                                fx_solid_verts,
                                fx_add_verts,
                                &lbl,
                                lbl_x,
                                by0 - 5.0 * s,
                                (1.2 * s).max(0.9),
                                [1.0, 0.92, 0.52, 0.96],
                            );
                        } else if let Some((credits, ref_cnt)) = telem.treasury {
                            push_status_bar(
                                fx_solid_verts,
                                bx0,
                                by0,
                                bx1,
                                by1,
                                1.0,
                                [1.0, 0.82, 0.22, 0.92],
                            );
                            let lbl = format!("REF ${credits} (x{ref_cnt})");
                            push_hud_text(
                                fx_solid_verts,
                                fx_add_verts,
                                &lbl,
                                lbl_x,
                                by0 - 5.0 * s,
                                lbl_sz,
                                [1.0, 0.92, 0.52, 0.96],
                            );
                        }
                    }
                }
            } else if cam_3d.ghost_target.is_none() {
                // Ghost Free-Roam banner above radar
                push_hud_rect(fx_solid_verts, rad_x0, card_y1 - 30.0 * s, rad_x0 + 116.0 * s, card_y1, 0.060, [0.04, 0.05, 0.07, 0.90]);
                push_hud_text(
                    fx_solid_verts,
                    fx_add_verts,
                    mode_lbl,
                    rad_x0 + 58.0 * s,
                    card_y1 - 15.0 * s,
                    (2.6 * s).max(1.5),
                    [0.95, 0.98, 1.0, 0.98],
                );
            }

            // 2D PiP Minimap Bezel at very bottom-left (shows zoom factor toggled by +/-)
            let pip_zoom_tag = format!("2D {:.1}X", state.match_state.input.camera_3d.fps_pip_zoom);
            let zoom_w = (74.0 * s).round().max(52.0);
            let zoom_h = (13.0 * s).round().max(10.0);
            push_hud_rect(fx_solid_verts, rad_x1 - zoom_w, rad_y0 - zoom_h, rad_x1, rad_y0, 0.060, [0.03, 0.05, 0.07, 0.92]);
            push_hud_text(
                fx_solid_verts,
                fx_add_verts,
                &pip_zoom_tag,
                rad_x1 - zoom_w * 0.5,
                rad_y0 - zoom_h * 0.5,
                (1.5 * s).max(1.1),
                accent,
            );
            push_hud_rect(fx_solid_verts, rad_x0, rad_y0, rad_x1, rad_y1, 0.060, [0.02, 0.04, 0.06, 0.92]);
            push_hud_rect(fx_add_verts, rad_x0, rad_y0, rad_x1, rad_y0 + 2.0, 0.012, accent);
            push_hud_rect(fx_add_verts, rad_x0, rad_y1 - 2.0, rad_x1, rad_y1, 0.012, accent);
            push_hud_rect(fx_add_verts, rad_x0, rad_y0, rad_x0 + 2.0, rad_y1, 0.012, accent);
            push_hud_rect(fx_add_verts, rad_x1 - 2.0, rad_y0, rad_x1, rad_y1, 0.012, accent);

        } else {
            // Compact `[M] HUD` toggle hint when hidden
            let px0 = vx0 + 14.0;
            let py1 = vy0 + vp_h - 12.0;
            push_hud_rect(fx_solid_verts, px0, py1 - 20.0, px0 + 82.0, py1, 0.055, [0.03, 0.05, 0.07, 0.78]);
            push_hud_text(
                fx_solid_verts,
                fx_add_verts,
                "M RADAR",
                px0 + 41.0,
                py1 - 10.0,
                1.6,
                accent,
            );
        }
    }

    if let Some((promo_rank, promo_exp)) = cam_3d.fps_promote_banner {
        let rem = (promo_exp - now_secs) as f32;
        if rem > 0.0 {
            let fade = (rem / 0.6).clamp(0.0, 1.0);
            let vx0 = viewport_rect[0] as f32;
            let vy0 = viewport_rect[1] as f32;
            let cx = vx0 + vp_w * 0.5;
            let by = vy0 + (vp_h * 0.14).clamp(64.0, 120.0);
            let (title, accent_p) = match promo_rank {
                crate::sim::combat::veterancy::VeterancyRank::Elite => {
                    ("*** PROMOTED  ELITE ***", [1.0, 0.38, 0.16, 0.98 * fade])
                }
                _ => ("* PROMOTED  VETERAN *", [1.0, 0.88, 0.22, 0.98 * fade]),
            };
            let bw = 138.0;
            let bh = 22.0;
            push_hud_rect(
                fx_solid_verts,
                cx - bw,
                by - bh,
                cx + bw,
                by + bh,
                0.048,
                [0.04, 0.05, 0.08, 0.86 * fade],
            );
            push_hud_rect(fx_add_verts, cx - bw, by - bh, cx + bw, by - bh + 2.5, 0.012, accent_p);
            push_hud_rect(fx_add_verts, cx - bw, by + bh - 2.5, cx + bw, by + bh, 0.012, accent_p);
            push_hud_text(
                fx_solid_verts,
                fx_add_verts,
                title,
                cx,
                by,
                2.8,
                accent_p,
            );
        }
    }

    // ADS Sniper Optical Scope vs Standard Outer Corner Brackets
    if ads_held && cam_3d.is_sniper_unit() && !cam_3d.fps_third_person {
        let vx0 = viewport_rect[0] as f32;
        let vy0 = viewport_rect[1] as f32;
        let lens_r = (vp_w.min(vp_h) * 0.42).clamp(110.0, 320.0);
        let far_r = vp_w.hypot(vp_h) + 32.0;
        let scope_mask_col = [0.02, 0.03, 0.04, 0.96];
        let rim_col = if unit_code == "VIRUS" {
            [0.32, 0.96, 0.36, 0.88]
        } else {
            [0.32, 0.94, 0.88, 0.88]
        };
        let line_col = [0.04, 0.06, 0.08, 0.95];
        let segs = 28;
        for i in 0..segs {
            let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
            let (c0, s0) = (a0.cos(), a0.sin());
            let (c1, s1) = (a1.cos(), a1.sin());
            // Outer matte black vignette ring around optical lens
            push_hud_quad(
                fx_solid_verts,
                mid_x + c0 * lens_r, mid_y + s0 * lens_r, 0.024,
                mid_x + c0 * far_r, mid_y + s0 * far_r, 0.024,
                mid_x + c1 * far_r, mid_y + s1 * far_r, 0.024,
                mid_x + c1 * lens_r, mid_y + s1 * lens_r, 0.024,
                scope_mask_col,
            );
            // Glowing scope lens inner rim
            push_hud_quad(
                fx_add_verts,
                mid_x + c0 * (lens_r - 2.5), mid_y + s0 * (lens_r - 2.5), 0.011,
                mid_x + c0 * (lens_r + 1.5), mid_y + s0 * (lens_r + 1.5), 0.011,
                mid_x + c1 * (lens_r + 1.5), mid_y + s1 * (lens_r + 1.5), 0.011,
                mid_x + c1 * (lens_r - 2.5), mid_y + s1 * (lens_r - 2.5), 0.011,
                rim_col,
            );
        }
        // Full-aperture stadia crosshairs + mil-dot tick marks
        push_hud_rect(fx_solid_verts, mid_x - lens_r, mid_y - 0.8, mid_x - 6.0, mid_y + 0.8, 0.016, line_col);
        push_hud_rect(fx_solid_verts, mid_x + 6.0, mid_y - 0.8, mid_x + lens_r, mid_y + 0.8, 0.016, line_col);
        push_hud_rect(fx_solid_verts, mid_x - 0.8, mid_y - lens_r, mid_x + 0.8, mid_y - 6.0, 0.016, line_col);
        push_hud_rect(fx_solid_verts, mid_x - 0.8, mid_y + 6.0, mid_x + 0.8, mid_y + lens_r, 0.016, line_col);
        for d in 1..=4 {
            let off = d as f32 * 22.0;
            let tick = if d == 2 || d == 4 { 6.0 } else { 3.5 };
            push_hud_rect(fx_add_verts, mid_x - off - 1.0, mid_y - tick, mid_x - off + 1.0, mid_y + tick, 0.010, rim_col);
            push_hud_rect(fx_add_verts, mid_x + off - 1.0, mid_y - tick, mid_x + off + 1.0, mid_y + tick, 0.010, rim_col);
            push_hud_rect(fx_add_verts, mid_x - tick, mid_y + off - 1.0, mid_x + tick, mid_y + off + 1.0, 0.010, rim_col);
            push_hud_rect(fx_add_verts, mid_x - tick, mid_y - off - 1.0, mid_x + tick, mid_y - off + 1.0, 0.010, rim_col);
        }
        push_hud_text(
            fx_solid_verts,
            fx_add_verts,
            "8X OPTIC",
            vx0 + vp_w * 0.5,
            vy0 + vp_h * 0.5 + lens_r - 18.0,
            1.8,
            rim_col,
        );
    } else if ads_held {
        let br = 82.0_f32;
        let arm = 24.0_f32;
        let bw = 2.0_f32;
        let scol = [0.35, 0.95, 0.85, 0.72];
        for (sx, sy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let cx = mid_x + sx * br;
            let cy = mid_y + sy * br;
            let hx0 = if sx < 0.0 { cx } else { cx - arm };
            let hx1 = if sx < 0.0 { cx + arm } else { cx };
            let vy0 = if sy < 0.0 { cy } else { cy - arm };
            let vy1 = if sy < 0.0 { cy + arm } else { cy };
            push_hud_rect(fx_add_verts, hx0, cy - bw * 0.5, hx1, cy + bw * 0.5, 0.012, scol);
            push_hud_rect(fx_add_verts, cx - bw * 0.5, vy0, cx + bw * 0.5, vy1, 0.012, scol);
        }
    }

    // "[E]" Hijack indicator below reticle when hovering a live vehicle/soldier/aircraft
    if let Some(hint) = hijack_hint {
        push_hud_rect(
            fx_solid_verts,
            mid_x - 16.0,
            mid_y + 28.0,
            mid_x + 16.0,
            mid_y + 49.0,
            0.050,
            [0.04, 0.08, 0.12, 0.88],
        );
        push_hud_text(
            fx_solid_verts,
            fx_add_verts,
            hint,
            mid_x,
            mid_y + 39.0,
            3.0,
            [0.36, 0.95, 1.0, 0.98],
        );
    }

    // Bottom-Center FPS Cockpit removed when stacked into the Bottom-Left unit card to avoid overlap.
    let _ = (cockpit_hp, cockpit_label);
}

#[allow(clippy::too_many_arguments)]
fn append_3d_planning_and_ferry_lines(
    state: &AppState,
    sim: &crate::sim::world::Simulation,
    frame: &PresentationFrame,
    rules: &crate::rules::ruleset::RuleSet,
    live_terrain: Option<&ResolvedTerrainGrid>,
    screen_hud: &ScreenHud,
    now_secs: f64,
    hud_solid_verts: &mut Vec<FxVertex3D>,
) {
    let phase_px = (now_secs as f32) * 24.0;
    let house_line_rgba = |owner: crate::sim::intern::InternedId, bright: bool| -> [f32; 4] {
        let name = sim.interner().resolve(owner);
        let idx = state
            .match_state
            .match_presentation
            .house_color_map
            .get(name)
            .copied()
            .unwrap_or(crate::rules::house_colors::NO_REMAP);
        let rgb = house_color_rgb(&rules.house_color_ramps, idx);
        let c = if bright {
            crate::render::native_surface_format::interpolate_rgb8(rgb, [255; 3], 100)
        } else {
            crate::render::native_surface_format::interpolate_rgb8(rgb, [0; 3], 80)
        };
        [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 0.96]
    };
    let proj_dc = |dc: DriveCoord| -> Option<[f32; 2]> {
        let wp = drive_coord_to_world(dc, live_terrain, 0.14);
        screen_hud.project_world_unclipped(wp)
    };
    let push_badge = |verts: &mut Vec<FxVertex3D>,
                      kind: Option<crate::sim::world::PlanningBadgeKind>,
                      from: [f32; 2],
                      to: [f32; 2],
                      rgb: [f32; 4],
                      interior: [f32; 4]| {
        let Some(kind) = kind else { return };
        let dx = to[0] - from[0];
        let dy = to[1] - from[1];
        if dx * dx + dy * dy < 37.0 * 37.0 {
            return;
        }
        let mx = ((from[0] + to[0]) * 0.5).round();
        let my = ((from[1] + to[1]) * 0.5).round();
        let outer = if interior[0] > 0.5 { [1.0, 1.0, 1.0, 0.96] } else { [0.02, 0.02, 0.02, 0.96] };
        screen_hud.rect(verts, mx - 10.0, my - 10.0, mx + 11.0, my + 11.0, 0.195, outer);
        screen_hud.rect(verts, mx - 9.0, my - 9.0, mx + 10.0, my + 10.0, 0.190, rgb);
        screen_hud.rect(verts, mx - 8.0, my - 8.0, mx + 9.0, my + 9.0, 0.185, interior);
        let label = match kind {
            crate::sim::world::PlanningBadgeKind::AreaGuard => "G",
            crate::sim::world::PlanningBadgeKind::AttackMove => "A",
        };
        let fg = if interior[0] > 0.5 {
            [0.05, 0.05, 0.05, 1.0]
        } else {
            [1.0, 1.0, 1.0, 1.0]
        };
        push_ndc_text(
            verts,
            screen_hud.viewport_rect,
            label,
            mx,
            my,
            2.0,
            0.182,
            0.178,
            [0.0, 0.0, 0.0, 0.35],
            fg,
        );
    };

    // 1. Ferry pick-up / drop circles & waypoint paths
    for ring in crate::app::input::ferry::marks(state) {
        let col = if ring.refused {
            [1.0, 0.25, 0.20, 0.92]
        } else if ring.drop {
            [1.0, 0.90, 0.15, 0.92]
        } else {
            [0.25, 0.60, 1.0, 0.92]
        };
        let pts: Vec<Option<[f32; 2]>> = ring.points.iter().map(|&c| proj_dc(c)).collect();
        for i in 0..pts.len() {
            if let (Some(a), Some(b)) = (pts[i], pts[(i + 1) % pts.len()]) {
                screen_hud.line_px(hud_solid_verts, a, b, 1.0, 0.215, col);
            }
        }
    }
    let ferry_paths = crate::app::input::ferry::waypoint_paths(state);
    if !ferry_paths.is_empty()
        && let Some(viewer) = sim.session().current_house()
    {
        let cells = crate::app::match_runtime::sim_tick::tactical_cells(sim);
        let white = [1.0, 1.0, 1.0, 0.95];
        for path in &ferry_paths {
            let pts: Vec<Option<[f32; 2]>> = path
                .cells
                .iter()
                .map(|&(rx, ry)| {
                    let level = cells
                        .and_then(|c| c.cell_level(rx, ry))
                        .unwrap_or(0);
                    let z = i32::from(level) * GROUND_LEVEL_HEIGHT_LEPTONS;
                    proj_dc(DriveCoord::cell(rx, ry, z))
                })
                .collect();
            let col = house_line_rgba(viewer, path.pending);
            for pair in pts.windows(2) {
                if let (Some(a), Some(b)) = (pair[0], pair[1]) {
                    screen_hud.line_px(hud_solid_verts, a, b, 2.0, 0.212, white);
                    screen_hud.dashed_line_px(hud_solid_verts, a, b, 1.0, 6.0, 4.0, phase_px, 0.205, col);
                }
            }
            for (idx, pt) in pts.iter().enumerate() {
                if let Some(p) = *pt {
                    let (ow, iw) = if idx == 0 { (6.0, 4.0) } else { (8.0, 6.0) };
                    screen_hud.outline_px(hud_solid_verts, p[0], p[1], ow, 1.0, 0.208, white);
                    screen_hud.rect(
                        hud_solid_verts,
                        p[0] - iw * 0.5,
                        p[1] - iw * 0.5,
                        p[0] + iw * 0.5,
                        p[1] + iw * 0.5,
                        0.202,
                        col,
                    );
                }
            }
        }
    }

    // 2. Z-Key Waypoint Planning Mode (`frame.scene.planning`)
    if !state.match_state.input.planning.active() {
        return;
    }
    let Some(viewer) = sim.session().current_house() else {
        return;
    };
    let Some(graph) = frame
        .scene
        .planning
        .as_ref()
        .filter(|g| g.viewer == viewer)
        .map(|g| &g.graph)
    else {
        return;
    };
    let find_node = |id: Option<u64>| id.and_then(|id| graph.nodes.iter().find(|n| n.id == id));
    let hovered = find_node(crate::app::input::planning_mode::hover_node(state));
    let highlighted = find_node(state.match_state.input.planning.highlighted_node());
    let highlighted_members: std::collections::HashSet<_> = highlighted
        .into_iter()
        .flat_map(|n| n.members.iter().copied())
        .collect();
    let badge_white = |actor_id: u64| {
        if highlighted.is_some() {
            highlighted_members.contains(&actor_id)
        } else {
            frame
                .object(actor_id)
                .is_some_and(|a| a.selection.is_selected())
        }
    };
    let outer_col = |white: bool| -> [f32; 4] {
        if white { [1.0, 1.0, 1.0, 0.96] } else { [0.02, 0.02, 0.02, 0.96] }
    };

    // Pass A: solid outer strokes & marker outlines
    for node in &graph.nodes {
        let outer = outer_col(node.members.first().is_some_and(|&id| badge_white(id)));
        for line in node.incoming.iter().chain(node.loop_segment.iter()) {
            if let (Some(a), Some(b)) = (proj_dc(line.source), proj_dc(line.target)) {
                screen_hud.line_px(hud_solid_verts, a, b, 2.0, 0.214, outer);
            }
        }
        if let Some(p) = proj_dc(node.coord) {
            screen_hud.outline_px(hud_solid_verts, p[0], p[1], 8.0, 1.0, 0.210, outer);
        }
    }
    for actor in &graph.actors {
        let outer = outer_col(badge_white(actor.actor_id));
        if let Some(coord) = actor.marker_only {
            if let Some(p) = proj_dc(coord) {
                screen_hud.outline_px(hud_solid_verts, p[0], p[1], 6.0, 1.0, 0.210, outer);
            }
            continue;
        }
        for (line_opt, hw) in [
            (actor.current_leg.as_ref(), 1.5_f32),
            (actor.mega_leg.as_ref(), 1.5_f32),
            (
                actor.connection.as_ref(),
                if actor.current_leg.is_some() { 1.5 } else { 2.0 },
            ),
        ] {
            if let Some(line) = line_opt
                && let (Some(a), Some(b)) = (proj_dc(line.source), proj_dc(line.target))
            {
                screen_hud.outline_px(hud_solid_verts, a[0], a[1], 6.0, 1.0, 0.210, outer);
                screen_hud.line_px(hud_solid_verts, a, b, hw, 0.214, outer);
                screen_hud.outline_px(hud_solid_verts, b[0], b[1], 6.0, 1.0, 0.210, outer);
            }
        }
    }

    // Pass B: animated dashed inner strokes, badges & filled markers
    for node in &graph.nodes {
        let interior = outer_col(node.members.first().is_some_and(|&id| badge_white(id)));
        for line in node.incoming.iter().chain(node.loop_segment.iter()) {
            if let (Some(a), Some(b)) = (proj_dc(line.source), proj_dc(line.target)) {
                let rgb = house_line_rgba(line.owner, line.bright);
                screen_hud.dashed_line_px(hud_solid_verts, a, b, 1.0, 6.0, 4.0, phase_px, 0.204, rgb);
                push_badge(hud_solid_verts, node.badge, a, b, rgb, interior);
            }
        }
        if let Some(p) = proj_dc(node.coord) {
            let mcol = house_line_rgba(node.marker_owner, node.marker_bright);
            screen_hud.rect(hud_solid_verts, p[0] - 3.0, p[1] - 3.0, p[0] + 3.0, p[1] + 3.0, 0.200, mcol);
        }
    }
    for actor in &graph.actors {
        let interior = outer_col(badge_white(actor.actor_id));
        if let Some(coord) = actor.marker_only {
            if let Some(p) = proj_dc(coord) {
                let mcol = house_line_rgba(actor.owner, false);
                screen_hud.rect(hud_solid_verts, p[0] - 2.0, p[1] - 2.0, p[0] + 2.0, p[1] + 2.0, 0.200, mcol);
            }
            continue;
        }
        for (line_opt, badge, hw) in [
            (actor.current_leg.as_ref(), actor.current_badge, 0.8_f32),
            (actor.mega_leg.as_ref(), actor.mega_badge, 0.8_f32),
            (
                actor.connection.as_ref(),
                actor.badge,
                if actor.current_leg.is_some() { 0.8 } else { 1.0 },
            ),
        ] {
            if let Some(line) = line_opt
                && let (Some(a), Some(b)) = (proj_dc(line.source), proj_dc(line.target))
            {
                let rgb = house_line_rgba(line.owner, line.bright);
                screen_hud.rect(hud_solid_verts, a[0] - 2.0, a[1] - 2.0, a[0] + 2.0, a[1] + 2.0, 0.200, rgb);
                screen_hud.dashed_line_px(hud_solid_verts, a, b, hw, 6.0, 4.0, phase_px, 0.204, rgb);
                push_badge(hud_solid_verts, badge, a, b, rgb, interior);
                screen_hud.rect(hud_solid_verts, b[0] - 2.0, b[1] - 2.0, b[0] + 2.0, b[1] + 2.0, 0.200, rgb);
            }
        }
    }

    // Pass C: Hover (16x16) & Highlighted (24x24) triple white outlines
    for (node_opt, size) in [(hovered, 16.0_f32), (highlighted, 24.0_f32)] {
        if let Some(n) = node_opt
            && let Some(p) = proj_dc(n.coord)
        {
            screen_hud.outline_px(hud_solid_verts, p[0], p[1], size, 3.0, 0.172, [1.0, 1.0, 1.0, 0.96]);
        }
    }
}

fn drive_coord_to_world(
    coord: DriveCoord,
    terrain: Option<&ResolvedTerrainGrid>,
    extra_y: f32,
) -> Vec3 {
    let wx = coord.x as f32 / LEPTONS_PER_CELL_F32;
    let wz = coord.y as f32 / LEPTONS_PER_CELL_F32;
    let wy_lepton = (coord.z as f32 / GROUND_LEVEL_HEIGHT_LEPTONS as f32) * ELEVATION_TO_WORLD;
    let gy = sample_terrain_world_y(terrain, wx, wz);
    Vec3::new(wx, wy_lepton.max(gy) + extra_y, wz)
}

fn nav_target_world(
    target: NavTargetRef,
    frame: &PresentationFrame,
    terrain: Option<&ResolvedTerrainGrid>,
    cells: Option<&NativeCellQuery<'_>>,
) -> Option<Vec3> {
    match target {
        NavTargetRef::Cell { rx, ry } => {
            let wx = f32::from(rx) + 0.5;
            let wz = f32::from(ry) + 0.5;
            let gy = sample_terrain_world_y(terrain, wx, wz);
            Some(Vec3::new(wx, gy + 0.08, wz))
        }
        NavTargetRef::Object { id } => {
            let obj = frame.object(id)?;
            let pos = obj.position;
            let mut z = pos
                .exact_z_leptons()
                .unwrap_or_else(|| i32::from(pos.z() as i8) * GROUND_LEVEL_HEIGHT_LEPTONS);
            let dc = DriveCoord {
                x: i32::from(pos.rx()) * crate::util::lepton::LEPTONS_PER_CELL_I32
                    + pos.sub_x().to_num::<i32>(),
                y: i32::from(pos.ry()) * crate::util::lepton::LEPTONS_PER_CELL_I32
                    + pos.sub_y().to_num::<i32>(),
                z,
            };
            if let Some(cells) = cells
                && let Ok(gz) = query_ground_height(cells, dc)
            {
                z = z.max(gz);
            }
            Some(drive_coord_to_world(
                DriveCoord { x: dc.x, y: dc.y, z },
                terrain,
                0.10,
            ))
        }
    }
}

fn push_rally_flag_3d(
    fx_solid_verts: &mut Vec<FxVertex3D>,
    fx_add_verts: &mut Vec<FxVertex3D>,
    base_pos: Vec3,
    col: [f32; 3],
    time_f: f32,
) {
    let pole_top = base_pos + Vec3::Y * 0.72;
    let pole_col = [0.85, 0.88, 0.92, 0.95];
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];

    // Ground glow disc + thin ring
    let segs = 16usize;
    for i in 0..segs {
        let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
        let r_in = 0.24;
        let r_out = 0.30;
        let p0i = base_pos + Vec3::new(a0.cos() * r_in, 0.02, a0.sin() * r_in);
        let p0o = base_pos + Vec3::new(a0.cos() * r_out, 0.02, a0.sin() * r_out);
        let p1i = base_pos + Vec3::new(a1.cos() * r_in, 0.02, a1.sin() * r_in);
        let p1o = base_pos + Vec3::new(a1.cos() * r_out, 0.02, a1.sin() * r_out);
        let rc = [col[0], col[1], col[2], 0.90];
        let v0 = FxVertex3D { pos: p0i.to_array(), normal: norm, uv, color: rc };
        let v1 = FxVertex3D { pos: p0o.to_array(), normal: norm, uv, color: rc };
        let v2 = FxVertex3D { pos: p1o.to_array(), normal: norm, uv, color: rc };
        let v3 = FxVertex3D { pos: p1i.to_array(), normal: norm, uv, color: rc };
        fx_add_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }

    // Vertical flagpole (crossed X-quads so visible from any yaw)
    let r_p = 0.018;
    for side in [Vec3::X * r_p, Vec3::Z * r_p] {
        let v0 = FxVertex3D { pos: (base_pos - side).to_array(), normal: norm, uv, color: pole_col };
        let v1 = FxVertex3D { pos: (base_pos + side).to_array(), normal: norm, uv, color: pole_col };
        let v2 = FxVertex3D { pos: (pole_top + side).to_array(), normal: norm, uv, color: pole_col };
        let v3 = FxVertex3D { pos: (pole_top - side).to_array(), normal: norm, uv, color: pole_col };
        fx_solid_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }

    // Waving triangular pennant banner
    let wave = (time_f * 5.2).sin() * 0.08;
    let tip = pole_top - Vec3::Y * 0.14 + Vec3::new(0.40, 0.02, wave);
    let root_top = pole_top - Vec3::Y * 0.02;
    let root_bot = pole_top - Vec3::Y * 0.28;
    let flag_col = [col[0], col[1], col[2], 0.96];
    let vt = FxVertex3D { pos: root_top.to_array(), normal: norm, uv, color: flag_col };
    let vb = FxVertex3D { pos: root_bot.to_array(), normal: norm, uv, color: flag_col };
    let vtip = FxVertex3D { pos: tip.to_array(), normal: norm, uv, color: flag_col };
    fx_solid_verts.extend_from_slice(&[vt, vb, vtip, vt, vtip, vb]);
}

#[allow(clippy::too_many_arguments)]
fn push_terrain_dashed_path(
    fx_solid_verts: &mut Vec<FxVertex3D>,
    fx_add_verts: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    points: &[Vec3],
    cam_forward: Vec3,
    col: [f32; 4],
    half_width: f32,
    step_len: f32,
    phase_offset: f32,
) {
    let mut accum_dist = -phase_offset * 0.5;
    for pair in points.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let flat_dist = Vec3::new(b.x - a.x, 0.0, b.z - a.z).length();
        let steps = ((flat_dist / step_len).ceil() as usize).clamp(1, 96);
        for s in 0..steps {
            let t0 = s as f32 / steps as f32;
            let t1 = (s + 1) as f32 / steps as f32;
            let seg_phase = (accum_dist + t0 * flat_dist) / 0.55;
            accum_dist += (t1 - t0) * flat_dist;
            // Dashed duty cycle (~62% lit)
            if seg_phase.rem_euclid(1.0) > 0.62 {
                continue;
            }
            let p0_xz = a.lerp(b, t0);
            let p1_xz = a.lerp(b, t1);
            let y0 = p0_xz.y.max(sample_terrain_world_y(terrain, p0_xz.x, p0_xz.z) + 0.06);
            let y1 = p1_xz.y.max(sample_terrain_world_y(terrain, p1_xz.x, p1_xz.z) + 0.06);
            let q0 = Vec3::new(p0_xz.x, y0, p0_xz.z);
            let q1 = Vec3::new(p1_xz.x, y1, p1_xz.z);
            push_beam_segment(
                fx_solid_verts,
                q0,
                q1,
                cam_forward,
                half_width * 0.8,
                [col[0] * 0.25, col[1] * 0.25, col[2] * 0.25, 0.65],
            );
            push_beam_segment(fx_add_verts, q0, q1, cam_forward, half_width, col);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_terrain_ring(
    fx_verts: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    center_xz: [f32; 2],
    radius: f32,
    segments: usize,
    half_width: f32,
    col: [f32; 4],
    lift_y: f32,
) {
    if radius <= 0.05 || segments < 4 {
        return;
    }
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let r_in = (radius - half_width).max(0.0);
    let r_out = radius + half_width;
    for i in 0..segments {
        let a0 = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / segments as f32) * std::f32::consts::TAU;
        let (c0, s0) = (a0.cos(), a0.sin());
        let (c1, s1) = (a1.cos(), a1.sin());
        let x0i = center_xz[0] + c0 * r_in;
        let z0i = center_xz[1] + s0 * r_in;
        let x0o = center_xz[0] + c0 * r_out;
        let z0o = center_xz[1] + s0 * r_out;
        let x1i = center_xz[0] + c1 * r_in;
        let z1i = center_xz[1] + s1 * r_in;
        let x1o = center_xz[0] + c1 * r_out;
        let z1o = center_xz[1] + s1 * r_out;
        let y0 = sample_terrain_world_y(terrain, center_xz[0] + c0 * radius, center_xz[1] + s0 * radius) + lift_y;
        let y1 = sample_terrain_world_y(terrain, center_xz[0] + c1 * radius, center_xz[1] + s1 * radius) + lift_y;
        let v0 = FxVertex3D { pos: [x0i, y0, z0i], normal: norm, uv, color: col };
        let v1 = FxVertex3D { pos: [x0o, y0, z0o], normal: norm, uv, color: col };
        let v2 = FxVertex3D { pos: [x1o, y1, z1o], normal: norm, uv, color: col };
        let v3 = FxVertex3D { pos: [x1i, y1, z1i], normal: norm, uv, color: col };
        fx_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_cell_corner_brackets(
    fx_verts: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    x0: f32,
    z0: f32,
    w: f32,
    h: f32,
    arm: f32,
    thick: f32,
    col: [f32; 4],
) {
    let x1 = x0 + w;
    let z1 = z0 + h;
    let a = arm.min(w * 0.45).min(h * 0.45);
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let mut emit_strip = |ax: f32, az: f32, bx: f32, bz: f32| {
        let p = |x: f32, z: f32| {
            [x, sample_terrain_world_y(terrain, x, z) + 0.055, z]
        };
        let v0 = FxVertex3D { pos: p(ax, az), normal: norm, uv, color: col };
        let v1 = FxVertex3D { pos: p(bx, az), normal: norm, uv, color: col };
        let v2 = FxVertex3D { pos: p(bx, bz), normal: norm, uv, color: col };
        let v3 = FxVertex3D { pos: p(ax, bz), normal: norm, uv, color: col };
        fx_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    };
    // 4 L-shaped corners
    emit_strip(x0, z0, x0 + a, z0 + thick);
    emit_strip(x0, z0, x0 + thick, z0 + a);

    emit_strip(x1 - a, z0, x1, z0 + thick);
    emit_strip(x1 - thick, z0, x1, z0 + a);

    emit_strip(x0, z1 - thick, x0 + a, z1);
    emit_strip(x0, z1 - a, x0 + thick, z1);

    emit_strip(x1 - a, z1 - thick, x1, z1);
    emit_strip(x1 - thick, z1 - a, x1, z1);
}

fn push_target_reticle_3d(
    fx_add_verts: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    col: [f32; 4],
    angle: f32,
) {
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let t_w = (radius * 0.14).max(0.025);
    for i in 0..4 {
        let a = angle + i as f32 * std::f32::consts::FRAC_PI_2;
        let dir = Vec3::new(a.cos(), 0.0, a.sin());
        let perp = Vec3::new(-dir.z, 0.0, dir.x) * t_w;
        let p_in = center + dir * (radius * 0.42);
        let p_out = center + dir * radius;
        let v0 = FxVertex3D { pos: (p_in - perp).to_array(), normal: norm, uv, color: col };
        let v1 = FxVertex3D { pos: (p_out - perp).to_array(), normal: norm, uv, color: col };
        let v2 = FxVertex3D { pos: (p_out + perp).to_array(), normal: norm, uv, color: col };
        let v3 = FxVertex3D { pos: (p_in + perp).to_array(), normal: norm, uv, color: col };
        fx_add_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_parabolic_arc(
    fx_add_verts: &mut Vec<FxVertex3D>,
    p0: Vec3,
    p1: Vec3,
    cam_forward: Vec3,
    arc_h: f32,
    segs: usize,
    width: f32,
    col: [f32; 4],
    time_f: f32,
) {
    for i in 0..segs {
        let t0 = i as f32 / segs as f32;
        let t1 = (i + 1) as f32 / segs as f32;
        let a = p0.lerp(p1, t0) + Vec3::Y * ((t0 * std::f32::consts::PI).sin() * arc_h);
        let b = p0.lerp(p1, t1) + Vec3::Y * ((t1 * std::f32::consts::PI).sin() * arc_h);
        let pulse = 0.55 + 0.45 * (t0 * 6.0 - time_f * 5.0).sin();
        push_beam_segment(
            fx_add_verts,
            a,
            b,
            cam_forward,
            width,
            [col[0], col[1], col[2], col[3] * pulse],
        );
    }
}

fn push_quad_billboard(
    fx_verts: &mut Vec<FxVertex3D>,
    center: Vec3,
    half_w: f32,
    half_h: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    col: [f32; 4],
) {
    let rx = cam_right * half_w;
    let uy = cam_up * half_h;
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let p00 = center - rx - uy;
    let p10 = center + rx - uy;
    let p11 = center + rx + uy;
    let p01 = center - rx + uy;
    let v00 = FxVertex3D { pos: p00.to_array(), normal: norm, uv, color: col };
    let v10 = FxVertex3D { pos: p10.to_array(), normal: norm, uv, color: col };
    let v11 = FxVertex3D { pos: p11.to_array(), normal: norm, uv, color: col };
    let v01 = FxVertex3D { pos: p01.to_array(), normal: norm, uv, color: col };
    fx_verts.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
}

fn push_diamond_billboard(
    fx_verts: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    col: [f32; 4],
) {
    let norm = [0.0, 1.0, 0.0];
    let uv = [0.0, 0.0];
    let pt = FxVertex3D { pos: (center + cam_up * radius).to_array(), normal: norm, uv, color: col };
    let pr = FxVertex3D { pos: (center + cam_right * radius).to_array(), normal: norm, uv, color: col };
    let pb = FxVertex3D { pos: (center - cam_up * radius).to_array(), normal: norm, uv, color: col };
    let pl = FxVertex3D { pos: (center - cam_right * radius).to_array(), normal: norm, uv, color: col };
    fx_verts.extend_from_slice(&[pt, pr, pb, pt, pb, pl]);
}

/// 3x5 compact bitmap glyphs for uppercase HUD badges like `"PRIMARY"`, `"HTNK"`, `"E1"`.
fn glyph_3x5(ch: char) -> [u8; 5] {
    match ch.to_ascii_uppercase() {
        'A' => [0b010, 0b101, 0b111, 0b101, 0b101],
        'B' => [0b110, 0b101, 0b110, 0b101, 0b110],
        'C' => [0b011, 0b100, 0b100, 0b100, 0b011],
        'D' => [0b110, 0b101, 0b101, 0b101, 0b110],
        'E' => [0b111, 0b100, 0b110, 0b100, 0b111],
        'F' => [0b111, 0b100, 0b110, 0b100, 0b100],
        'G' => [0b111, 0b100, 0b101, 0b101, 0b111],
        'H' => [0b101, 0b101, 0b111, 0b101, 0b101],
        'I' => [0b111, 0b010, 0b010, 0b010, 0b111],
        'J' => [0b001, 0b001, 0b001, 0b101, 0b111],
        'K' => [0b101, 0b101, 0b110, 0b101, 0b101],
        'L' => [0b100, 0b100, 0b100, 0b100, 0b111],
        'M' => [0b101, 0b111, 0b101, 0b101, 0b101],
        'N' => [0b111, 0b101, 0b101, 0b101, 0b101],
        'O' => [0b111, 0b101, 0b101, 0b101, 0b111],
        'P' => [0b111, 0b101, 0b111, 0b100, 0b100],
        'Q' => [0b111, 0b101, 0b101, 0b111, 0b001],
        'R' => [0b110, 0b101, 0b110, 0b101, 0b101],
        'S' => [0b111, 0b100, 0b111, 0b001, 0b111],
        'T' => [0b111, 0b010, 0b010, 0b010, 0b010],
        'U' => [0b101, 0b101, 0b101, 0b101, 0b111],
        'V' => [0b101, 0b101, 0b101, 0b101, 0b010],
        'W' => [0b101, 0b101, 0b101, 0b111, 0b101],
        'X' => [0b101, 0b101, 0b010, 0b101, 0b101],
        'Y' => [0b101, 0b101, 0b010, 0b010, 0b010],
        'Z' => [0b111, 0b001, 0b010, 0b100, 0b111],
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '~' => [0b000, 0b010, 0b101, 0b000, 0b000],
        '_' => [0b000, 0b000, 0b000, 0b000, 0b111],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        '+' => [0b000, 0b010, 0b111, 0b010, 0b000],
        '*' => [0b101, 0b010, 0b111, 0b010, 0b101],
        '!' => [0b010, 0b010, 0b010, 0b000, 0b010],
        '%' => [0b101, 0b001, 0b010, 0b100, 0b101],
        '.' => [0b000, 0b000, 0b000, 0b000, 0b010],
        ':' => [0b000, 0b010, 0b000, 0b010, 0b000],
        '/' => [0b001, 0b001, 0b010, 0b100, 0b100],
        '[' => [0b110, 0b100, 0b100, 0b100, 0b110],
        ']' => [0b011, 0b001, 0b001, 0b001, 0b011],
        '|' => [0b010, 0b010, 0b010, 0b010, 0b010],
        _ => [0b000; 5],
    }
}

#[allow(dead_code)]
fn push_bitmap_text_3d(
    fx_add_verts: &mut Vec<FxVertex3D>,
    text: &str,
    center: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    px: f32,
    col: [f32; 4],
) {
    let chars: Vec<char> = text.chars().collect();
    let total_w = chars.len() as f32 * (4.0 * px) - px;
    let start_x = -total_w * 0.5;
    for (ci, &ch) in chars.iter().enumerate() {
        let rows = glyph_3x5(ch);
        let cx_base = start_x + ci as f32 * 4.0 * px;
        for (ry, &bits) in rows.iter().enumerate() {
            let py = (2.0 - ry as f32) * px;
            for rx in 0..3 {
                if (bits & (1 << (2 - rx))) != 0 {
                    let pos = center
                        + cam_right * (cx_base + (rx as f32 + 0.5) * px)
                        + cam_up * py;
                    push_quad_billboard(
                        fx_add_verts,
                        pos,
                        px * 0.48,
                        px * 0.48,
                        cam_right,
                        cam_up,
                        col,
                    );
                }
            }
        }
    }
}
