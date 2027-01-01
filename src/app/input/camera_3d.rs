//! Interactive 3D orbital/free-camera state and input helpers for the toggleable 3D tactical view.

use crate::app::AppState;
use crate::app::presentation::frame::ObjectRecord;
use crate::map::entities::EntityCategory;
use crate::map::terrain::ELEVATION_TO_WORLD;
use crate::render::world_3d::sample_terrain_world_y;
use crate::sim::game_entity::GameEntity;
use crate::sim::command::FpsInput;
use crate::ui::main_menu_dialogs::options::PilotTuning;
use super::control_modes::{network_crew, pilot_source};
use super::commands::schedule_fps_input;
use glam::{Mat4, Vec3, Vec4};
use std::f32::consts::{FRAC_PI_4, TAU};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::control_modes::{PlayMode, play_mode};

const DEFAULT_YAW: f32 = FRAC_PI_4;
const DEFAULT_PITCH: f32 = 0.523_598_8; // Exact 30-degree dimetric RA2 tilt
const DEFAULT_DISTANCE: f32 = 24.0;
const ORBIT_DRAG_THRESHOLD_PX: f32 = 5.0;
const MIN_PITCH: f32 = 0.14;
const MAX_PITCH: f32 = 1.44;
const MIN_DISTANCE: f32 = 4.0;
const MAX_DISTANCE: f32 = 520.0;
const ORBIT_SENSITIVITY: f32 = 0.0065;
const PAN_SPEED_CELLS_PER_SEC: f32 = 28.0;
const YAW_KEY_SPEED_RAD_PER_SEC: f32 = 1.8;
pub(crate) const FPS_PIP_RADAR_W: f32 = 300.0;
pub(crate) const FPS_PIP_RADAR_H: f32 = 210.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct FpsPipHudLayout {
    pub(crate) scale: f32,
    pub(crate) rad_x0: f32,
    pub(crate) rad_y0: f32,
    pub(crate) rad_x1: f32,
    pub(crate) rad_y1: f32,
    pub(crate) rad_w: f32,
    pub(crate) rad_h: f32,
    pub(crate) ic_x0: f32,
    pub(crate) ic_x1: f32,
    pub(crate) st_x0: f32,
    pub(crate) st_x1: f32,
    pub(crate) card_y0: f32,
    pub(crate) card_y1: f32,
    pub(crate) cameo_pos: [f32; 2],
    pub(crate) cameo_size: [f32; 2],
    pub(crate) hp_bar_x0: f32,
    pub(crate) hp_bar_x1: f32,
    pub(crate) hp_bar_y0: f32,
    pub(crate) hp_bar_y1: f32,
    pub(crate) bar2_y0: f32,
    pub(crate) bar2_y1: f32,
}

/// Resolution-independent bottom-left HUD & 2D PiP minimap geometry in frame pixels.
pub(crate) fn fps_pip_hud_layout(viewport_rect: [u32; 4]) -> FpsPipHudLayout {
    let vx0 = viewport_rect[0] as f32;
    let vy0 = viewport_rect[1] as f32;
    let vp_w = viewport_rect[2].max(1) as f32;
    let vp_h = viewport_rect[3].max(1) as f32;
    let s = (vp_h / 900.0).min(vp_w / 1380.0).clamp(0.58, 1.15);
    let rad_w = (FPS_PIP_RADAR_W * s).round();
    let rad_h = (FPS_PIP_RADAR_H * s).round();
    let margin = (14.0 * s).round().max(8.0);
    let rad_x0 = vx0 + margin;
    let rad_y1 = vy0 + vp_h - margin;
    let rad_y0 = rad_y1 - rad_h;
    let rad_x1 = rad_x0 + rad_w;
    let card_gap = (15.0 * s).round().max(11.0);
    let card_h = (74.0 * s).round().max(52.0);
    let card_y1 = rad_y0 - card_gap;
    let card_y0 = card_y1 - card_h;
    let cameo_w = (68.0 * s).round().max(42.0);
    let ic_x0 = rad_x0;
    let ic_x1 = ic_x0 + cameo_w;
    let st_x0 = ic_x1 + (4.0 * s).round().max(3.0);
    let st_x1 = rad_x1;
    let pad = (4.0 * s).round().max(2.0);
    let cameo_pos = [ic_x0 + pad, card_y0 + pad];
    let cameo_size = [(cameo_w - pad * 2.0).max(20.0), (card_h - pad * 2.0).max(20.0)];
    let hp_bar_x0 = st_x0 + (10.0 * s).round().max(6.0);
    let hp_bar_x1 = (st_x1 - (8.0 * s).round().max(5.0)).max(hp_bar_x0 + 16.0);
    let bar_h = (7.0 * s).round().max(5.0);
    let bar2_y1 = card_y1 - (5.0 * s).round().max(4.0);
    let bar2_y0 = bar2_y1 - (4.0 * s).round().max(3.0);
    let hp_bar_y1 = bar2_y0 - (12.0 * s).round().max(9.0);
    let hp_bar_y0 = hp_bar_y1 - bar_h;
    FpsPipHudLayout {
        scale: s,
        rad_x0,
        rad_y0,
        rad_x1,
        rad_y1,
        rad_w,
        rad_h,
        ic_x0,
        ic_x1,
        st_x0,
        st_x1,
        card_y0,
        card_y1,
        cameo_pos,
        cameo_size,
        hp_bar_x0,
        hp_bar_x1,
        hp_bar_y0,
        hp_bar_y1,
        bar2_y0,
        bar2_y1,
    }
}


#[derive(Debug, Clone)]
pub(crate) struct KillFeedEntry {
    pub label: String,
    pub points: i32,
    pub born: f64,
    pub headshot: bool,
    pub human_kill: bool,
}

/// A shot queues an impulse. Its first frame stays on the accepted ray;
/// later frames share the same raised line of sight for drawing and shooting.
#[derive(Debug, Default, Clone, Copy)]
struct Recoil {
    lift: f32,
    impulse: f32,
    recovery: f32,
}

impl Recoil {
    fn advance(&mut self, dt: f32) {
        if self.lift == 0.0 && self.impulse == 0.0 {
            return;
        }
        // Closed-form difference of two exponentials. No accumulated camera
        // drift, even when a second round fires before the first settles.
        let slow = (-self.recovery * dt).exp();
        let fast = (-95.0 * dt).exp();
        self.lift = self.lift * slow + self.impulse * (slow - fast);
        self.impulse *= fast;
        if self.lift + self.impulse < 0.00001 {
            *self = Self::default();
        }
    }
}

/// Free-camera state for the 3D perspective tactical pass (`F3` toggle).
#[derive(Debug, Clone)]
pub(crate) struct Camera3DState {
    pub(crate) enabled: bool,
    /// Focus point on the map in continuous cell coordinates `(rx, ry)`.
    pub(crate) target_cell: [f32; 2],
    /// Orbit azimuth in radians (`PI/4` looks toward NW along classic RA2 isometric axis).
    pub(crate) yaw: f32,
    /// Elevation angle above the ground plane in radians.
    pub(crate) pitch: f32,
    /// Distance in world cell units from `target` to the camera eye.
    pub(crate) distance: f32,
    pub(crate) orbit_dragging: bool,
    pub(crate) pan_dragging: bool,
    right_press_anchor: Option<[f32; 2]>,
    last_drag_cursor: Option<[f32; 2]>,
    last_step_secs: Option<f64>,
    /// Whether 3D Shroud / Fog of War concealment is enabled (`F6` toggle).
    pub(crate) fog_enabled: bool,
    /// Whether floating 3D enemy damage numbers (`-XX`) are displayed (`F7` toggle).
    pub(crate) damage_popups_enabled: bool,
    /// Whether 3D RTS camera movement/rotation is locked (`~` in non-FPS 3D mode),
    /// freezing the viewport and restoring 2D RTS keyboard shortcuts.
    pub(crate) rts_view_locked: bool,
    /// Constant terrain level captured when locking 3D RTS view (`~`) so 2D XY panning
    /// glides smoothly without vertical jumping or height-feedback oscillation.
    pub(crate) rts_locked_level: f32,
    /// Whether non-FPS 3D view uses Orthographic/Isometric projection (`F4` toggle; false = Perspective).
    pub(crate) ortho_projection: bool,
    /// Track left/right button holds in locked 3D RTS mode so holding LMB+RMB simultaneously
    /// lets the player drag-orbit to a new angle and keep it locked upon release.
    left_held_locked: bool,
    right_held_locked: bool,
    locked_chord_consumed_left: bool,
    locked_chord_consumed_right: bool,
    // Standalone 3D FPS mode (`V` key)
    pub(crate) fps_active: bool,
    pub(crate) pilot_tuning: PilotTuning,
    pub(crate) fps_hud_radar_visible: bool,
    pub(crate) fps_unit_id: Option<u64>,
    /// Local HUD only. Never enters network commands or the simulation checksum.
    pub(crate) unit_help_open: bool,
    /// Standalone Minecraft shaderpack settings page (`F8` toggles).
    pub(crate) mc_shader_ui_open: bool,
    pub(crate) mc_shader_drag_row: Option<usize>,
    /// Current `shaders.properties` subscreen (`None` = root screen).
    pub(crate) mc_shader_iris_screen: Option<String>,
    /// Scroll offset inside a real Iris shaderpack screen.
    pub(crate) mc_shader_iris_scroll: usize,
    pub(crate) fps_unit_owner: Option<String>,
    /// Host container id + kind when the piloted entity is garrisoned inside a building, bunker, or transport.
    pub(crate) fps_garrison_host_id: Option<u64>,
    pub(crate) fps_embarked_kind: Option<crate::sim::world::FpsEmbarkedKind>,
    pub(crate) fps_yaw: f32,
    pub(crate) fps_pitch: f32,
    recoil: Recoil,
    pub(crate) fps_eye_offset_y: f32,
    pub(crate) fps_base_world_y: Option<f32>,
    pub(crate) fps_ghost_y_offset: f32,
    ghost_fov: f32,
    /// The tactical map preserves the pilot seat and the synchronized claim.
    pub(super) pilot_map: bool,
    /// Candidate on the last presented ghost card, plus whether it was aimed.
    pub(crate) ghost_target: Option<(u64, bool)>,
    pub(crate) fps_free_cursor_look: bool,
    pub(crate) fps_third_person: bool,
    pub(crate) fps_ads_held: bool,
    pub(crate) fps_firing_held: bool,
    last_fps_look_cursor: Option<[f32; 2]>,
    fps_last_mouselook_secs: f64,
    fps_last_move_emit_secs: f64,
    fps_last_fire_secs: f64,
    pub(crate) pending_trigger: Option<(u64, f64, f32, f32)>,
    pub(crate) arm_fire_pose: bool,
    pub(crate) fire_pose_drawn: bool,
    pub(crate) rendered_heading: Option<(u64, f32, f32)>,
    fps_last_harvest_secs: f64,
    pub(crate) fps_was_moving_keys: bool,
    pub(crate) fps_last_shot_secs: f64,
    pub(crate) fps_hitmarker_until_secs: f64,
    pub(crate) fps_hit_was_kill: bool,
    pub(crate) fps_last_hit_damage: i32,
    pub(crate) fps_damage_flash_until_secs: f64,
    pub(crate) fps_blast_shake: (f64, f32),
    pub(crate) fps_prev_hp_unit: Option<(u64, i32)>,
    pub(crate) fps_prev_vet_rank: Option<(u64, crate::sim::combat::veterancy::VeterancyRank)>,
    pub(crate) fps_promote_banner: Option<(crate::sim::combat::veterancy::VeterancyRank, f64)>,
    pub(crate) fps_last_seen_impact_seq: u64,
    pub(crate) fps_last_seen_damage_seq: u64,
    /// `(dir_to_attacker_xz, expires_at_secs, damage_amount)`
    pub(crate) fps_damage_indicators: Vec<(Vec3, f64, i32)>,
    pub(crate) fps_damage_popups: Vec<(Vec3, i32, bool, f64)>,
    pub(crate) fps_kill_feed: Vec<KillFeedEntry>,
    pub(crate) fps_total_score: i32,
    pub(crate) fps_last_score_secs: f64,
    pub(crate) fps_pending_tracers: Vec<(Vec3, Vec3, [f32; 3], bool)>,
    pub(crate) fps_pip_zoom: f32,
    pub(crate) fps_unit_type_upper: String,
    pub(crate) fps_unit_is_deployed: bool,
    pub(crate) fps_unit_is_structure: bool,
    pub(crate) fps_unit_is_transport: bool,
    pub(crate) fps_unit_air_capable: bool,
    pub(crate) fps_unit_manual_vtol_capable: bool,
    pub(crate) fps_unit_air_landed: bool,
    pub(crate) fps_smooth_body_yaw: f32,
    pub(crate) fps_smooth_aim_yaw: f32,
    pub(crate) fps_smooth_turn_bank: f32,
    pub(crate) fps_smooth_pitch_lean: f32,
    pub(crate) fps_cleg_last_warp_secs: f64,
    /// Recovery time for the next chrono-walk step, scaled by the distance of
    /// the last successful hop (`fps_chrono_walk_cooldown_secs`).
    pub(crate) fps_cleg_cooldown_secs: f64,
    /// Last C4 building the FPS fire button ordered the unit to walk to, so a
    /// held trigger does not re-issue `Command::PlantC4` every shot interval.
    pub(crate) fps_c4_order_target: Option<u64>,
    pub(crate) fps_shot_count: u32,
    pub(crate) fps_use_model_fp: bool,
    pub(crate) fps_fp_eye_local: Option<Vec3>,
    /// Terrain guard for a calibrated underslung camera, in world coordinates.
    pub(crate) air_camera_floor: Option<f32>,
    pub(crate) fixed_wing_pose: bool,
    pub(crate) fps_fp_ads_eye_local: Option<Vec3>,
    pub(crate) fps_fp_anchor_turret: bool,
    pub(crate) fps_fp_turret_offset_vxl: f32,
    pub(crate) fps_fp_clip_head_z: Option<f32>,
    pub(crate) fps_fp_near: f32,
    pub(crate) fps_fp_follow_pitch: bool,
    pub(crate) fps_vm_ads_t: f32,
    // Foreground rigs render in a separate projection. Keep their local
    // sockets through input so a turn or scope change cannot reuse an old ray.
    pub(crate) fps_local_ports: Option<(Vec3, Option<Vec3>)>,
    pub(crate) fps_vm_muzzle_world: Option<Vec3>,
    pub(crate) fps_vm_muzzle_alt_world: Option<Vec3>,
    pub(crate) fps_vm_muzzle_third_world: Option<Vec3>,
    pub(crate) muzzle_turret_index: Option<i32>,
    pub(crate) fps_magnet_active: bool,
    pub(crate) fps_magnet_target_world: Option<Vec3>,
    pub(crate) fps_magnet_next_emit_secs: f64,
    last_sent_direct_move: Option<(f32, f32, u16)>,
    last_sent_turn_for_shot: bool,
    last_sent_firing_held: Option<bool>,
    // Client-only intent. An accepted source assignment owns the actual camera.
    pending_network_actor: Option<(Option<u64>, u64)>,
    network_move_frame: Option<u32>,
    network_fire_frame: Option<u32>,
    network_shot_seen: Option<u32>,
    /// Live tight world-space solid AABBs `(min, max)` computed from rendered 3D models (VXL/GLB/SHP).
    pub(crate) entity_world_bounds: std::collections::HashMap<u64, ([f32; 3], [f32; 3])>,
    pub(crate) fps_cover: std::sync::Arc<crate::sim::world::FpsCover>,
    /// Cached entity-local AABB offsets `(min_off, max_off)` synced to `Simulation` for FPS bullets.
    pub(crate) entity_local_bounds: std::collections::HashMap<u64, ([f32; 3], [f32; 3])>,
}

impl Default for Camera3DState {
    fn default() -> Self {
        Self {
            enabled: false,
            target_cell: [32.0, 32.0],
            yaw: DEFAULT_YAW,
            pitch: DEFAULT_PITCH,
            distance: DEFAULT_DISTANCE,
            orbit_dragging: false,
            pan_dragging: false,
            right_press_anchor: None,
            last_drag_cursor: None,
            last_step_secs: None,
            fog_enabled: true,
            damage_popups_enabled: true,
            rts_view_locked: false,
            rts_locked_level: 0.0,
            ortho_projection: false,
            left_held_locked: false,
            right_held_locked: false,
            locked_chord_consumed_left: false,
            locked_chord_consumed_right: false,
            fps_active: false,
            pilot_tuning: PilotTuning::default(),
            fps_hud_radar_visible: true,
            fps_unit_id: None,
            unit_help_open: false,
            mc_shader_ui_open: false,
            mc_shader_drag_row: None,
            mc_shader_iris_screen: None,
            mc_shader_iris_scroll: 0,
            fps_unit_owner: None,
            fps_garrison_host_id: None,
            fps_embarked_kind: None,
            fps_yaw: FRAC_PI_4 + std::f32::consts::PI,
            fps_pitch: -0.08,
            recoil: Recoil::default(),
            fps_eye_offset_y: 0.65,
            fps_base_world_y: None,
            fps_ghost_y_offset: 0.0,
            ghost_fov: 62.0,
            pilot_map: false,
            ghost_target: None,
            fps_free_cursor_look: true,
            fps_third_person: false,
            fps_ads_held: false,
            fps_firing_held: false,
            last_fps_look_cursor: None,
            fps_last_mouselook_secs: -10.0,
            fps_last_move_emit_secs: 0.0,
            fps_last_fire_secs: 0.0,
            pending_trigger: None,
            arm_fire_pose: false,
            fire_pose_drawn: false,
            rendered_heading: None,
            fps_last_harvest_secs: 0.0,
            fps_was_moving_keys: false,
            fps_last_shot_secs: -10.0,
            fps_hitmarker_until_secs: -10.0,
            fps_hit_was_kill: false,
            fps_last_hit_damage: 0,
            fps_damage_flash_until_secs: -10.0,
            fps_blast_shake: (-10.0, 0.0),
            fps_prev_hp_unit: None,
            fps_prev_vet_rank: None,
            fps_promote_banner: None,
            fps_last_seen_impact_seq: 0,
            fps_last_seen_damage_seq: 0,
            fps_damage_indicators: Vec::new(),
            fps_damage_popups: Vec::new(),
            fps_kill_feed: Vec::new(),
            fps_total_score: 0,
            fps_last_score_secs: -10.0,
            fps_pending_tracers: Vec::new(),
            fps_pip_zoom: 1.0,
            fps_unit_type_upper: String::new(),
            fps_unit_is_deployed: false,
            fps_unit_is_structure: false,
            fps_unit_is_transport: false,
            fps_unit_air_capable: false,
            fps_unit_manual_vtol_capable: false,
            fps_unit_air_landed: false,
            fps_smooth_body_yaw: FRAC_PI_4 + std::f32::consts::PI,
            fps_smooth_aim_yaw: FRAC_PI_4 + std::f32::consts::PI,
            fps_smooth_turn_bank: 0.0,
            fps_smooth_pitch_lean: 0.0,
            fps_cleg_last_warp_secs: -10.0,
            fps_cleg_cooldown_secs: 0.25,
            fps_c4_order_target: None,
            fps_shot_count: 0,
            fps_use_model_fp: true,
            fps_fp_eye_local: None,
            air_camera_floor: None,
            fixed_wing_pose: false,
            fps_fp_ads_eye_local: None,
            fps_fp_anchor_turret: false,
            fps_fp_turret_offset_vxl: 0.0,
            fps_fp_clip_head_z: None,
            fps_fp_near: 0.035,
            fps_fp_follow_pitch: true,
            fps_vm_ads_t: 0.0,
            fps_local_ports: None,
            fps_vm_muzzle_world: None,
            fps_vm_muzzle_alt_world: None,
            fps_vm_muzzle_third_world: None,
            muzzle_turret_index: None,
            fps_magnet_active: false,
            fps_magnet_target_world: None,
            fps_magnet_next_emit_secs: 0.0,
            last_sent_direct_move: None,
            last_sent_turn_for_shot:false,
            last_sent_firing_held: None,
            pending_network_actor: None,
            network_move_frame: None,
            network_fire_frame: None,
            network_shot_seen: None,
            entity_world_bounds: std::collections::HashMap::new(),
            fps_cover: Default::default(),
            entity_local_bounds: std::collections::HashMap::new(),
        }
    }
}

#[inline]
fn shortest_angle_diff(from: f32, to: f32) -> f32 {
    (to - from + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI
}

#[inline]
fn shot_aligned(aim: f32, simulation: f32, rendered: f32) -> bool {
    // Half a 32-direction voxel step plus rounding of the quantised facing.
    let tolerance = std::f32::consts::PI / 32.0 + 0.003;
    shortest_angle_diff(simulation, aim).abs() <= tolerance
        && shortest_angle_diff(rendered, aim).abs() <= tolerance
}

/// Put the foreground socket at arm's reach on its exact screen ray.
/// The rows of the world VP carry the horizontal and vertical focal scales,
/// including ADS. Keeping the launch close avoids shooting through a wall
/// just because the foreground GLB was authored at a larger scale.
pub(crate) fn viewmodel_port_world(
    view_pos: Vec3, eye: Vec3, vp: Mat4, aspect: f32, max_depth: f32,
) -> Option<Vec3> {
    if !view_pos.is_finite() || view_pos.z >= -0.04 {
        return None;
    }
    let ndc = crate::render::world_3d::viewmodel_projection(aspect).project_point3(view_pos);
    let x = vp.row(0).truncate();
    let y = vp.row(1).truncate();
    let forward = vp.row(3).truncate();
    let ray = forward + x * (ndc.x / x.length_squared()) + y * (ndc.y / y.length_squared());
    let depth = (-view_pos.z * 0.23).clamp(0.16, 0.42).min(max_depth.max(0.01));
    let port = eye + ray * depth;
    port.is_finite().then_some(port)
}

fn lerp_angle_rad(cur: f32, target: f32, alpha: f32) -> f32 {
    (cur + shortest_angle_diff(cur, target) * alpha.clamp(0.0, 1.0)).rem_euclid(TAU)
}

impl Camera3DState {
    pub(crate) fn is_sniper_unit(&self) -> bool {
        matches!(self.fps_unit_type_upper.as_str(), "SNIPE" | "VIRUS")
    }
    pub(crate) fn fps_pip_crop_size(&self, rw: u32, rh: u32) -> (u32, u32) {
        let rw_f = rw.max(1) as f32;
        let rh_f = rh.max(1) as f32;
        let base_w = 640.0_f32;
        let base_h = 448.0_f32;
        let min_zoom = (base_w / rw_f).max(base_h / rh_f);
        let eff_zoom = self.fps_pip_zoom.clamp(0.45, 2.5).max(min_zoom).min(2.5);
        let sc_w = ((base_w / eff_zoom).round() as u32).clamp(1, rw.max(1));
        let sc_h = ((base_h / eff_zoom).round() as u32).clamp(1, rh.max(1));
        (sc_w, sc_h)
    }

    fn zoom_ghost(&mut self, lines: f32) {
        if lines.is_finite() && self.fps_active && self.fps_unit_id.is_none() {
            self.ghost_fov = (self.ghost_fov * 0.88_f32.powf(lines)).clamp(18.0, 92.0);
        }
    }

    /// Raw capture and unlocked RMB drag have different pixel scales, but
    /// use the same independent hip-fire / ADS preferences and pitch sign.
    fn pilot_mouse_look(&mut self, dx: f32, dy: f32, drag: bool) {
        let (yaw, pitch) = if drag {
            (0.0048, 0.0042)
        } else {
            let base = if !self.fps_ads_held {
                0.0034
            } else if self.is_sniper_unit() {
                0.0009
            } else {
                0.0017
            };
            (base, base)
        };
        let scale = f32::from(if self.fps_ads_held {
            self.pilot_tuning.ads
        } else {
            self.pilot_tuning.look
        }) / 100.0;
        self.fps_yaw = (self.fps_yaw + dx * yaw * scale).rem_euclid(TAU);
        let vertical = if self.pilot_tuning.invert == 0 { -dy } else { dy };
        self.turn_pitch(vertical * pitch * scale);
        self.fps_last_mouselook_secs = self.last_step_secs.unwrap_or(0.0);
    }

    fn turn_pitch(&mut self, delta: f32) {
        let min = if self.fps_unit_id.is_none() { -1.48 } else { -0.78 };
        // Pulling down consumes the kick first. Auto-recovery may only
        // remove the uncorrected lift, never push the sight below the aim.
        let pull = (-delta).clamp(0.0, self.recoil.lift);
        if pull > 0.0 {
            self.recoil.impulse *= 1.0 - pull / self.recoil.lift;
            self.recoil.lift -= pull;
        }
        self.fps_pitch = (self.fps_pitch + (delta + pull)).clamp(min, 0.92);
        self.recoil.lift = self.recoil.lift.min(0.92 - self.fps_pitch);
    }

    fn kick_for_shot(&mut self, gunner: Option<crate::sim::world::GunnerShot>) {
        use crate::sim::world::GunnerShot;
        let kind = self.fps_unit_type_upper.as_str();
        let (impulse, recovery) = match gunner {
            Some(GunnerShot::Sniper | GunnerShot::Virus) => (0.014, 11.0),
            Some(GunnerShot::Heavy) => (0.018, 9.0),
            Some(GunnerShot::Rifle | GunnerShot::Flak) => (0.004, 16.0),
            Some(_) => return,
            None => match kind {
                "SNIPE" | "VIRUS" => (0.014, 11.0),
                "APOC" | "HTNK" | "MTNK" | "LTNK" | "TNKD" | "SCHP" => (0.018, 9.0),
                "YTNK" | "BFRT" | "HTK" => (0.003, 20.0),
                "DRED" | "DREAD" | "VLAD" | "V3" | "BSUB" | "SUB" | "ZEP" | "CARRIER"
                | "CAOS" | "TELE" | "MIND" | "DLPH" | "FV" | "SPY" | "ENGINEER"
                | "SENGINEER" | "YENGINEER" | "ENGI" | "" => return,
                _ if crate::sim::world::fps_specials_a::contact_only(kind)
                    || fps_tracer_style_for_type(kind).1 => return,
                _ if self.fps_unit_is_deployed => (0.003, 19.0),
                _ => (0.005, 16.0),
            },
        };
        let ads = if self.fps_ads_held { if self.is_sniper_unit() { 0.32 } else { 0.55 } } else { 1.0 };
        let gain = ads * if self.fps_third_person { 0.65 } else { 1.0 };
        let cap = (0.018_f32 * gain - self.recoil.lift).max(0.);
        self.recoil.impulse = (self.recoil.impulse + impulse * gain).min(cap);
        self.recoil.recovery = recovery;
    }

    pub(crate) fn reset_angles(&mut self) {
        self.yaw = DEFAULT_YAW;
        self.pitch = DEFAULT_PITCH;
        self.distance = DEFAULT_DISTANCE;
    }

    /// Reset 3D/FPS camera & feedback when starting or replacing a match so startup always begins in 2D.
    pub(crate) fn reset_for_world_start(&mut self) {
        self.enabled = false;
        self.rts_view_locked = false;
        self.fps_active = false;
        self.fps_unit_id = None;
        self.unit_help_open = false;
        self.mc_shader_ui_open = false;
        self.mc_shader_drag_row = None;
        self.fps_unit_owner = None;
        self.fps_base_world_y = None;
        self.fps_ghost_y_offset = 0.0;
        self.ghost_fov = 62.0;
        self.pilot_map = false;
        self.ghost_target = None;
        self.fps_was_moving_keys = false;
        self.fps_unit_is_structure = false;
        self.fps_c4_order_target = None;
        self.pending_network_actor = None;
        self.reset_network_inputs();
        self.clear_drag();
        self.reset_fps_feedback();
    }
    fn reset_network_inputs(&mut self) {
        self.last_sent_direct_move = None;
        self.last_sent_firing_held = None;
        self.network_move_frame = None;
        self.network_fire_frame = None;
        self.network_shot_seen = None;
    }

    pub(crate) fn reset_fps_feedback(&mut self) {
        self.fps_last_mouselook_secs = -10.0;
        self.fps_last_shot_secs = -10.0;
        self.fps_hitmarker_until_secs = -10.0;
        self.fps_hit_was_kill = false;
        self.fps_last_hit_damage = 0;
        self.fps_damage_flash_until_secs = -10.0;
        self.fps_prev_hp_unit = None;
        self.fps_prev_vet_rank = None;
        self.fps_promote_banner = None;
        self.fps_last_seen_impact_seq = 0;
        self.fps_last_seen_damage_seq = 0;
        self.fps_damage_indicators.clear();
        self.fps_damage_popups.clear();
        self.fps_kill_feed.clear();
        self.fps_total_score = 0;
        self.fps_last_score_secs = -10.0;
        self.fps_pending_tracers.clear();
        self.fps_shot_count = 0;
    }

    pub(crate) fn clear_drag(&mut self) {
        self.recoil = Recoil::default();
        self.fps_vm_ads_t = 0.0;
        self.orbit_dragging = false;
        self.pan_dragging = false;
        self.right_press_anchor = None;
        self.last_drag_cursor = None;
        self.left_held_locked = false;
        self.right_held_locked = false;
        self.locked_chord_consumed_left = false;
        self.locked_chord_consumed_right = false;
        self.last_fps_look_cursor = None;
        self.fps_ads_held = false;
        self.fps_firing_held = false;
        self.pending_trigger = None;
        self.rendered_heading = None;
        self.arm_fire_pose = false;
        self.fire_pose_drawn = false;
        self.last_sent_firing_held = None;
    }

    pub(crate) fn waiting_for_pilot(&self) -> bool {
        self.pending_network_actor.is_some()
    }

    /// Whether FPS mouselook owns the pointer. `~` releases it to the
    /// interface and the tactical viewport, so a left click then selects,
    /// operates cameos and places a ready building instead of firing.
    pub(crate) fn fps_pointer_captured(&self) -> bool {
        self.enabled && self.fps_active && self.fps_free_cursor_look && !self.mc_shader_ui_open
    }

    /// Forward horizontal direction projected onto XZ plane (unit vector).
    pub(crate) fn flat_forward(&self) -> Vec3 {
        if self.fps_active || self.fps_unit_id.is_some() {
            return Vec3::new(self.fps_yaw.cos(), 0.0, self.fps_yaw.sin()).normalize_or_zero();
        }
        // At yaw = PI/4: camera sits SE (+X, +Z), looking NW (-X, -Z), matching RA2 iso.
        Vec3::new(-self.yaw.cos(), 0.0, -self.yaw.sin()).normalize_or_zero()
    }

    /// Right horizontal direction on XZ plane (unit vector).
    pub(crate) fn flat_right(&self) -> Vec3 {
        let fwd = self.flat_forward();
        Vec3::new(-fwd.z, 0.0, fwd.x).normalize_or_zero()
    }

    /// Compute camera eye position, view matrix, and projection matrix.
    pub(crate) fn flight_body_rotation(&self) -> Mat4 {
        let yaw = Mat4::from_rotation_z(-self.fps_smooth_body_yaw);
        if self.fixed_wing_pose {
            yaw * Mat4::from_rotation_y(self.fps_smooth_pitch_lean)
                * Mat4::from_rotation_x(self.fps_smooth_turn_bank)
        } else {
            yaw
        }
    }

    /// Trigger a short, damped first-person camera shockwave micro-shake from nearby
    /// heavy explosions or artillery blasts (respects user `pilot_tuning.shake` scale).
    pub(crate) fn trigger_blast_shake(&mut self, now_secs: f64, strength: f32) {
        let s = strength.clamp(0.0, 1.0);
        if s <= 0.02 {
            return;
        }
        let prev_rem = ((self.fps_blast_shake.0 - now_secs) / 0.28).clamp(0.0, 1.0) as f32
            * self.fps_blast_shake.1;
        if s >= prev_rem * 0.85 {
            self.fps_blast_shake = (now_secs + 0.28, s);
        }
    }

    pub(crate) fn matrices(
        &self,
        aspect: f32,
        target_level: f32,
    ) -> (Vec3, Vec3, Vec3, Mat4) {
        if self.fps_active || self.fps_unit_id.is_some() {
            let hit_rem = self
                .last_step_secs
                .map_or(0.0_f32, |now| ((self.fps_damage_flash_until_secs - now) / 0.22).clamp(0.0, 1.0) as f32);
            let blast_rem = self.last_step_secs.map_or(0.0_f32, |now| {
                let rem = ((self.fps_blast_shake.0 - now) / 0.28).clamp(0.0, 1.0) as f32;
                rem * rem * self.fps_blast_shake.1
            });
            let shake_rem = (hit_rem + blast_rem * 1.15).min(1.6) * (f32::from(self.pilot_tuning.shake) / 100.0);
            let shake_phase = self.last_step_secs.unwrap_or(0.0) as f32 * 42.0;
            let lift = if self.fps_unit_id.is_some() { self.recoil.lift } else { 0.0 };
            let pitch_eff = (self.fps_pitch + lift).min(0.92) + shake_phase.sin() * 0.0055 * shake_rem;
            let yaw_eff = self.fps_yaw + (shake_phase * 1.37).cos() * 0.0045 * shake_rem;
            let cos_p = pitch_eff.cos();
            let sin_p = pitch_eff.sin();
            let look_dir = Vec3::new(
                cos_p * yaw_eff.cos(),
                sin_p,
                cos_p * yaw_eff.sin(),
            )
            .normalize_or(Vec3::NEG_Z);
            let right = self.flat_right();
            let eye = if self.fps_unit_id.is_some() {
                let base_y = self
                    .fps_base_world_y
                    .unwrap_or(target_level * ELEVATION_TO_WORLD);
                if self.fps_third_person {
                    let shoulder_anchor = Vec3::new(
                        self.target_cell[0],
                        base_y + self.fps_eye_offset_y + 0.50,
                        self.target_cell[1],
                    );
                    let (base_dist, ads_shrink) = if self.fps_unit_is_structure {
                        (3.85, 1.45)
                    } else {
                        (2.75, 1.30)
                    };
                    let dist = base_dist - ads_shrink * self.fps_vm_ads_t;
                    let dist = dist * (f32::from(self.pilot_tuning.distance) / 100.0);
                    let offset = match self.pilot_tuning.shoulder {
                        0 => -0.32,
                        1 => 0.0,
                        _ => 0.32,
                    };
                    let mut p = shoulder_anchor + right * offset - look_dir * dist;
                    let min_y = if look_dir.y > 0.0 {
                        base_y + self.fps_eye_offset_y + 0.25
                    } else if self.fps_unit_is_structure {
                        base_y + 0.85
                    } else {
                        base_y + 0.55
                    };
                    p.y = p.y.max(min_y);
                    p
                } else if self.fps_use_model_fp && let Some(eye_base_vxl) = self.fps_fp_eye_local {
                    let eye_vxl = self
                        .fps_fp_ads_eye_local
                        .map_or(eye_base_vxl, |ads| eye_base_vxl.lerp(ads, self.fps_vm_ads_t));
                    let basis = crate::render::world_3d::vxl_to_world_basis();
                    let eye_off = if self.fps_fp_anchor_turret {
                        let disp = Mat4::from_rotation_z(-self.fps_smooth_body_yaw)
                            .transform_vector3(Vec3::new(self.fps_fp_turret_offset_vxl, 0.0, 0.0));
                        (basis
                            * (Mat4::from_translation(disp)
                                * Mat4::from_rotation_z(-self.fps_smooth_aim_yaw)))
                        .transform_point3(eye_vxl)
                    } else {
                        let body = if self.air_camera_floor.is_some() {
                            self.flight_body_rotation()
                        } else {
                            Mat4::from_rotation_z(-self.fps_yaw)
                        };
                        (basis * body).transform_point3(eye_vxl)
                    };
                    let mut p =
                        Vec3::new(self.target_cell[0], base_y, self.target_cell[1]) + eye_off;
                    // Airframe Z may be negative. Clamp to the ground, not to
                    // a point above the aircraft origin inside the fuselage.
                    p.y = p.y.max(self.air_camera_floor.unwrap_or(base_y + 0.16));
                    p
                } else {
                    let fwd_xz =
                        Vec3::new(self.fps_yaw.cos(), 0.0, self.fps_yaw.sin()).normalize_or_zero();
                    Vec3::new(
                        self.target_cell[0],
                        base_y + self.fps_eye_offset_y,
                        self.target_cell[1],
                    ) + fwd_xz * 0.22
                }
            } else {
                Vec3::new(
                    self.target_cell[0],
                    target_level * ELEVATION_TO_WORLD + 1.6 + self.fps_ghost_y_offset,
                    self.target_cell[1],
                )
            };
            let look_at = eye + look_dir;
            let view = Mat4::look_at_rh(eye, look_at, Vec3::Y);
            let fov_deg = if self.fps_unit_id.is_none() {
                if self.fps_ads_held { 26.0 } else { self.ghost_fov }
            } else {
                let hip = f32::from(self.pilot_tuning.fov);
                let zoom = if self.is_sniper_unit() { 14.0 } else { 26.0 };
                hip + (zoom - hip) * self.fps_vm_ads_t
            };
            let near = if self.fps_unit_id.is_some()
                && !self.fps_third_person
                && self.fps_use_model_fp
                && self.fps_fp_eye_local.is_some()
            {
                self.fps_fp_near.clamp(0.02, 0.10)
            } else {
                0.10
            };
            let proj = Mat4::perspective_rh(
                fov_deg.to_radians(),
                aspect.max(0.1),
                near,
                210.0,
            );
            let up = right.cross(look_dir).normalize_or(Vec3::Y);
            return (eye, right, up, proj * view);
        }
        let target = Vec3::new(
            self.target_cell[0],
            target_level * ELEVATION_TO_WORLD,
            self.target_cell[1],
        );
        let cos_pitch = self.pitch.cos();
        let sin_pitch = self.pitch.sin();
        let offset = Vec3::new(
            self.distance * cos_pitch * self.yaw.cos(),
            self.distance * sin_pitch,
            self.distance * cos_pitch * self.yaw.sin(),
        );
        let eye = target + offset;
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let aspect = aspect.max(0.1);
        let proj = if self.ortho_projection {
            // Match the perspective vertical frustum span at `target` so toggling F4
            // between Perspective and Orthographic/Isometric keeps identical zoom framing.
            let half_h = (self.distance * (42.0_f32.to_radians() * 0.5).tan()).max(1.5);
            let half_w = half_h * aspect;
            let near = -(self.distance * 1.4 + 120.0);
            let far = (self.distance * 4.5 + 380.0).max(420.0);
            Mat4::orthographic_rh(-half_w, half_w, -half_h, half_h, near, far)
        } else {
            let near = (self.distance * 0.0028).clamp(0.35, 3.0);
            let far = (self.distance * 4.5 + 340.0).max(400.0);
            Mat4::perspective_rh(42.0_f32.to_radians(), aspect, near, far)
        };
        let right = self.flat_right();
        let up = right.cross((target - eye).normalize_or(Vec3::NEG_Z)).normalize_or(Vec3::Y);
        (eye, right, up, proj * view)
    }
}

/// The pilot keeps the same network seat and hero on the map. Only the
/// camera is parked; stop any repeating orders before relinquishing input.
fn toggle_pilot_map(state: &mut AppState, source: i8) {
    let entering = !state.match_state.input.camera_3d.pilot_map;
    let attached = state.match_state.sim_runtime.presentation()
        .and_then(|rt| rt.simulation.network_pilot_actor(source));
    if entering {
        if let Some(actor) = attached {
            let cam = &state.match_state.input.camera_3d;
            let facing = cam.last_sent_direct_move
                .map_or_else(|| world_yaw_to_ra2_facing(cam.fps_yaw), |(_, _, facing)| facing);
            let stop = FpsInput::Move { x: 0., z: 0., facing };
            if schedule_fps_input(state, actor, stop).is_none()
                || schedule_fps_input(state, actor, FpsInput::ReleaseFire).is_none()
            {
                return;
            }
        }
        sync_2d_camera_to_target(state);
    } else if let Some(actor) = attached
        && !matches!(state.match_state.input.camera_3d.pending_network_actor, Some((None, _)))
    {
        // Cancel the current route as direct control resumes. A native
        // Move staged later in this turn is reconciled by the input pump.
        let facing = state.match_state.sim_runtime.presentation()
            .and_then(|rt| state.match_state.sim_runtime.frame()?.object(actor)
                .map(|o| o.body_facing_current(rt.simulation.session().binary_frame())))
            .unwrap_or_else(|| world_yaw_to_ra2_facing(state.match_state.input.camera_3d.fps_yaw));
        if schedule_fps_input(state, actor, FpsInput::Move { x: 0., z: 0., facing }).is_none() {
            return;
        }
    }
    let centre = crate::app::input::camera::tactical_centre_cell(state);
    let input = &mut state.match_state.input;
    input.tactical_mouse.cancel_mouse_drag();
    input.tactical_mouse.release();
    input.follow_target = None;
    let cam = &mut input.camera_3d;
    cam.clear_drag();
    cam.last_sent_direct_move = None;
    cam.fps_was_moving_keys = false;
    cam.ghost_target = None;
    cam.last_step_secs = None;
    cam.unit_help_open = false;
    cam.pilot_map = entering;
    cam.enabled = !entering;
    cam.fps_active = !entering;
    cam.fps_free_cursor_look = !entering;
    cam.fog_enabled = true;
    cam.rts_view_locked = false;
    if !entering {
        // A ghost resumes over the inspected area. A live pilot follows
        // its original actor, or reconciles death/transfer on the next tick.
        if cam.fps_unit_id.is_none() {
            cam.target_cell = [f32::from(centre.0) + 0.5, f32::from(centre.1) + 0.5];
        }
    } else {
        super::dispatch::queue_selection_snapshot_command(state, attached.into_iter().collect(), false);
        crate::app::input::messages::post_selection_navigation_text(
            state, "战术地图 · E 附身，V 接管或脱离，F3 返回战场",
        );
    }
    crate::app::input::cursor::reassert_cursor_confinement(state);
    state.platform.window.request_redraw();
}

/// Toggle 3D mode (`F3`) on or off, synchronizing camera focus cleanly between 2D and 3D.
pub(crate) fn toggle_3d_mode(state: &mut AppState) {
    let enabling = !state.match_state.input.camera_3d.enabled;
    if (!enabling || state.match_state.input.camera_3d.pilot_map)
        && let Some(source) = pilot_source(state)
    {
        toggle_pilot_map(state, source);
        return;
    }
    if enabling {
        let (_vx, _vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
        let zoom_2d = state.match_state.input.zoom_level.max(0.25);
        let (wx, wy) = (
            state.match_state.input.camera_x + (vw as f32 * 0.5) / zoom_2d,
            state.match_state.input.camera_y + (vh as f32 * 0.5) / zoom_2d,
        );
        let (rx_i, ry_i) = crate::app::input::camera::tactical_centre_cell(state);
        let ground_lvl_i = state
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|v| v.simulation.resolved_terrain())
            .and_then(|t| t.cell(rx_i, ry_i))
            .map_or(0_i32, |c| i32::from(c.level as i8));
        let lift_px = crate::util::native_x87::adjust_for_z_standard(
            ground_lvl_i * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS,
        ) as f32;
        let (fx, fy) = crate::map::terrain::screen_to_iso(wx, wy + lift_px);
        let tan_half_fov = 21.0_f32.to_radians().tan();
        let aligned_dist = ((vh.max(1) as f32) / (2.0 * tan_half_fov * 42.426_407 * zoom_2d))
            .clamp(MIN_DISTANCE, MAX_DISTANCE);

        let cam = &mut state.match_state.input.camera_3d;
        cam.enabled = true;
        cam.rts_view_locked = false;
        cam.target_cell = [fx + 0.5, fy + 0.5];
        cam.distance = aligned_dist;
        cam.pitch = DEFAULT_PITCH;
        cam.yaw = DEFAULT_YAW;
        cam.clear_drag();
        cam.last_step_secs = None;
        clamp_target_to_map(state);
        sync_2d_camera_to_target(state);
        crate::app::input::messages::post_selection_navigation_text(state, "3D 视角");
        log::info!(
            "3D free-camera enabled at cell ({:.2}, {:.2}), dist={:.1}; right-drag=orbit, right-click=orders, wheel=zoom, WASD/Arrows=pan, Q/E=rotate, Home=reset, F4=proj/view, F5=style, F6=fog, F7=dmg, F8=shaders, F3=2D",
            state.match_state.input.camera_3d.target_cell[0],
            state.match_state.input.camera_3d.target_cell[1],
            state.match_state.input.camera_3d.distance
        );
    } else {
        let target = state.match_state.input.camera_3d.target_cell;
        let target_world_y = sample_terrain_world_y(
            state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|v| v.simulation.resolved_terrain()),
            target[0],
            target[1],
        );
        let lz = ((target_world_y / ELEVATION_TO_WORLD)
            * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
            .round() as i32;
        if state.match_state.input.camera_3d.fps_active {
            exit_fps_roleplay(state, true);
        }
        state.match_state.input.camera_3d.enabled = false;
        state.match_state.input.camera_3d.rts_view_locked = false;
        state.match_state.input.camera_3d.clear_drag();
        let lx = (target[0] * 256.0).round() as i32;
        let ly = (target[1] * 256.0).round() as i32;
        crate::app::input::camera::center_camera_on_lepton_point(state, lx, ly, lz);
        log::info!("3D free-camera disabled (restored 2D isometric view)");
    }
    state.platform.window.request_redraw();
}

/// True when standalone 3D FPS mode owns mouse buttons, scroll, and raw mouselook.
pub(crate) fn is_fps_input_captured(state: &AppState) -> bool {
    state.match_state.input.camera_3d.fps_pointer_captured() && !state.match_state.paused()
}

/// Camera shortcuts are physical keys. In direct control C and Space belong
/// only to the ghost's vertical axis, even if an RTS command shares a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewKey {
    Lock,
    Possession,
    Vertical,
}

impl Camera3DState {
    pub(crate) fn toggle_unit_help(&mut self, pressed: bool, repeat: bool) -> bool {
        if pressed && !repeat {
            self.unit_help_open = !self.unit_help_open;
        }
        true
    }

    pub(crate) fn view_key(&self, key: KeyCode) -> Option<ViewKey> {
        match key {
            KeyCode::Backquote if self.enabled => Some(ViewKey::Lock),
            KeyCode::KeyV => Some(ViewKey::Possession),
            KeyCode::Space | KeyCode::KeyC if self.fps_active => Some(ViewKey::Vertical),
            _ => None,
        }
    }
}

/// The same physical key below Escape locks the active type of 3D camera.
pub(crate) fn toggle_view_lock(state: &mut AppState) {
    if state.match_state.input.camera_3d.fps_active {
        toggle_fps_cursor_unlock(state, true);
    } else {
        toggle_rts_view_lock(state);
    }
}

/// Toggle FPS pointer capture vs free UI cursor (`~` key in FPS mode).
pub(crate) fn toggle_fps_cursor_unlock(state: &mut AppState, post_message: bool) {
    sync_sim_fps_firing_held(state, false);
    let cam = &mut state.match_state.input.camera_3d;
    cam.fps_free_cursor_look = !cam.fps_free_cursor_look;
    let locked = cam.fps_free_cursor_look;
    cam.clear_drag();
    crate::app::input::cursor::reassert_cursor_confinement(state);
    if post_message {
        let msg = if locked { "指针锁定 (~ 解锁)" } else { "指针解锁 (~ 锁定)" };
        crate::app::input::messages::post_selection_navigation_text(state, msg);
    }
    state.platform.window.request_redraw();
}

fn sync_sim_fps_control(state: &mut AppState, unit_id: Option<u64>) {
    if state.match_state.session_mode().is_network() {
        return;
    }
    let viewer_name = crate::app::input::commands::preferred_local_owner_name(state);
    let profile = &state.persistence.options_profile;
    if let Some(rt) = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
    {
        profile.apply_pilot_settings(&mut rt.simulation);
        rt.simulation.set_fps_viewer_name(viewer_name.as_deref());
        if let Some(id) = unit_id {
            rt.simulation.take_fps_unit_control(id, &rt.resources.rules);
        } else {
            rt.simulation.set_fps_controlled_entity(None);
        }
    }
}

/// Toggle bottom-left FPS Cameo + 2D PiP Radar visibility (`M` key in FPS mode).
pub(crate) fn toggle_fps_radar_hud(state: &mut AppState) {
    let cam = &mut state.match_state.input.camera_3d;
    cam.fps_hud_radar_visible = !cam.fps_hud_radar_visible;
    let visible = cam.fps_hud_radar_visible;
    let msg = if visible { "雷达 显示" } else { "雷达 隐藏" };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    state.platform.window.request_redraw();
}

/// Exact 2D top-left world camera `(cam_x, cam_y)` centering the `fps_pip_2d_target`
/// `(sw x sh)` full-resolution buffer directly on the FPS-controlled entity (or target cell).
pub(crate) fn pip_2d_camera_top_left(state: &AppState, sw: f32, sh: f32) -> (f32, f32) {
    let cam_3d = &state.match_state.input.camera_3d;
    let (lx, ly, lz) = if let Some(uid) = cam_3d.fps_unit_id
        && let Some(frame) = state.match_state.sim_runtime.frame()
        && let Some(raw_ent) = frame.object(uid)
        && let Some(ent) = if raw_ent.in_limbo() {
            frame
                .fps_parasite_host(uid)
                .and_then(|hid| frame.object(hid))
        } else {
            Some(raw_ent)
        }
    {
        let pos = &ent.position;
        let wx = pos.rx() as f32 + pos.sub_x().to_num::<f32>() / 256.0;
        let wz = pos.ry() as f32 + pos.sub_y().to_num::<f32>() / 256.0;
        let z_lep = pos.exact_z_leptons().unwrap_or_else(|| {
            i32::from(pos.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
        });
        ((wx * 256.0).round() as i32, (wz * 256.0).round() as i32, z_lep)
    } else {
        let target = cam_3d.target_cell;
        let target_world_y = sample_terrain_world_y(
            state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|v| v.simulation.resolved_terrain()),
            target[0],
            target[1],
        );
        let lz = ((target_world_y / ELEVATION_TO_WORLD)
            * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
            .round() as i32;
        (
            (target[0] * 256.0).round() as i32,
            (target[1] * 256.0).round() as i32,
            lz,
        )
    };
    let world = crate::util::lepton::absolute_leptons_to_screen(lx, ly, lz);
    (
        (world.0 - sw * 0.5).round(),
        (world.1 - sh * 0.5).round(),
    )
}

/// Toggle 3D Shroud / Fog of War (`F6` key) on or off.
pub(crate) fn toggle_3d_fog(state: &mut AppState) {
    if state.match_state.session_mode().is_network() {
        return;
    }
    let cam = &mut state.match_state.input.camera_3d;
    cam.fog_enabled = !cam.fog_enabled;
    let enabled = cam.fog_enabled;
    let msg = if enabled { "黑雾 开 (F6)" } else { "黑雾 关 (F6)" };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    state.platform.window.request_redraw();
}

/// Toggle floating 3D enemy hit damage numbers (`F7` key) on or off.
pub(crate) fn toggle_damage_popups(state: &mut AppState) {
    let cam = &mut state.match_state.input.camera_3d;
    cam.damage_popups_enabled = !cam.damage_popups_enabled;
    let enabled = cam.damage_popups_enabled;
    if !enabled {
        cam.fps_damage_popups.clear();
    }
    let msg = if enabled { "伤害数字 开 (F7)" } else { "伤害数字 关 (F7)" };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    state.platform.window.request_redraw();
}

/// Cycle active 3D rendering style (`F5` key) and persist it immediately for next launch.
pub(crate) fn cycle_render_style_3d(state: &mut AppState) {
    let next = state.persistence.options_profile.render_style_3d.next();
    state.persistence.options_profile.render_style_3d = next;
    crate::app::persistence::options::persist_options_profile(state);
    let label = next.label();
    let msg = format!("渲染风格 {label}");
    crate::app::input::messages::post_selection_navigation_text(state, &msg);
    state.platform.window.request_redraw();
}

/// Toggle the standalone Minecraft shaderpack settings page (`F8` key).
pub(crate) fn toggle_mc_shader_ui(state: &mut AppState) {
    let cam = &mut state.match_state.input.camera_3d;
    cam.mc_shader_ui_open = !cam.mc_shader_ui_open;
    cam.mc_shader_drag_row = None;
    let open = cam.mc_shader_ui_open;
    log::info!("MC shader UI toggled: open={open}");
    crate::app::input::cursor::reassert_cursor_confinement(state);
    if open {
        crate::app::input::messages::post_selection_navigation_text(
            state,
            "已打开 MC 光影设置 (F8 关闭)",
        );
    }
    state.platform.window.request_redraw();
}

/// Cycle active Minecraft shaderpack preset / imported `shaderpacks/` pack (`Shift+F8` key).
pub(crate) fn cycle_mc_shaderpack(state: &mut AppState) {
    let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() else {
        return;
    };
    let pack = world_3d.cycle_mc_shaderpack();
    let msg = if !pack.enabled {
        "MC 光影: 关闭".to_string()
    } else if !pack.parse_warnings.is_empty() {
        format!(
            "MC 光影: {} [警告: {}]",
            pack.display_name,
            pack.parse_warnings.join(" / ")
        )
    } else {
        format!("MC 光影: {}", pack.display_name)
    };
    crate::app::input::messages::post_selection_navigation_text(state, &msg);
    state.platform.window.request_redraw();
}

fn is_mobile_roleplay_category(cat: EntityCategory) -> bool {
    matches!(
        cat,
        EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
    )
}

fn is_harvester_type_name(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "HARV" | "CMON" | "CMIN" | "TELEMINER" | "SMIN"
    )
}

fn is_valid_fps_entity(ent: &ObjectRecord) -> bool {
    ent.is_object_alive()
        && !ent.in_limbo()
        && is_mobile_roleplay_category(ent.category())
        && ent.health.current() > 0
}

/// A deployed miner building (`UndeploysInto=` a harvester/slave miner) stays
/// attachable so `G` can pack it up again and the view can rotate. It is not
/// a driveable unit: no WASD and no ordinary firing.
fn is_deployed_miner_structure(state: &AppState, ent: &ObjectRecord) -> bool {
    if ent.category() != EntityCategory::Structure
        || !ent.is_object_alive()
        || ent.in_limbo()
        || ent.health.current() <= 0
    {
        return false;
    }
    let Some(rt) = state.match_state.sim_runtime.presentation() else {
        return false;
    };
    let type_name = rt.simulation.interner().resolve(ent.type_ref());
    rt.resources.rules.object(type_name).is_some_and(|object| {
        crate::sim::world::fps_specials_a::fps_is_deployed_miner_building(
            object,
            &rt.resources.rules,
        )
    })
}

/// An armed base defense structure (`IsBaseDefense=yes` with a weapon) is
/// attachable in third-person so the player can aim and fire its turret.
fn is_defense_structure(state: &AppState, ent: &ObjectRecord) -> bool {
    if ent.category() != EntityCategory::Structure
        || !ent.is_object_alive()
        || ent.in_limbo()
        || ent.health.current() <= 0
        || ent.in_construction_bstate()
    {
        return false;
    }
    let Some(rt) = state.match_state.sim_runtime.presentation() else {
        return false;
    };
    let type_name = rt.simulation.interner().resolve(ent.type_ref());
    rt.resources.rules.object(type_name).is_some_and(|object| {
        crate::sim::world::fps_specials_a::fps_is_defense_structure(object, &rt.resources.rules)
    })
}

/// A freed `SLAV` is possessable; an enslaved one stays bound to its
/// manager's harvest cycle.
fn slave_can_be_possessed(_state: &AppState, ent: &ObjectRecord) -> bool {
    ent.fps_slave_can_be_possessed()
}

fn can_attach_to_unit(state: &AppState, ent: &ObjectRecord) -> bool {
    if super::control_modes::pilot_observing(state) {
        return false;
    }
    if !(is_valid_fps_entity(ent)
        || is_deployed_miner_structure(state, ent)
        || is_defense_structure(state, ent))
    {
        return false;
    }
    if !slave_can_be_possessed(state, ent) {
        return false;
    }
    if !play_mode(state).controls_unit() {
        // Auto/Observer mode only attaches a passive follow camera (never takes
        // sim control), so any live mobile unit can be watched in real time.
        return is_valid_fps_entity(ent);
    }
    let Some(runtime) = state.match_state.sim_runtime.presentation() else {
        return false;
    };
    let sim = &runtime.simulation;
    if sim.session().game_mode().is_network() {
        return sim.network_local_fps_source().is_some_and(|source| {
            sim.session().current_house() == Some(ent.owner())
                && (sim.network_pilot_actor(source) == Some(ent.stable_id())
                    || ent.pilot_candidate())
        });
    }
    sim.house_is_friendly_possessable(sim.fps_viewer_house_id(), ent.owner())
}

/// Camera attachment alone never grants direct unit inputs.
fn controls_attached_unit(state: &AppState) -> bool {
    let Some(id) = state.match_state.input.camera_3d.fps_unit_id else { return false };
    if state.match_state.session_mode().is_network() {
        return pilot_source(state).is_some_and(|source| {
            state.match_state.sim_runtime.presentation()
                .is_some_and(|rt| rt.simulation.network_pilot_actor(source) == Some(id))
        });
    }
    play_mode(state).controls_unit()
}

fn is_preferred_auto_fps_entity(sim: &crate::sim::world::Simulation, ent: &ObjectRecord) -> bool {
    if !is_valid_fps_entity(ent) {
        return false;
    }
    let type_name = sim.interner().resolve(ent.type_ref());
    if is_harvester_type_name(type_name) {
        return false;
    }
    if !ent.fps_slave_can_be_possessed() {
        return false;
    }
    !matches!(
        ent.mission.effective().known(),
        Some(
            crate::rules::mission_data::MissionType::Enter
                | crate::rules::mission_data::MissionType::Sleep
                | crate::rules::mission_data::MissionType::Harmless
                | crate::rules::mission_data::MissionType::Selling
                | crate::rules::mission_data::MissionType::Construction
                | crate::rules::mission_data::MissionType::Harvest
        )
    )
}

fn unit_facing_to_world_yaw(facing_u16: u16) -> f32 {
    let step = (facing_u16 >> 11) as u8;
    let fwd = crate::render::world_3d::vxl_to_world_basis()
        * crate::map::voxel_pose::voxel_body_facing(step)
        * Vec4::X;
    if fwd.x * fwd.x + fwd.z * fwd.z > 1e-4 {
        fwd.z.atan2(fwd.x).rem_euclid(TAU)
    } else {
        FRAC_PI_4
    }
}

fn world_yaw_to_ra2_facing(yaw_rad: f32) -> u16 {
    let tx = yaw_rad.cos();
    let tz = yaw_rad.sin();
    let basis = crate::render::world_3d::vxl_to_world_basis();
    let mut best_step = 0_u8;
    let mut best_dot = -2.0_f32;
    for step in 0..32_u8 {
        let fwd = basis * crate::map::voxel_pose::voxel_body_facing(step) * Vec4::X;
        let len = (fwd.x * fwd.x + fwd.z * fwd.z).sqrt().max(1e-5);
        let d = (fwd.x * tx + fwd.z * tz) / len;
        if d > best_dot {
            best_dot = d;
            best_step = step;
        }
    }
    u16::from(best_step) << 11
}

fn sync_sim_fps_direct_move(state: &mut AppState, mv: Option<(f32, f32, u16)>) {
    sync_pilot_motion(state,mv,false)
}

fn sync_pilot_motion(state:&mut AppState,mv:Option<(f32,f32,u16)>,turn_for_shot:bool) {
    let cam = &state.match_state.input.camera_3d;
    if cam.last_sent_direct_move == mv && cam.last_sent_turn_for_shot==turn_for_shot {
        // A cell Move is staged until the end of the sender's turn. An
        // immediate F3 can therefore be applied before that last Move. Keep
        // refreshing steering until its cancellation commits on every peer.
        let path_pending = cam.fps_active && cam.fps_unit_id.is_some_and(|id|
            state.match_state.sim_runtime.presentation()
                .is_some_and(|rt| rt.simulation.network_tactical_move(id)));
        if !path_pending { return; }
    }
    if state.match_state.session_mode().is_network() {
        let Some(actor) = state.match_state.input.camera_3d.fps_unit_id else { return };
        let Some(frame) = state.match_state.sim_runtime.presentation()
            .map(|rt| rt.simulation.session().binary_frame()) else { return };
        let Some((x, z, facing)) = mv else { return };
        let motion=if turn_for_shot {FpsInput::AimMove{x,z,facing}} else {FpsInput::Move{x,z,facing}};
        if state.match_state.input.camera_3d.network_move_frame != Some(frame)
            && schedule_fps_input(state, actor, motion).is_some()
        {
            state.match_state.input.camera_3d.last_sent_turn_for_shot=turn_for_shot;
            state.match_state.input.camera_3d.last_sent_direct_move = mv;
            state.match_state.input.camera_3d.network_move_frame = Some(frame);
        }
        return;
    }
    state.match_state.input.camera_3d.last_sent_direct_move = mv;
    state.match_state.input.camera_3d.last_sent_turn_for_shot = turn_for_shot;
    state
        .match_state
        .sim_runtime
        .set_fps_direct_move_deferred(mv);
}

fn sync_sim_fps_firing_held(state: &mut AppState, held: bool) {
    if state.match_state.input.camera_3d.last_sent_firing_held == Some(held) {
        return;
    }
    if state.match_state.session_mode().is_network() {
        // A tap may already be queued while the button is up. Only the
        // matching Fire record starts a continuous effect in lockstep.
        if !held && state.match_state.input.camera_3d.last_sent_firing_held == Some(true)
            && let Some(actor) = state.match_state.input.camera_3d.fps_unit_id
            && schedule_fps_input(state, actor, FpsInput::ReleaseFire).is_some()
        {
            state.match_state.input.camera_3d.last_sent_firing_held = Some(false);
        }
        return;
    }
    state.match_state.input.camera_3d.last_sent_firing_held = Some(held);
    state
        .match_state
        .sim_runtime
        .set_fps_firing_held_deferred(held);
}

fn find_nearest_fps_unit(
    state: &AppState,
    ref_xz: [f32; 2],
    exclude_id: Option<u64>,
    max_radius_sq: f32,
) -> Option<u64> {
    let rt = state.match_state.sim_runtime.presentation()?;
    let frame = state.match_state.sim_runtime.frame()?;
    let sim = &rt.simulation;
    let viewer_house = sim.fps_viewer_house_id();
    let mut best_friendly_combat: Option<(u64, f32)> = None;
    let mut best_friendly_fallback: Option<(u64, f32)> = None;
    let mut best_any_combat: Option<(u64, f32)> = None;
    let mut best_any_fallback: Option<(u64, f32)> = None;
    for ent in frame.objects() {
        let id = ent.stable_id();
        if Some(id) == exclude_id || !can_attach_to_unit(state, ent) {
            continue;
        }
        let ux = ent.position.rx() as f32 + ent.position.sub_x().to_num::<f32>() / 256.0;
        let uz = ent.position.ry() as f32 + ent.position.sub_y().to_num::<f32>() / 256.0;
        let dx = ux - ref_xz[0];
        let dz = uz - ref_xz[1];
        let d2 = dx * dx + dz * dz;
        if d2 <= max_radius_sq {
            let friendly = sim.house_is_friendly_possessable(viewer_house, ent.owner());
            let preferred = is_preferred_auto_fps_entity(sim, ent);
            if friendly {
                if preferred && best_friendly_combat.is_none_or(|(_, bd2)| d2 < bd2) {
                    best_friendly_combat = Some((id, d2));
                }
                if best_friendly_fallback.is_none_or(|(_, bd2)| d2 < bd2) {
                    best_friendly_fallback = Some((id, d2));
                }
            }
            if preferred && best_any_combat.is_none_or(|(_, bd2)| d2 < bd2) {
                best_any_combat = Some((id, d2));
            }
            if best_any_fallback.is_none_or(|(_, bd2)| d2 < bd2) {
                best_any_fallback = Some((id, d2));
            }
        }
    }
    best_friendly_combat
        .or(best_friendly_fallback)
        .or(best_any_combat)
        .or(best_any_fallback)
        .map(|(id, _)| id)
}

/// New pilots enter in ghost view. A claim, handoff or release only moves
/// their camera when the same assigned actor is visible in the shared timeline.
pub(crate) fn start_network_camera(state: &mut AppState) {
    if !network_crew(state) || state.match_state.match_diagnostics.is_replay_playback() {
        return;
    }
    let pilot = pilot_source(state).is_some();
    state.match_state.input.camera_3d.fog_enabled = true;
    let text = if pilot {
        let focus_unit = state.match_state.sim_runtime.presentation().and_then(|rt| {
            let house = rt.simulation.session().current_house()?;
            let frame = state.match_state.sim_runtime.frame()?;
            let ent = frame.objects().find(|e| {
                e.is_object_alive()
                    && !e.in_limbo()
                    && e.owner() == house
                    && (is_valid_fps_entity(e) || is_defense_structure(state, e))
            })?;
            Some([
                ent.position.rx() as f32 + ent.position.sub_x().to_num::<f32>() / 256.0,
                ent.position.ry() as f32 + ent.position.sub_y().to_num::<f32>() / 256.0,
            ])
        });
        if !state.match_state.input.camera_3d.enabled {
            toggle_3d_mode(state);
        }
        if let Some(target) = focus_unit {
            state.match_state.input.camera_3d.target_cell = target;
            clamp_target_to_map(state);
            sync_2d_camera_to_target(state);
        }
        let cam = &mut state.match_state.input.camera_3d;
        cam.pilot_map = false;
        cam.enabled = true;
        let forward = cam.flat_forward();
        cam.fps_active = true;
        cam.fps_yaw = forward.z.atan2(forward.x);
        cam.fps_pitch = -0.22;
        cam.fps_ghost_y_offset = 1.8;
        cam.fps_free_cursor_look = true;
        cam.clear_drag();
        crate::app::input::cursor::reassert_cursor_confinement(state);
        "FPS 席 · V 接管或脱离，E / 中键换人，~ 锁定视角，F3 地图，F4 人称。"
    } else {
        "联机协作 · RTS 运营席。金色标记表示由 FPS 队友操控的英雄。"
    };
    crate::app::input::messages::post_selection_navigation_text(state, text);
    state.platform.window.request_redraw();
}

pub(crate) fn clear_pending_network_actor(state: &mut AppState) {
    state.match_state.input.camera_3d.pending_network_actor = None;
}

pub(crate) fn sync_network_camera_state(state: &mut AppState, now: f64) {
    if state.match_state.paused() {
        return;
    }
    sync_network_camera(state, now);
}

fn request_network_actor(state: &mut AppState, next: Option<u64>) -> bool {
    if state
        .match_state
        .live_network
        .as_ref()
        .is_some_and(|live| live.restoring_match())
    {
        crate::app::input::messages::post_selection_navigation_text(
            state,
            "正在同步对局进度，同步完成后即可附身",
        );
        return false;
    }
    let Some(source) = pilot_source(state) else { return false };
    let Some(rt) = state.match_state.sim_runtime.presentation() else { return false };
    let sim = &rt.simulation;
    if sim.network_pilot_actor(source) == next {
        return true;
    }
    let seconds = sim.network_cooldown_seconds(source);
    if next.is_some() && seconds > 0 {
        crate::app::input::messages::post_selection_navigation_text(
            state, &format!("附身冷却中，剩余 {} 秒", seconds),
        );
        return false;
    }
    if state.match_state.input.camera_3d.pending_network_actor.is_some() {
        return false;
    }
    let ahead = sim.session().network_max_ahead_frames().unwrap_or(0).max(0) as u64;
    let Some(owner) = super::commands::preferred_command_owner(state) else { return false };
    let Some(tick) = super::commands::schedule_fps_possess(state, &owner, next) else {
        crate::app::input::messages::post_selection_navigation_text(state, "联机指令暂未提交，请重试");
        return false;
    };
    state.match_state.input.camera_3d.pending_network_actor =
        Some((next, tick.saturating_add(ahead + 24)));
    true
}

fn sync_network_camera(state: &mut AppState, now: f64) {
    let Some(source) = pilot_source(state) else { return };
    let Some(rt) = state.match_state.sim_runtime.presentation() else { return };
    let actor = rt.simulation.network_pilot_actor(source);
    let tick = rt.simulation.session().tick();
    let fired = rt.simulation.network_pilot_fire_frame(source);
    let cooldown = rt.simulation.network_cooldown_seconds(source);
    let cam = &mut state.match_state.input.camera_3d;
    let timed_out = cam.pending_network_actor.is_some_and(|(wanted, until)| {
        actor != wanted && tick >= until
    });
    if timed_out || cam.pending_network_actor.is_some_and(|(wanted, _)| wanted == actor) {
        cam.pending_network_actor = None;
    }
    let previous = cam.fps_unit_id;
    if previous != actor {
        cam.clear_drag();
        cam.reset_network_inputs();
        cam.unit_help_open = false;
        cam.fps_unit_id = None;
        cam.fps_unit_owner = None;
        cam.fps_unit_is_structure = false;
        cam.fps_garrison_host_id = None;
        cam.fps_embarked_kind = None;
        cam.fps_base_world_y = None;
        cam.fps_was_moving_keys = false;
        cam.fps_magnet_active = false;
        cam.fps_magnet_target_world = None;
        cam.fps_last_shot_secs = -10.0;
        cam.fps_ghost_y_offset = 1.8;
        cam.ghost_target = None;
        if actor.is_none() {
            cam.fps_pitch = -0.35;
            cam.fps_unit_type_upper.clear();
            cam.fps_unit_is_structure = false;
            cam.fps_free_cursor_look = true;
        }
        if let Some(id) = actor {
            // A newly committed transfer may be one draw ahead of its
            // presentation frame. Retry the attachment on the next frame.
            possess_fps_unit(state, id, true, true);
        } else {
            let message = if cooldown > 0 {
                format!("已回到灵魂形态，{} 秒后可再次附身", cooldown)
            } else {
                "已回到灵魂形态，按 V 或 E 附身".into()
            };
            crate::app::input::messages::post_selection_navigation_text(state, &message);
        }
    } else if timed_out {
        crate::app::input::messages::post_selection_navigation_text(state, "附身未生效，请重新选择本方单位");
    }
    let cam = &mut state.match_state.input.camera_3d;
    if actor.is_some() && fired.is_some() && cam.network_shot_seen != fired {
        cam.network_shot_seen = fired;
        cam.fps_shot_count = cam.fps_shot_count.wrapping_add(1);
        cam.fps_last_shot_secs = now;
        // A queued network command can be refused. Only the confirmed
        // fire frame for this camera's current pilot produces an impulse.
        if actor == previous && cam.fps_active && let Some(id) = actor {
            let gunner = state
                .match_state
                .sim_runtime
                .frame()
                .and_then(|f| f.object(id)?.fps_gunner_shot());
            cam.kick_for_shot(gunner);
        }
    }
}

/// Attach the camera to a mobile unit. A control preset may give the player
/// the controls or leave its original mission running for a follow camera.
pub(crate) fn possess_fps_unit(
    state: &mut AppState,
    unit_id: u64,
    align_to_unit_facing: bool,
    announce: bool,
) -> bool {
    let info = state.match_state.sim_runtime.presentation().and_then(|rt| {
        let sim = &rt.simulation;
        let frame = state.match_state.sim_runtime.frame()?;
        let ent = frame.object(unit_id)?;
        if !can_attach_to_unit(state, ent) {
            return None;
        }
        let owner = sim.interner().resolve(ent.owner()).to_owned();
        let type_name = sim.interner().resolve(ent.type_ref()).to_owned();
        let facing_u16 = ent.body_facing_current(sim.session().binary_frame());
        Some((
            ent.category(),
            owner,
            type_name,
            ent.mission.effective().known(),
            facing_u16,
            sim.session().game_mode().is_network(),
        ))
    });
    let Some((cat, owner, type_name, prev_mission, facing_u16, network)) = info else {
        return false;
    };

    if network {
        let Some(source) = pilot_source(state) else { return false };
        if !state.match_state.sim_runtime.presentation()
            .is_some_and(|rt| rt.simulation.network_pilot_actor(source) == Some(unit_id))
        {
            return request_network_actor(state, Some(unit_id));
        }
    }
    let has_control = play_mode(state).controls_unit();
    if has_control && !network
        && let Some(prev_id) = state.match_state.input.camera_3d.fps_unit_id
        && prev_id != unit_id
        && state.match_state.input.camera_3d.fps_was_moving_keys
        && let Some(prev_owner) = state.match_state.input.camera_3d.fps_unit_owner.clone()
    {
        crate::app::input::commands::schedule_command(
            state,
            &prev_owner,
            crate::sim::command::Command::Stop { entity_id: prev_id },
        );
    }

    let cam = &mut state.match_state.input.camera_3d;
    cam.enabled = true;
    cam.rts_view_locked = false;
    cam.fps_active = true;
    cam.unit_help_open = false;
    cam.fps_unit_id = Some(unit_id);
    cam.ghost_target = None;
    cam.fps_pitch = cam.fps_pitch.clamp(-0.78, 0.92);
    cam.fps_unit_owner = Some(owner.clone());
    cam.fps_unit_is_structure = cat == EntityCategory::Structure;
    if cat == EntityCategory::Structure {
        cam.fps_third_person = true;
    }
    cam.fps_eye_offset_y = fps_eye_height_for_category(cat);
    cam.fps_ghost_y_offset = 0.0;
    cam.fps_was_moving_keys = false;
    cam.fps_last_mouselook_secs = -10.0;
    cam.fps_last_move_emit_secs = 0.0;
    let init_yaw = unit_facing_to_world_yaw(facing_u16);
    if align_to_unit_facing {
        cam.fps_yaw = init_yaw;
        cam.fps_pitch = -0.05;
    }
    cam.fps_shot_count = 0;
    cam.fps_smooth_body_yaw = init_yaw;
    cam.fps_smooth_aim_yaw = cam.fps_yaw;
    cam.fps_smooth_turn_bank = 0.0;
    cam.fps_smooth_pitch_lean = 0.0;
    cam.fps_cleg_last_warp_secs = -10.0;
    cam.fps_unit_air_landed = false;
    cam.fps_fp_eye_local = None;
    cam.air_camera_floor = None;
    cam.fixed_wing_pose = false;
    cam.fps_fp_ads_eye_local = None;
    cam.fps_fp_anchor_turret = false;
    cam.fps_fp_turret_offset_vxl = 0.0;
    cam.fps_fp_clip_head_z = None;
    cam.fps_local_ports = None;
    cam.fps_vm_muzzle_world = None;
    cam.fps_vm_muzzle_alt_world = None;
    cam.fps_vm_muzzle_third_world = None;
    cam.muzzle_turret_index = None;
    cam.pending_trigger = None;
    cam.rendered_heading = None;
    cam.arm_fire_pose = false;
    cam.fire_pose_drawn = false;
    cam.fps_magnet_active = false;
    cam.fps_prev_hp_unit = None;
    cam.fps_prev_vet_rank = None;
    cam.fps_promote_banner = None;
    cam.clear_drag();
    if !network {
        sync_sim_fps_control(state, has_control.then_some(unit_id));
    }
    sync_fps_camera_pose(state);
    log::info!(
        "FPS attached unit_id={} type={} owner={} prev_mission={:?}",
        unit_id,
        type_name,
        owner,
        prev_mission
    );
    if announce {
        let msg = if has_control {
            if cat == EntityCategory::Structure {
                format!("已接管防御建筑 [{type_name}]（第三人称）")
            } else {
                format!("已接管 [{type_name}]")
            }
        } else {
            format!("实时观战跟随 [{type_name}]（AI 自动作战中，E 切单位 / F4 或右键切视角）")
        };
        crate::app::input::messages::post_selection_navigation_text(state, &msg);
    }
    state.platform.window.request_redraw();
    true
}

pub(super) fn apply_play_mode(state: &mut AppState, previous: PlayMode) {
    let mode = play_mode(state);
    let Some(id) = state.match_state.input.camera_3d.fps_unit_id else {
        return;
    };
    let valid = state.match_state.sim_runtime.frame()
        .and_then(|frame| frame.object(id))
        .is_some_and(|entity| can_attach_to_unit(state, entity));
    if !valid {
        eject_to_fps_ghost(state);
    } else if !mode.controls_unit() {
        let cam = &mut state.match_state.input.camera_3d;
        cam.fps_firing_held = false;
        cam.pending_trigger = None;
        cam.arm_fire_pose = false;
        cam.fire_pose_drawn = false;
        cam.fps_ads_held = false;
        cam.fps_was_moving_keys = false;
        cam.last_sent_firing_held = None;
        cam.last_sent_direct_move = None;
        sync_sim_fps_control(state, None);
    } else if !previous.controls_unit() {
        possess_fps_unit(state, id, false, false);
    }
}

/// V toggles possession. Only F3 switches tactical views. When the map is
/// open, the simulated pilot slot is authoritative even after an unseen death.
pub(crate) fn toggle_fps_roleplay(state: &mut AppState) {
    let cam = &state.match_state.input.camera_3d;
    if state.match_state.session_mode().is_network() && pilot_source(state).is_none() {
        crate::app::input::messages::post_selection_navigation_text(state, "仅联机 FPS 席可以附身");
        return;
    }
    if cam.pilot_map {
        let Some(source) = pilot_source(state) else { return; };
        let attached = state.match_state.sim_runtime.presentation()
            .and_then(|rt| rt.simulation.network_pilot_actor(source));
        if attached.is_some() {
            if request_network_actor(state, None) {
                toggle_pilot_map(state, source);
            }
        } else {
            attach_from_pilot_map(state);
        }
        return;
    }
    if cam.fps_active {
        if cam.fps_unit_id.is_some() {
            eject_to_fps_ghost(state);
        } else {
            hijack_aimed_or_nearest_unit(state);
        }
        return;
    }
    if state.match_state.session_mode().is_network() {
        start_network_camera(state);
        hijack_aimed_or_nearest_unit(state);
        return;
    }

    if !state.match_state.input.camera_3d.enabled {
        toggle_3d_mode(state);
    }
    let initial_fwd = state.match_state.input.camera_3d.flat_forward();
    let initial_yaw = if initial_fwd.length_squared() > 0.01 {
        initial_fwd.z.atan2(initial_fwd.x).rem_euclid(TAU)
    } else {
        FRAC_PI_4 + std::f32::consts::PI
    };
    {
        let cam = &mut state.match_state.input.camera_3d;
        cam.fps_active = true;
        cam.fps_yaw = initial_yaw;
        cam.fps_pitch = -0.06;
        cam.fps_free_cursor_look = true;
        cam.fps_ghost_y_offset = 0.0;
        cam.clear_drag();
    }
    crate::app::input::cursor::reassert_cursor_confinement(state);

    // 1. Unit directly under cursor (ANY house)
    let cx = state.match_state.input.cursor_x;
    let cy = state.match_state.input.cursor_y;
    let picked = pick_entity_id_under_ray(state, cx, cy, None).filter(|&pid| {
        state
            .match_state
            .sim_runtime
            .frame()
            .and_then(|f| f.object(pid))
            .is_some_and(|ent| can_attach_to_unit(state, ent))
    });

    // 2. Currently selected mobile unit (ANY house)
    let selected = picked.or_else(|| {
        state.match_state.sim_runtime.frame().and_then(|f| {
            f.objects()
                .filter(|e| can_attach_to_unit(state, e) && e.selection.is_selected())
                .min_by_key(|e| e.stable_id())
                .map(|e| e.stable_id())
        })
    });

    // 3. Nearest active mobile unit near camera focus (for Observer / AI-vs-AI)
    let ref_xz = state.match_state.input.camera_3d.target_cell;
    let target_unit = selected.or_else(|| find_nearest_fps_unit(state, ref_xz, None, f32::INFINITY));

    if let Some(unit_id) = target_unit {
        possess_fps_unit(state, unit_id, true, true);
    } else {
        sync_sim_fps_control(state, None);
        crate::app::input::messages::post_selection_navigation_text(state, "自由漫游");
        state.platform.window.request_redraw();
    }
}

/// Find the best hijackable mobile unit currently under or near the center reticle cone.
pub(crate) fn find_hijack_target_under_reticle(state: &AppState) -> Option<u64> {
    resolve_pilot_target(state, false).map(|(id, _)| id)
}

/// Test the aimed unit first. If no direct hit is eligible, gather the best
/// cone pick and nearest fallback together so a ghost never needs to rescan
/// the entire battlefield to resolve the portrait or a click.
fn resolve_pilot_target(state: &AppState, nearest: bool) -> Option<(u64, bool)> {
    let cam = &state.match_state.input.camera_3d;
    let current_id = cam.fps_unit_id;
    let (aim_x, aim_y) = fps_aim_screen_point(state);
    let frame = state.match_state.sim_runtime.frame()?;
    let rt = state.match_state.sim_runtime.presentation()?;
    let sim = &rt.simulation;
    let picked = pick_entity_id_under_ray(state, aim_x, aim_y, current_id)
        .and_then(|id| frame.object(id));
    if let Some(ent) = picked && can_attach_to_unit(state, ent) {
        return Some((ent.stable_id(), true));
    }
    let allow_nearest = nearest && !picked.is_some_and(is_valid_fps_entity);
    let (eye, vp_mat, vp) = active_camera_state_and_vp(state)?;
    let (orig, dir) = screen_ray_from_vp(eye, vp_mat, vp, aim_x, aim_y)?;
    let mut best: Option<(u64, f32)> = None;
    let mut fallback: Option<(u64, (bool, bool, f32))> = None;
    for ent in frame.objects() {
        let id = ent.stable_id();
        if Some(id) == current_id || (nearest && Some(ent.owner()) != sim.session().current_house())
            || !can_attach_to_unit(state, ent)
        {
            continue;
        }
        let (base, ext) = entity_3d_bounds_for_pos(state, ent.category(), &ent.position, ent.type_ref());
        if allow_nearest {
            let d2 = (base.x - cam.target_cell[0]).powi(2) + (base.z - cam.target_cell[1]).powi(2);
            let order = (d2 > 30.0 * 30.0, !is_preferred_auto_fps_entity(sim, ent), d2);
            if fallback.is_none_or(|(_, previous)| order < previous) {
                fallback = Some((id, order));
            }
        }
        let center = Vec3::new(base.x, base.y + ext.y * 0.45, base.z);
        let to_ent = center - orig;
        let dist = to_ent.length();
        if dist < 0.4 || dist > 48.0 {
            continue;
        }
        let cos_ang = (to_ent / dist).dot(dir);
        if cos_ang >= 0.975 {
            let score = (1.0 - cos_ang) * (1.0 + dist * 0.04);
            if best.is_none_or(|(_, bscore)| score < bscore) {
                best = Some((id, score));
            }
        }
    }
    best.map(|(id, _)| (id, true)).or_else(|| fallback.map(|(id, _)| (id, false)))
}

/// On the tactical map use the normal 2D picker. Never silently substitute
/// a different hero when the hovered one is occupied or on the other side.
pub(crate) fn attach_from_pilot_map(state: &mut AppState) {
    if !state.match_state.input.camera_3d.pilot_map { return; }
    let Some(source) = pilot_source(state) else { return };
    let hovered = crate::app::input::camera::cursor_over_battlefield(state)
        .then(|| super::entity_pick::cursor_hover_object(state)).flatten()
        .filter(|obj| obj.techno().is_some()).map(|obj| obj.id())
        .filter(|&id| state.match_state.sim_runtime.frame()
            .and_then(|f| f.object(id)).is_some_and(|o| can_attach_to_unit(state, o)));
    let centre = crate::app::input::camera::tactical_centre_cell(state);
    let candidate = hovered
        .or_else(|| match super::dispatch::selected_in_order(state).as_slice() {
            [only] => Some(*only),
            _ => None,
        })
        .filter(|&id| {
            state
                .match_state
                .sim_runtime
                .frame()
                .and_then(|f| f.object(id))
                .is_some_and(|o| can_attach_to_unit(state, o))
        })
        .or_else(|| {
            find_nearest_fps_unit(
                state,
                [f32::from(centre.0) + 0.5, f32::from(centre.1) + 0.5],
                None,
                f32::INFINITY,
            )
        });
    let Some(id) = candidate else {
        super::messages::post_selection_navigation_text(state, "无可接管的本方单位");
        return;
    };
    if request_network_actor(state, Some(id)) {
        toggle_pilot_map(state, source);
    }
}

/// The portrait, HUD and E use the same ID until the next draw.
pub(crate) fn refresh_ghost_target(state: &mut AppState) {
    let cam = &state.match_state.input.camera_3d;
    let candidate = if cam.enabled && cam.fps_active && cam.fps_unit_id.is_none()
        && pilot_source(state).is_some()
    {
        resolve_pilot_target(state, true)
    } else { None };
    state.match_state.input.camera_3d.ghost_target = candidate;
}

/// Possess or respawn into a friendly unit under the reticle, or fall back to
/// the nearest friendly mobile unit (`E` key in FPS mode). Enemy and neutral
/// units are never possessable.
pub(crate) fn hijack_aimed_or_nearest_unit(state: &mut AppState) -> bool {
    if !state.match_state.input.camera_3d.fps_active {
        return false;
    }
    let current_id = state.match_state.input.camera_3d.fps_unit_id;
    if current_id.is_none() && pilot_source(state).is_some() {
        // The unit displayed on the last frame owns E. If `refresh_ghost_target`
        // has not run yet (e.g. first frame after entering 3D), resolve on demand.
        let Some((id, aimed)) = state
            .match_state
            .input
            .camera_3d
            .ghost_target
            .or_else(|| resolve_pilot_target(state, true))
        else {
            crate::app::input::messages::post_selection_navigation_text(
                state,
                "无可接管的本方单位",
            );
            return false;
        };
        return possess_fps_unit(state, id, !aimed, true);
    }
    let aimed = find_hijack_target_under_reticle(state);
    if aimed.is_none() && (current_id.is_some() || network_crew(state)) {
        let (aim_x, aim_y) = fps_aim_screen_point(state);
        if let Some(pid) = pick_entity_id_under_ray(state, aim_x, aim_y, current_id)
            && let Some(ent) = state
                .match_state
                .sim_runtime
                .frame()
                .and_then(|f| f.object(pid))
            && (is_valid_fps_entity(ent)
                || is_deployed_miner_structure(state, ent)
                || is_defense_structure(state, ent))
            && !can_attach_to_unit(state, ent)
        {
            crate::app::input::messages::post_selection_navigation_text(
                state,
                "请选择本方未被接管的单位",
            );
            return false;
        }
    }
    let target_id = aimed.or_else(|| {
        let ref_xz = state.match_state.input.camera_3d.target_cell;
        find_nearest_fps_unit(state, ref_xz, current_id, 30.0 * 30.0)
            .or_else(|| find_nearest_fps_unit(state, ref_xz, current_id, f32::INFINITY))
    });
    let Some(next_id) = target_id else {
        crate::app::input::messages::post_selection_navigation_text(state, "无可复生友方单位");
        return false;
    };
    // Preserve reticle direction when snapping into an aimed unit in front of you;
    // align to the unit's forward heading when teleporting to the nearest fallback unit.
    possess_fps_unit(state, next_id, aimed.is_none(), true)
}

/// Release the piloted unit and stay in FPS ghost view (V).
pub(crate) fn eject_to_fps_ghost(state: &mut AppState) -> bool {
    if state.match_state.session_mode().is_network() {
        return request_network_actor(state, None);
    }
    let cam = &state.match_state.input.camera_3d;
    if !cam.fps_active {
        return false;
    }
    if let Some(pid) = cam.fps_unit_id
        && cam.fps_was_moving_keys && controls_attached_unit(state)
        && let Some(owner) = cam.fps_unit_owner.clone()
    {
        crate::app::input::commands::schedule_command(
            state,
            &owner,
            crate::sim::command::Command::Stop { entity_id: pid },
        );
    }
    let cam = &mut state.match_state.input.camera_3d;
    cam.clear_drag();
    cam.fps_magnet_active = false;
    cam.fps_magnet_target_world = None;
    cam.unit_help_open = false;
    cam.fps_unit_id = None;
    cam.fps_unit_owner = None;
    cam.fps_unit_is_structure = false;
    cam.fps_garrison_host_id = None;
    cam.fps_embarked_kind = None;
    cam.fps_base_world_y = None;
    cam.fps_was_moving_keys = false;
    cam.fps_ghost_y_offset = cam.fps_ghost_y_offset.max(0.8);
    sync_sim_fps_direct_move(state, None);
    sync_sim_fps_control(state, None);
    crate::app::input::messages::post_selection_navigation_text(state, "已脱离");
    state.platform.window.request_redraw();
    true
}

/// Synchronize the camera immediately when the local player transitions into
/// `LocalCrewRole::Fps` mid-match (e.g. after yielding RTS via F11), so unit
/// selection and E/V possession work without toggling F3 first.
pub(crate) fn sync_camera_for_fps_role(state: &mut AppState) {
    let input = &mut state.match_state.input;
    input.tactical_mouse.cancel_mouse_drag();
    input.tactical_mouse.release();
    input.follow_target = None;
    let cam = &mut input.camera_3d;
    if cam.enabled && cam.fps_active {
        cam.pilot_map = false;
        cam.fog_enabled = true;
        return;
    }
    if !cam.enabled {
        cam.clear_drag();
        cam.last_sent_direct_move = None;
        cam.fps_was_moving_keys = false;
        cam.ghost_target = None;
        cam.last_step_secs = None;
        cam.unit_help_open = false;
        cam.pilot_map = true;
        cam.enabled = false;
        cam.fps_active = false;
        cam.fps_free_cursor_look = false;
        cam.fog_enabled = true;
        cam.rts_view_locked = false;
    } else {
        let forward = cam.flat_forward();
        cam.pilot_map = false;
        cam.fps_active = true;
        cam.fps_yaw = forward.z.atan2(forward.x);
        cam.fps_pitch = -0.22;
        cam.fps_ghost_y_offset = 1.8;
        cam.fps_free_cursor_look = true;
        cam.fog_enabled = true;
        cam.rts_view_locked = false;
        cam.clear_drag();
        cam.last_sent_direct_move = None;
        cam.fps_was_moving_keys = false;
        cam.ghost_target = None;
        cam.last_step_secs = None;
        cam.unit_help_open = false;
    }
    crate::app::input::cursor::reassert_cursor_confinement(state);
    state.platform.window.request_redraw();
}

/// Return to the tactical camera without changing the shared simulation.
pub(crate) fn reset_pilot_for_observation(state: &mut AppState) {
    let cam = &mut state.match_state.input.camera_3d;
    let was_3d = cam.enabled;
    cam.reset_for_world_start();
    cam.enabled = was_3d;
    cam.fps_garrison_host_id = None;
    cam.fps_embarked_kind = None;
    cam.fps_free_cursor_look = false;
    cam.pitch = DEFAULT_PITCH;
    cam.distance = cam.distance.clamp(MIN_DISTANCE, 16.0);
    crate::app::input::cursor::reassert_cursor_confinement(state);
    state.platform.window.request_redraw();
}

/// Exit Standalone 3D FPS mode cleanly back into 3D tactical camera (never exits 3D to 2D).
pub(crate) fn exit_fps_roleplay(state: &mut AppState, stop_moving: bool) {
    if pilot_source(state).is_some() {
        request_network_actor(state, None);
        return;
    }
    let was_active = state.match_state.input.camera_3d.fps_active;
    let cam = &state.match_state.input.camera_3d;
    if let Some(unit_id) = cam.fps_unit_id
        && stop_moving && cam.fps_was_moving_keys && controls_attached_unit(state)
        && let Some(owner) = cam.fps_unit_owner.clone()
    {
        crate::app::input::commands::schedule_command(
            state,
            &owner,
            crate::sim::command::Command::Stop { entity_id: unit_id },
        );
    }
    state.match_state.input.camera_3d.fps_unit_id = None;
    state.match_state.input.camera_3d.fps_unit_owner = None;
    state.match_state.input.camera_3d.fps_unit_is_structure = false;
    state.match_state.input.camera_3d.fps_garrison_host_id = None;
    state.match_state.input.camera_3d.fps_embarked_kind = None;
    state.match_state.input.camera_3d.fps_active = false;
    state.match_state.input.camera_3d.unit_help_open = false;
    state.match_state.input.camera_3d.fps_base_world_y = None;
    state.match_state.input.camera_3d.fps_ghost_y_offset = 0.0;
    state.match_state.input.camera_3d.fps_was_moving_keys = false;
    state.match_state.input.camera_3d.fps_prev_vet_rank = None;
    state.match_state.input.camera_3d.fps_promote_banner = None;
    state.match_state.input.camera_3d.clear_drag();
    sync_sim_fps_direct_move(state, None);
    sync_sim_fps_control(state, None);
    crate::app::input::cursor::reassert_cursor_confinement(state);
    if was_active {
        let fwd_x = state.match_state.input.camera_3d.fps_yaw.cos();
        let fwd_z = state.match_state.input.camera_3d.fps_yaw.sin();
        state.match_state.input.camera_3d.yaw = (-fwd_z).atan2(-fwd_x).rem_euclid(TAU);
        state.match_state.input.camera_3d.pitch = DEFAULT_PITCH;
        state.match_state.input.camera_3d.distance =
            state.match_state.input.camera_3d.distance.clamp(MIN_DISTANCE, 16.0);
        crate::app::input::messages::post_selection_navigation_text(state, "退出第一人称");
        state.platform.window.request_redraw();
    }
}

fn fps_eye_height_for_category(cat: EntityCategory) -> f32 {
    match cat {
        EntityCategory::Unit => 0.85,
        EntityCategory::Infantry => 0.56,
        EntityCategory::Aircraft => 0.50,
        _ => 0.72,
    }
}

pub(crate) fn fps_aim_screen_point(state: &AppState) -> (f32, f32) {
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    (vx as f32 + vw as f32 * 0.5, vy as f32 + vh as f32 * 0.5)
}

/// Keep the FPS camera locked onto the possessed unit (or fall back smoothly to Ghost on death).
pub(crate) fn sync_fps_camera_pose(state: &mut AppState) {
    // Also refresh the local camera before a network pilot has claimed a unit.
    state.match_state.input.camera_3d.pilot_tuning = state.persistence.options_profile.pilot;
    let Some(unit_id) = state.match_state.input.camera_3d.fps_unit_id else {
        return;
    };
    let Some(rt) = state.match_state.sim_runtime.presentation() else {
        return;
    };
    let Some(frame) = state.match_state.sim_runtime.frame() else {
        return;
    };
    // The simulation carries the exact successor id across the conversion.
    // Its entity store can be lent to a tick; only the frame owns draw records.
    if !state.match_state.session_mode().is_network()
        && play_mode(state).controls_unit()
        && let Some(successor) = rt.simulation.fps_controlled_entity()
        && successor != unit_id
        && !frame.object(unit_id).is_some_and(|unit| unit.is_object_alive())
        && frame.object(successor).is_some()
    {
        possess_fps_unit(state, successor, false, false);
        return;
    }
    let sim = &rt.simulation;
    let raw_ent = frame.object(unit_id);
    let alive_ent = raw_ent.filter(|ent| can_attach_to_unit(state, ent));
    let mut parasite_host = None;
    let mut embarked_info: Option<(u64, crate::sim::world::FpsEmbarkedKind, &ObjectRecord)> = None;
    if alive_ent.is_none()
        && raw_ent.is_some_and(|e| e.is_object_alive() && e.in_limbo())
    {
        if let Some(host_id) = sim.fps_parasite_host(unit_id).or_else(|| frame.fps_parasite_host(unit_id))
            && let Some(h) = frame
                .object(host_id)
                .filter(|h| h.is_object_alive() && !h.in_limbo() && h.health.current() > 0)
        {
            parasite_host = Some(h);
        } else if let Some((host_id, kind)) = frame
            .fps_embarked_host(unit_id)
            .or_else(|| sim.fps_embarked_host(unit_id))
            && kind != crate::sim::world::FpsEmbarkedKind::Garrison
            && let Some(h) = frame
                .object(host_id)
                .filter(|h| h.is_object_alive() && !h.in_limbo() && h.health.current() > 0)
        {
            embarked_info = Some((host_id, kind, h));
        }
    }
    let garrisoned_in_building = alive_ent.is_none()
        && raw_ent.is_some_and(|e| e.is_object_alive() && e.in_limbo())
        && frame
            .fps_embarked_host(unit_id)
            .or_else(|| sim.fps_embarked_host(unit_id))
            .is_some_and(|(_, kind)| kind == crate::sim::world::FpsEmbarkedKind::Garrison);
    let Some(ent) = alive_ent.or(parasite_host).or(embarked_info.map(|(_, _, h)| h)) else {
        let (exists, alive, in_limbo, hp, mission) = raw_ent.map_or(
            (false, false, false, 0, None),
            |e| {
                (
                    true,
                    e.is_object_alive(),
                    e.in_limbo(),
                    e.health.current(),
                    e.mission.effective().known(),
                )
            },
        );
        log::info!(
            "FPS lost possessed unit_id={}: exists={} alive={} limbo={} hp={} mission={:?}",
            unit_id,
            exists,
            alive,
            in_limbo,
            hp,
            mission
        );
        // In Auto/Observer mode, if the watched unit dies, seamlessly hop onto
        // the nearest live unit so the player keeps watching the battle live.
        let died = !garrisoned_in_building && !(exists && alive && in_limbo);
        if died && !play_mode(state).controls_unit() {
            let ref_xz = state.match_state.input.camera_3d.target_cell;
            if let Some(next_id) = find_nearest_fps_unit(state, ref_xz, Some(unit_id), f32::INFINITY)
                && possess_fps_unit(state, next_id, true, false)
            {
                let next_name = state.match_state.input.camera_3d.fps_unit_type_upper.clone();
                crate::app::input::messages::post_selection_navigation_text(
                    state,
                    &format!("观战单位阵亡，已自动切换跟随 [{next_name}]"),
                );
                return;
            }
        }
        // Stay in standalone FPS mode as Ghost Spectator instead of exiting 3D/FPS!
        let cam = &mut state.match_state.input.camera_3d;
        cam.unit_help_open = false;
        cam.fps_unit_id = None;
        cam.fps_unit_owner = None;
        cam.fps_unit_is_structure = false;
        cam.fps_garrison_host_id = None;
        cam.fps_embarked_kind = None;
        cam.fps_base_world_y = None;
        cam.fps_was_moving_keys = false;
        cam.fps_ghost_y_offset = if garrisoned_in_building { 1.35 } else { 1.0 };
        sync_sim_fps_control(state, None);
        let msg = if garrisoned_in_building {
            "已驻扎建筑"
        } else if exists && alive && in_limbo {
            "座驾载入"
        } else {
            "座驾损失"
        };
        crate::app::input::messages::post_selection_navigation_text(state, msg);
        return;
    };
    let owner_name = sim.interner().resolve(ent.owner()).to_owned();
    let raw_type_name = sim
        .interner()
        .resolve(raw_ent.unwrap_or(ent).type_ref());
    let unit_type_upper = raw_type_name.to_ascii_uppercase();
    let is_deployed = alive_ent.is_some() && ent.is_fully_deployed();
    let loco_air = rt
        .resources
        .rules
        .object(raw_type_name)
        .is_some_and(|o| {
            matches!(
                o.locomotor,
                crate::rules::locomotor_type::LocomotorKind::Fly
                    | crate::rules::locomotor_type::LocomotorKind::Jumpjet
            )
        });
    let air_capable = ent.category() == EntityCategory::Aircraft
        || loco_air
        || matches!(
            unit_type_upper.as_str(),
            "SHAD" | "ZEP" | "BEAG" | "ORCA" | "PDPLANE" | "DISK" | "JUMPJET" | "ROCK" | "SCHP"
        );
    // Strictly helicopters (`SCHP` / `SHAD` / `HIND`) allow manual F takeoff/landing;
    // Jumpjet infantry, Flying Discs, Kirovs, and airfield jets disallow F VTOL toggle.
    let manual_vtol_capable = matches!(unit_type_upper.as_str(), "SCHP" | "SHAD" | "HIND");
    let is_transport_unit = matches!(ent.category(), EntityCategory::Unit | EntityCategory::Aircraft)
        && rt
            .resources
            .rules
            .object(raw_type_name)
            .is_some_and(|o| o.passengers > 0 && !o.is_simple_deployer);
    let sim_air_landed = sim.network_local_fps_source()
        .map_or_else(|| sim.fps_air_landed(), |source| sim.network_pilot_air_landed(source))
        || (unit_type_upper == "SCHP" && is_deployed);
    let pos = &ent.position;
    let (wx, wz) = if ent.category() == EntityCategory::Structure {
        let host_raw = sim.interner().resolve(ent.type_ref());
        let (fw, fh) = rt
            .resources
            .rules
            .object(host_raw)
            .map_or((1, 1), |o| o.foundation.dimensions());
        (
            pos.rx() as f32 + f32::from(fw.max(1)) * 0.5,
            pos.ry() as f32 + f32::from(fh.max(1)) * 0.5,
        )
    } else {
        (
            pos.rx() as f32 + pos.sub_x().to_num::<f32>() / 256.0,
            pos.ry() as f32 + pos.sub_y().to_num::<f32>() / 256.0,
        )
    };
    let gy = sample_terrain_world_y(sim.resolved_terrain(), wx, wz);
    let is_low_bridge_cell = sim.overlay_grid().is_some_and(|g| {
        g.cell(pos.rx(), pos.ry())
            .overlay_id
            .is_some_and(|oid| crate::rules::overlay_types::is_bridge_overlay_index(oid as u8))
    });
    let z_lep = pos.exact_z_leptons().unwrap_or_else(|| {
        i32::from(pos.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
    });
    let raw_world_y = ((z_lep as f32
        / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
        * ELEVATION_TO_WORLD)
        .max(if ent.category() == EntityCategory::Aircraft {
            gy + 0.35
        } else if is_low_bridge_cell {
            gy + 0.07
        } else {
            gy
        });
    let embarked_host_bounds = embarked_info.and_then(|(hid, _, _)| {
        state
            .match_state
            .input
            .camera_3d
            .entity_world_bounds
            .get(&hid)
            .copied()
    });
    let inf_in_water = ent.category() == EntityCategory::Infantry
        && !is_low_bridge_cell
        && !air_capable
        && raw_world_y <= gy + 0.08
        && {
            let cell_water = sim
                .resolved_terrain()
                .and_then(|t| t.cell(pos.rx(), pos.ry()))
                .is_some_and(|c| {
                    !c.bridge_facts.has_structural_bridge()
                        && c.land_type == crate::rules::terrain_rules::LandType::Water as u8
                });
            let can_swim = rt.resources.rules.object(raw_type_name).is_some_and(|o| {
                matches!(
                    o.movement_zone,
                    crate::rules::locomotor_type::MovementZone::AmphibiousDestroyer
                        | crate::rules::locomotor_type::MovementZone::Amphibious
                ) || matches!(
                    o.speed_type,
                    crate::rules::locomotor_type::SpeedType::Amphibious
                )
            });
            let doing_swim = ent
                .infantry_sprite_pose()
                .is_some_and(|(d, _)| matches!(d, 16..=22));
            doing_swim || (can_swim && cell_water)
        };
    let eye_h = if let Some((_, kind, _)) = embarked_info {
        match kind {
            crate::sim::world::FpsEmbarkedKind::Garrison => embarked_host_bounds
                .map_or(1.45, |(_, wmax)| (wmax[1] - raw_world_y - 0.15).clamp(1.10, 2.35)),
            crate::sim::world::FpsEmbarkedKind::Bunker => 1.15,
            crate::sim::world::FpsEmbarkedKind::Transport => {
                fps_eye_height_for_category(EntityCategory::Unit) + 0.30
            }
        }
    } else if parasite_host.is_some() {
        fps_eye_height_for_category(ent.category()) + 0.45
    } else if ent.category() == EntityCategory::Infantry && is_deployed {
        0.38
    } else if inf_in_water {
        0.22
    } else if ent.category() == EntityCategory::Structure {
        let struct_h = state
            .match_state
            .input
            .camera_3d
            .entity_world_bounds
            .get(&unit_id)
            .map(|(_, wmax)| wmax[1] - raw_world_y)
            .filter(|h| h.is_finite() && *h > 0.2)
            .unwrap_or_else(|| {
                let art_h = rt
                    .resources
                    .rules
                    .art()
                    .get(raw_type_name)
                    .map_or(0.0, |a| a.height as f32 * 0.42);
                let (fw, fh) = rt
                    .resources
                    .rules
                    .object(raw_type_name)
                    .map_or((1, 1), |o| o.foundation.dimensions());
                crate::sim::world::fps_structure_extents(raw_type_name, fw, fh, art_h)[1]
            });
        (struct_h * 0.78).clamp(1.15, 2.85)
    } else {
        fps_eye_height_for_category(ent.category())
    };
    let is_structure_ent = ent.category() == EntityCategory::Structure;
    let observer_follow_yaw = if !play_mode(state).controls_unit() {
        let obj = rt.resources.rules.object(raw_type_name);
        let has_turret = ent.category() == EntityCategory::Unit
            && obj.is_some_and(|o| o.has_turret);
        let body_yaw = unit_facing_to_world_yaw(
            ent.body_facing_current(sim.session().binary_frame()),
        );
        let aim_yaw = if has_turret {
            unit_facing_to_world_yaw(ent.pose.turret)
        } else {
            body_yaw
        };
        Some((body_yaw, aim_yaw))
    } else {
        None
    };
    let cam = &mut state.match_state.input.camera_3d;
    if let Some((body_yaw, aim_yaw)) = observer_follow_yaw {
        let now_secs = cam.last_step_secs.unwrap_or(0.0);
        let step_angle = |cur: f32, target: f32, alpha: f32| {
            let delta = (target - cur + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI;
            (cur + delta * alpha).rem_euclid(TAU)
        };
        cam.fps_smooth_body_yaw = step_angle(cam.fps_smooth_body_yaw, body_yaw, 0.25);
        cam.fps_smooth_aim_yaw = step_angle(cam.fps_smooth_aim_yaw, aim_yaw, 0.25);
        if now_secs - cam.fps_last_mouselook_secs >= 1.5 {
            cam.fps_yaw = step_angle(cam.fps_yaw, aim_yaw, 0.08);
        }
    }
    cam.fps_garrison_host_id = embarked_info.map(|(hid, _, _)| hid);
    cam.fps_embarked_kind = embarked_info.map(|(_, k, _)| k);
    let is_air_pose = air_capable && !sim_air_landed && raw_world_y > gy + 0.30;
    let jump_dist = (wx - cam.target_cell[0]).hypot(wz - cam.target_cell[1]);
    let smooth_xy = if is_air_pose && jump_dist < 2.2 {
        // Smooth out 15-30 Hz discrete sim-tick jumps across 60-144 FPS render frames for aircraft.
        let alpha_xy = 0.42_f32;
        [
            cam.target_cell[0] + (wx - cam.target_cell[0]) * alpha_xy,
            cam.target_cell[1] + (wz - cam.target_cell[1]) * alpha_xy,
        ]
    } else {
        [wx, wz]
    };
    let smooth_y = match cam.fps_base_world_y {
        Some(prev) if air_capable || raw_world_y > gy + 0.35 => {
            if (raw_world_y - prev).abs() < 2.0 {
                prev + (raw_world_y - prev) * 0.28
            } else {
                raw_world_y
            }
        }
        _ => raw_world_y,
    };
    cam.target_cell = smooth_xy;
    cam.fps_base_world_y = Some(smooth_y);
    cam.fps_eye_offset_y = eye_h;
    cam.fps_unit_owner = Some(owner_name);
    cam.fps_unit_type_upper = unit_type_upper;
    cam.fps_unit_is_structure = is_structure_ent;
    if is_structure_ent {
        cam.fps_third_person = true;
    }
    cam.fps_unit_is_deployed = is_deployed;
    cam.fps_unit_is_transport = is_transport_unit;
    cam.fps_unit_air_capable = air_capable;
    cam.fps_unit_manual_vtol_capable = manual_vtol_capable;
    cam.fps_unit_air_landed = sim_air_landed;
    sync_2d_camera_to_target(state);
}

/// Raw mouse delta handler (`DeviceEvent::MouseMotion`) for unlimited 360° FPS mouselook.
pub(crate) fn handle_fps_raw_motion(state: &mut AppState, dx: f32, dy: f32) {
    if !is_fps_input_captured(state) {
        return;
    }
    if dx.abs() < 0.01 && dy.abs() < 0.01 {
        return;
    }
    let cam = &mut state.match_state.input.camera_3d;
    cam.pilot_mouse_look(dx, dy, false);
    state.platform.window.request_redraw();
}

/// Direct mouse button handler when FPS mode captures pointer input.
pub(crate) fn handle_fps_mouse_button(
    state: &mut AppState,
    button: MouseButton,
    pressed: bool,
) -> bool {
    if !is_fps_input_captured(state) {
        return false;
    }
    if !play_mode(state).controls_unit() {
        if pressed {
            match button {
                MouseButton::Middle => {
                    hijack_aimed_or_nearest_unit(state);
                }
                MouseButton::Right => {
                    toggle_fps_third_person(state);
                }
                _ => {}
            }
        }
        return true;
    }
    match button {
        MouseButton::Left => {
            // Swallow both edges in ghost view. Holding LMB across an E
            // possession must not fire the new pilot's first round.
            if state.match_state.input.camera_3d.fps_unit_id.is_none() {
                state.match_state.input.camera_3d.fps_firing_held = false;
                return true;
            }
            if pressed && state.match_state.input.camera_3d.fps_unit_type_upper == "SPY"
                && controls_attached_unit(state)
            {
                // Disguise is an interaction, never a held attack.
                handle_fps_fire(state);
                return true;
            }
            state.match_state.input.camera_3d.fps_firing_held = pressed;
            sync_sim_fps_firing_held(state, pressed);
            if pressed {
                handle_fps_fire(state);
            }
            state.platform.window.request_redraw();
            true
        }
        MouseButton::Right => {
            state.match_state.input.camera_3d.fps_ads_held = pressed;
            state.platform.window.request_redraw();
            true
        }
        MouseButton::Middle => {
            if pressed {
                hijack_aimed_or_nearest_unit(state);
            }
            true
        }
        _ => true,
    }
}

/// True when the piloted unit has a genuine combat weapon or a special
/// left-click attack. Delegates directly to `Simulation::fps_entity_has_combat_weapon`
/// so non-combat support units (MCVs, engineers, spies, chrono miners, empty
/// `BFRT`, deployed structures) are rejected consistently while armed `FV` stays active.
pub(crate) fn fps_unit_has_combat_capability(state: &AppState, unit_id: u64) -> bool {
    if let Some(has_weapon) = state
        .match_state
        .sim_runtime
        .frame()
        .and_then(|f| f.object(unit_id))
        .map(|o| o.fps_has_combat_weapon())
    {
        return has_weapon;
    }
    let Some(rt) = state.match_state.sim_runtime.presentation() else {
        return false;
    };
    rt.simulation
        .fps_entity_has_combat_weapon(unit_id, &rt.resources.rules)
}

fn fps_tracer_style_for_type(type_upper: &str) -> ([f32; 3], bool) {
    match type_upper {
        "SREF" | "ATESLA" => ([0.35, 0.92, 1.0], true),
        "SHK" | "TESLA" | "TTNK" => ([0.45, 0.80, 1.0], true),
        "MGTK" => ([1.0, 0.44, 0.14], true),
        // Virusgun and ChronoMP5 are rifles. Tint their tracers without
        // classifying the projectile as a radiation or temporal beam.
        "CLEG" | "CIVAN" => ([0.25, 0.85, 1.0], true),
        "CCOMAND" => ([0.25, 0.85, 1.0], false),
        "DESO" => ([0.32, 1.0, 0.35], true),
        "VIRUS" => ([0.32, 1.0, 0.35], false),
        "YURI" | "YURIPR" | "INIT" | "YAPSYT" => ([0.85, 0.35, 1.0], true),
        _ => ([1.0, 0.78, 0.28], false),
    }
}

/// Fire a genuine 3D projectile from the possessed unit toward the crosshair convergence point.
pub(crate) fn handle_fps_fire(state: &mut AppState) -> bool {
    if !controls_attached_unit(state) { return false; }
    let cam = &mut state.match_state.input.camera_3d;
    let Some(id) = cam.fps_unit_id else { return false; };
    if matches!(cam.fps_unit_type_upper.as_str(), "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI") {
        // A click may only disarm. Repair, boarding and capture remain explicit F actions.
        let target = pick_fps_crosshair_target(state).0;
        if state.match_state.session_mode().is_network() {
            return schedule_fps_input(state, id, FpsInput::Fire {
                target, point: [0.; 3], force: false,
            }).is_some();
        }
        let result = state.match_state.sim_runtime
            .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
            .and_then(|rt| crate::sim::world::fps_units_allied::fps_engineer_disarm(
                &mut rt.simulation, id, target, &rt.resources.rules));
        return result.is_some_and(|action| apply_fps_interact_result(state, action));
    }
    if cam.fps_unit_type_upper == "SPY" {
        // Left-click only copies infantry. Entering a building spends the spy and needs F.
        let target = pick_fps_crosshair_target(state).0;
        if target
            .and_then(|target| state.match_state.sim_runtime.frame()?.object(target))
            .is_some_and(|e| e.category() == EntityCategory::Infantry)
        {
            if state.match_state.session_mode().is_network() {
                return schedule_fps_input(state, id, FpsInput::Fire {
                    target, point: [0.; 3], force: false,
                }).is_some();
            }
            return handle_fps_interact(state);
        }
        return false;
    }
    cam.fire_pose_drawn = false;
    cam.pending_trigger = Some((id, cam.last_step_secs.unwrap_or(0.0), cam.fps_yaw, cam.fps_pitch));
    state.platform.window.request_redraw();
    true
}

pub(crate) fn fps_uses_target_lock(state: &AppState) -> bool {
    let cam = &state.match_state.input.camera_3d;
    cam.fps_active && cam.fps_unit_id.is_some_and(|id| {
        state.match_state.sim_runtime.frame().and_then(|f| f.object(id))
            .is_some_and(|e| e.pilot_lock())
    })
}

/// Depth of the first blocking surface along the reticle. Use the same
/// wall panels and projectile rules as the muzzle sweep, including gaps.
fn shot_obstruction(state: &AppState, eye: Vec3, dir: Vec3, lock: bool) -> f32 {
    let cam = &state.match_state.input.camera_3d;
    let Some(rt) = state.match_state.sim_runtime.presentation() else { return 160.0 };
    let skip = shot_clearance(cam, eye, dir, lock);
    let start = eye + dir * skip;
    let ground = ray_intersect_terrain_forward(rt.simulation.resolved_terrain(), start, dir)
        .map_or(f32::INFINITY, |(_, _, _, t)| t);
    if lock { return skip + ground; }
    let length = ground.min(160.0);
    let hit = cam.fps_unit_id
        .and_then(|id| state.match_state.sim_runtime.frame()?.pilot_input(id)?.wall_owner)
        .and_then(|owner| rt.simulation.fps_aim_wall_t(
            owner, start.to_array(), (dir * length).to_array(), &rt.resources.rules,
        ));
    skip + length * hit.unwrap_or(1.0)
}

/// One convergence point for the barrel, shot and PiP. An ordinary ray
/// touches the front surface, never the center plane of a nearby object.
fn crosshair_point(state: &AppState, ray_orig: Vec3, ray_dir: Vec3) -> (Option<u64>, Vec3) {
    let cam = &state.match_state.input.camera_3d;
    let exclude = cam.fps_garrison_host_id.or(cam.fps_unit_id);
    let lock = fps_uses_target_lock(state);
    let limit = shot_obstruction(state, ray_orig, ray_dir, lock);
    if let Some((id, _, _, depth)) = pick_entity_along_ray(state, ray_orig, ray_dir, exclude, lock, limit, true) {
        if lock && let Some(ent) = state.match_state.sim_runtime.frame().and_then(|f| f.object(id)) {
            let (min, max) = entity_world_aabb_for_id(
                state, id, ent.category(), &ent.position, ent.type_ref(),
            );
            return (Some(id), (min + max) * 0.5);
        }
        return (Some(id), ray_orig + ray_dir * depth);
    }
    let origin = ray_orig + ray_dir * shot_clearance(cam, ray_orig, ray_dir, lock);
    let terrain = state.match_state.sim_runtime.presentation()
        .and_then(|v| v.simulation.resolved_terrain());
    let point = if !lock {
        // Shooting above a cliff or past a roof must stay on that exact ray.
        ray_orig + ray_dir * limit
    } else if let Some((x, z, y, _)) = ray_intersect_terrain_or_cliff_plateau(terrain, origin, ray_dir) {
        Vec3::new(x, y, z)
    } else if matches!(cam.fps_unit_type_upper.as_str(), "V3" | "DRED" | "DREAD" | "VLAD" | "BSUB") {
        let p = origin + ray_dir * 20.0;
        Vec3::new(p.x, sample_terrain_world_y(terrain, p.x, p.z), p.z)
    } else {
        origin + ray_dir * 45.0
    };
    (None, point)
}

fn fire_aligned_shot(state: &mut AppState) -> bool {
    if !controls_attached_unit(state) {
        return false;
    }
    let Some(unit_id) = state.match_state.input.camera_3d.fps_unit_id else {
        return false;
    };
    // Non-combat units (MCV/engineer/spy/unarmed miner, deployed structure)
    // never emit a shot, sound, recoil kick, or tracer.
    if !fps_unit_has_combat_capability(state, unit_id) {
        return false;
    }
    let ctrl_held = state
        .match_state
        .input
        .keys_held
        .contains(&KeyCode::ControlLeft)
        || state
            .match_state
            .input
            .keys_held
            .contains(&KeyCode::ControlRight);
    let now_secs = state
        .match_state
        .input
        .camera_3d
        .last_step_secs
        .unwrap_or(0.0);
    let (unit_type_upper, vet_rank, gunner_style, gat_stage_opt) = state
        .match_state
        .sim_runtime
        .frame()
        .and_then(|f| f.object(unit_id))
        .and_then(|ent| {
            let rt = state.match_state.sim_runtime.presentation()?;
            let raw = rt.simulation.interner().resolve(ent.type_ref());
            let upper = raw.to_ascii_uppercase();
            let rules = &rt.resources.rules;
            let obj = rules.object(raw);
            let gat_st = obj
                .filter(|o| o.is_gattling)
                .map(|_| ent.gattling_stage());
            let g_style = ent
                .fps_gunner_shot()
                .map(crate::sim::world::GunnerShot::tracer);
            Some((upper, ent.veterancy.rank_kind(), g_style, gat_st))
        })
        .unwrap_or_else(|| {
            (
                String::new(),
                crate::sim::combat::veterancy::VeterancyRank::Rookie,
                None,
                None,
            )
        });
    let (mut tracer_col, is_beam) = gunner_style.unwrap_or_else(|| fps_tracer_style_for_type(&unit_type_upper));
    if let Some(st) = gat_stage_opt {
        tracer_col = match st {
            0 => [1.0, 0.88, 0.42],
            1 => [1.0, 0.62, 0.16],
            _ => [1.0, 0.34, 0.10],
        };
    }
    if vet_rank == crate::sim::combat::veterancy::VeterancyRank::Elite {
        tracer_col = if is_beam {
            [
                (tracer_col[0] * 0.6 + 0.4).min(1.0),
                (tracer_col[1] * 0.7 + 0.25).min(1.0),
                (tracer_col[2] * 0.7 + 0.25).min(1.0),
            ]
        } else if gat_stage_opt.is_some_and(|st| st >= 2) {
            [1.0, 0.24, 0.10]
        } else {
            [1.0, 0.34, 0.16]
        };
    }
    let Some((eye, vp_mat, vp)) = active_camera_state_and_vp(state) else {
        return false;
    };
    let (aim_x, aim_y) = fps_aim_screen_point(state);
    let Some((ray_orig, ray_dir)) = screen_ray_from_vp(eye, vp_mat, vp, aim_x, aim_y) else {
        return false;
    };
    let (unit_cat, unit_turret_facing, unit_turret_idx) = state
        .match_state
        .sim_runtime
        .frame()
        .and_then(|f| f.object(unit_id))
        .map_or((EntityCategory::Unit, None, 0), |e| {
            (e.category(), Some(e.pose.turret), e.current_turret_index())
        });
    if unit_cat == EntityCategory::Structure {
        if !fps_unit_has_combat_capability(state, unit_id) {
            // A deployed miner building is attached only so `G` can pack it up:
            // no direct drive and no ordinary fire.
            return false;
        }
        let powered_off = state
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|rt| {
                let ent = state.match_state.sim_runtime.frame()?.object(unit_id)?;
                Some(!rt.simulation.fps_structure_has_power(
                    ent.owner(),
                    ent.type_ref(),
                    ent.building_online(),
                    ent.emp_remaining(),
                    &rt.resources.rules,
                ))
            })
            .unwrap_or(false);
        if powered_off {
            if now_secs - state.match_state.input.camera_3d.fps_last_shot_secs >= 0.8 {
                state.match_state.input.camera_3d.fps_last_shot_secs = now_secs;
                crate::app::input::messages::post_selection_navigation_text(state, "电力不足");
            }
            return false;
        }
    }
    let (aim_target_id, aim_world_pt) = crosshair_point(state, ray_orig, ray_dir);
    if state.match_state.session_mode().is_network() {
        let held = state.match_state.input.camera_3d.fps_firing_held;
        let point = aim_world_pt.to_array();
        let input = if held {
            FpsInput::HoldFire { target: aim_target_id, point, force: ctrl_held }
        } else {
            FpsInput::Fire { target: aim_target_id, point, force: ctrl_held }
        };
        if schedule_fps_input(state, unit_id, input).is_none() {
            return false;
        }
        state.match_state.input.camera_3d.last_sent_firing_held = Some(true);
        return true;
    }

    // Magnetron (`TELE`): a single click lifts an aimed vehicle or beams an
    // aimed building directly. Continuous hold-to-lift/drop is driven by
    // `step_held_keys`; Ctrl force-fire lets it target the player's own side.
    if unit_type_upper == "TELE" {
        let aim_world = if let Some(target_id) = aim_target_id {
            state
                .match_state
                .sim_runtime
                .frame()
                .and_then(|f| f.object(target_id))
                .map(|ent| {
                    let (b, e) = entity_3d_bounds_for_pos(
                        state,
                        ent.category(),
                        &ent.position,
                        ent.type_ref(),
                    );
                    Vec3::new(b.x, b.y + e.y * 0.55, b.z)
                })
                .unwrap_or_else(|| ray_orig + ray_dir * 8.0)
        } else if let Some((_, _, _, hit_t)) = ray_intersect_terrain_forward(
            state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|v| v.simulation.resolved_terrain()),
            ray_orig,
            ray_dir,
        ) {
            ray_orig + ray_dir * hit_t.clamp(2.0, 16.0)
        } else {
            ray_orig + ray_dir * 12.0
        };
        if let Some(target_id) = aim_target_id {
            let outcome = state
                .match_state
                .sim_runtime
                .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
                .and_then(|rt| {
                    rt.simulation.set_fps_force_fire_held(ctrl_held);
                    crate::sim::world::fps_units_sov_yuri::fps_magnetron_dual_attack(
                        &mut rt.simulation,
                        unit_id,
                        target_id,
                        aim_world.to_array(),
                        ctrl_held,
                        &rt.resources.rules,
                        Some(rt.resources.rules.overlay_registry()),
                        &mut crate::sim::world::FrameEffects::default(),
                    )
                });
            if let Some(outcome) = outcome {
                if let Some((from, to, color, hostile)) = outcome.tracer {
                    state
                        .match_state
                        .input
                        .camera_3d
                        .fps_pending_tracers
                        .push((Vec3::from_array(from), Vec3::from_array(to), color, hostile));
                }
                state.platform.window.request_redraw();
            }
        }
        return true;
    }

    // Stream B left-click dispatch: C4 units (other than Tanya / E7, who plant
    // C4 strictly via `F`) aiming at an admissible `CanC4=` building plant
    // the charge instead of firing. Tanya's left-click always fires her guns.
    let click_action = if matches!(unit_type_upper.as_str(), "TANY" | "E7") {
        None
    } else {
        state
            .match_state
            .sim_runtime
            .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
            .map(|rt| {
                crate::sim::world::fps_specials_b::fps_click_action(
                    &rt.simulation,
                    unit_id,
                    aim_target_id,
                    &rt.resources.rules,
                )
            })
    };
    if click_action == Some(crate::sim::world::fps_specials_b::FpsClickAction::PlantC4) {
        let Some(target_id) = aim_target_id else {
            return false;
        };
        let planted = state
            .match_state
            .sim_runtime
            .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
            .map(|rt| {
                rt.simulation.fps_plant_c4(
                    unit_id,
                    target_id,
                    &rt.resources.rules,
                    Some(rt.resources.rules.overlay_registry()),
                    &mut crate::sim::world::FrameEffects::default(),
                )
            });
        if planted == Some(true) {
            state.match_state.input.camera_3d.fps_c4_order_target = Some(target_id);
            crate::app::input::messages::post_selection_navigation_text(state, "C4 就位");
            state.platform.window.request_redraw();
            return true;
        }
        if unit_type_upper == "CCOMAND" {
            // Retail FakeC4 has no RTS PlantC4 walk-in order.
            if now_secs - state.match_state.input.camera_3d.fps_last_shot_secs >= 0.6 {
                state.match_state.input.camera_3d.fps_last_shot_secs = now_secs;
                crate::app::input::messages::post_selection_navigation_text(state, "靠近建筑后安放 C4");
            }
            return false;
        }
        if state.match_state.input.camera_3d.fps_c4_order_target != Some(target_id) {
            state.match_state.input.camera_3d.fps_c4_order_target = Some(target_id);
            if let Some(owner) = state.match_state.input.camera_3d.fps_unit_owner.clone() {
                crate::app::input::commands::schedule_command(
                    state,
                    &owner,
                    crate::sim::command::Command::PlantC4 {
                        attacker_id: unit_id,
                        target_building_id: target_id,
                    },
                );
                crate::app::input::messages::post_selection_navigation_text(state, "C4 接近");
            }
        }
        return true;
    }

    // Stream A fire gates: no invented round from an unarmed miner, no dog on
    // a non-infantry/Unnatural target, and no shot whose Verses are zero.
    let admission = state
        .match_state
        .sim_runtime
        .presentation()
        .map(|rt| {
            crate::sim::world::fps_specials_a::fps_fire_admission(
                &rt.simulation,
                unit_id,
                aim_target_id,
                &rt.resources.rules,
            )
        });
    let denial = match admission {
        Some(crate::sim::world::fps_specials_a::FpsFireAdmission::NoWeapon) => {
            Some("无武器")
        }
        Some(crate::sim::world::fps_specials_a::FpsFireAdmission::UnnaturalTarget) => {
            Some("目标无效")
        }
        Some(crate::sim::world::fps_specials_a::FpsFireAdmission::NonInfantryTarget) => {
            Some("仅限步兵")
        }
        Some(crate::sim::world::fps_specials_a::FpsFireAdmission::NoArmorDamage) => {
            Some("无法破甲")
        }
        _ => None,
    };
    if let Some(msg) = denial {
        if now_secs - state.match_state.input.camera_3d.fps_last_shot_secs >= 0.6 {
            state.match_state.input.camera_3d.fps_last_shot_secs = now_secs;
            crate::app::input::messages::post_selection_navigation_text(state, msg);
        }
        return false;
    }

    let cam = &state.match_state.input.camera_3d;
    let local_ports = cam.fps_local_ports.filter(|_| !cam.fps_third_person);
    let world_socket = |p| viewmodel_port_world(
        p, eye, vp_mat, vp[2] / vp[3].max(1.0), (aim_world_pt - eye).dot(ray_dir) * 0.75,
    );
    let ports = if let Some((first, other)) = local_ports {
        world_socket(first).map(|main| (main, other.and_then(world_socket), None))
    } else {
        cam.fps_vm_muzzle_world.map(|p| (p, cam.fps_vm_muzzle_alt_world, cam.fps_vm_muzzle_third_world))
    };
    let mount = ports.map(|tips| crate::render::world_3d_fx::select_muzzle(tips, cam.fps_shot_count));
    let paired_port = ports.and_then(|(first, second, third)| {
        if third.is_some() || cam.fps_garrison_host_id.is_some() {
            return None;
        }
        second.map(|alt| if cam.fps_shot_count % 2 == 0 { alt } else { first })
            .filter(|p| p.is_finite()).map(|p| p.to_array())
    });
    let (muzzle_world, turret_dir_opt, snap_turret_yaw) = {
        let cam = &state.match_state.input.camera_3d;
        let right = cam.flat_right();
        let up = right.cross(ray_dir).normalize_or(Vec3::Y);
        let terrain = state
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|v| v.simulation.resolved_terrain());
        let base_y = cam.fps_base_world_y.unwrap_or(0.0);
        if let Some(p) = mount.filter(|p| p.is_finite() && cam.fps_garrison_host_id.is_none()) {
            (p, None, None)
        } else if cam.fps_third_person {
            let aim_dx = aim_world_pt.x - cam.target_cell[0];
            let aim_dz = aim_world_pt.z - cam.target_cell[1];
            let aim_yaw_shot = if aim_dx * aim_dx + aim_dz * aim_dz > 0.04 {
                aim_dz.atan2(aim_dx).rem_euclid(TAU)
            } else {
                cam.fps_yaw
            };
            let to_aim_horiz = Vec3::new(aim_yaw_shot.cos(), 0.0, aim_yaw_shot.sin());
            let mut p = if cam.fps_garrison_host_id.is_some() {
                Vec3::new(
                    cam.target_cell[0],
                    base_y + cam.fps_eye_offset_y * 0.85,
                    cam.target_cell[1],
                ) + to_aim_horiz * 0.85
            } else if unit_cat == EntityCategory::Infantry {
                let unit_center = Vec3::new(
                    cam.target_cell[0],
                    base_y + cam.fps_eye_offset_y * 0.82,
                    cam.target_cell[1],
                );
                let to_aim = (aim_world_pt - unit_center).normalize_or(to_aim_horiz);
                unit_center + right * 0.14 + to_aim * 0.44
            } else {
                let third_p_model_key: String = state
                    .match_state
                    .sim_runtime
                    .frame()
                    .and_then(|f| f.object(unit_id))
                    .filter(|ent| ent.category() == EntityCategory::Unit && ent.is_fully_deployed())
                    .and_then(|_| {
                        state
                            .match_state
                            .sim_runtime
                            .presentation()
                            .and_then(|rt| {
                                rt.resources
                                    .rules
                                    .object(&unit_type_upper)
                                    .and_then(|o| o.unloading_class.as_ref())
                                    .map(|u| u.to_ascii_uppercase())
                            })
                    })
                    .unwrap_or_else(|| unit_type_upper.clone());
                let computed = state
                    .match_state
                    .match_presentation
                    .unit_atlas
                    .as_ref()
                    .and_then(|atlas| atlas.model(&third_p_model_key))
                    .and_then(|model| {
                        let (t_part, b_part) = model.gun_parts(unit_turret_idx);
                        let has_turret = t_part.is_some() || b_part.is_some();
                        let part = b_part.or(t_part).or_else(|| model.body())?;
                        let basis = crate::render::world_3d::vxl_to_world_basis();
                        let body_anchor = Mat4::from_translation(Vec3::new(
                            cam.target_cell[0],
                            base_y,
                            cam.target_cell[1],
                        )) * basis;
                        let body_rot = Mat4::from_rotation_z(-cam.fps_smooth_body_yaw);
                        let (aim_rot, fwd_for_proj) = if has_turret && unit_cat != EntityCategory::Aircraft {
                            (Mat4::from_rotation_z(-cam.fps_smooth_aim_yaw), to_aim_horiz)
                        } else {
                            let body_fwd = Vec3::new(
                                cam.fps_smooth_body_yaw.cos(),
                                0.0,
                                cam.fps_smooth_body_yaw.sin(),
                            );
                            (body_rot, body_fwd)
                        };
                        let turret_off_lep = state
                            .match_state
                            .sim_runtime
                            .presentation()
                            .and_then(|rt| {
                                let rules = &rt.resources.rules;
                                rules.art().get(&unit_type_upper)
                            })
                            .map_or(0, |a| a.turret_offset);
                        let pose_mat = if has_turret {
                            let disp = body_rot.transform_vector3(Vec3::new(
                                turret_off_lep as f32 * 0.165_728_15,
                                0.0,
                                0.0,
                            ));
                            Mat4::from_translation(disp) * aim_rot
                        } else {
                            aim_rot
                        };
                        let vxl = part.vxl();
                        let hva = part.hva();
                        let mut best_pt: Option<Vec3> = None;
                        let mut best_proj = f32::NEG_INFINITY;
                        for (limb_idx, limb) in vxl.limbs.iter().enumerate() {
                            let local = crate::render::world_3d::limb_local_transform(
                                limb, 0, hva, limb_idx,
                            );
                            let world_m = body_anchor * pose_mat * local;
                            let len_x = (limb.bounds[3] - limb.bounds[0]).max(0.0);
                            let mid_y = (limb.bounds[4] - limb.bounds[1]) * 0.5;
                            let mid_z = (limb.bounds[5] - limb.bounds[2]) * 0.56;
                            let tip = world_m.transform_point3(Vec3::new(len_x, mid_y, mid_z));
                            let proj = (tip.x - cam.target_cell[0]) * fwd_for_proj.x
                                + (tip.z - cam.target_cell[1]) * fwd_for_proj.z;
                            if proj > best_proj {
                                best_proj = proj;
                                best_pt = Some(tip);
                            }
                        }
                        best_pt.map(|tip| tip + fwd_for_proj * 0.06)
                    });
                computed.unwrap_or_else(|| {
                    let fallback_y = if unit_cat == EntityCategory::Aircraft {
                        base_y + 0.28
                    } else {
                        base_y + 0.58
                    };
                    Vec3::new(cam.target_cell[0], fallback_y, cam.target_cell[1]) + to_aim_horiz * 0.78
                })
            };
            let gy = sample_terrain_world_y(terrain, p.x, p.z);
            p.y = p.y.max(gy + 0.22);
            (p, Some(to_aim_horiz), None)
        } else {
            let _ = unit_turret_facing;
            let mut p = cam
                .fps_vm_muzzle_world
                .unwrap_or_else(|| eye + right * 0.10 - up * 0.02 + ray_dir * 0.48);
            let gy = sample_terrain_world_y(terrain, p.x, p.z);
            p.y = p.y.max(gy + 0.18);
            (p, None, None)
        }
    };
    if let Some(syaw) = snap_turret_yaw {
        state.match_state.input.camera_3d.fps_smooth_aim_yaw = syaw;
    }

    let third_person = state.match_state.input.camera_3d.fps_third_person;
    let bsub_torpedo = unit_type_upper == "BSUB"
        && state
            .match_state
            .sim_runtime
            .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
            .is_some_and(|rt| {
                !rt.simulation.fps_boomer_uses_cruise(
                    unit_id, aim_target_id, aim_world_pt.to_array(), &rt.resources.rules,
                )
            });
    let is_ballistic_missile =
        !bsub_torpedo && matches!(unit_type_upper.as_str(), "DRED" | "DREAD" | "VLAD" | "BSUB" | "V3");
    let _right_vec = ray_dir.cross(Vec3::Y).normalize_or(Vec3::X);

    let bullet_dir = if unit_type_upper == "ZEP" {
        // Kirov Airship: drop heavy bombs straight downward directly beneath the airship.
        Vec3::new(0.0, -1.0, 0.0)
    } else if is_ballistic_missile {
        // Solve parabolic arc so high-trajectory missiles climb skyward and slam down onto `aim_world_pt`.
        let g = 0.048_f32;
        let diff = aim_world_pt - muzzle_world;
        let horiz = Vec3::new(diff.x, 0.0, diff.z).length();
        let flight_ticks = (horiz / 1.15).clamp(22.0, 56.0);
        let vx = diff.x / flight_ticks;
        let vz = diff.z / flight_ticks;
        let vy = (diff.y + 0.5 * g * flight_ticks * flight_ticks) / flight_ticks;
        Vec3::new(vx, vy, vz)
    } else if bsub_torpedo || unit_type_upper == "SUB" {
        let mut h = aim_world_pt - muzzle_world;
        h.y = 0.0;
        let forward = Vec3::new(ray_dir.x, 0.0, ray_dir.z)
            .normalize_or(state.match_state.input.camera_3d.flat_forward());
        if h.dot(forward) > 0.0 { h.normalize_or(forward) } else { forward }
    } else {
        (aim_world_pt - muzzle_world).normalize_or(ray_dir)
    };
    let _ = turret_dir_opt;
    let spawn_origin = if unit_type_upper == "ZEP" && !third_person
        && state.match_state.input.camera_3d.fps_vm_muzzle_world.is_none()
    {
        let cam = &state.match_state.input.camera_3d;
        Vec3::new(cam.target_cell[0], cam.fps_base_world_y.unwrap_or(eye.y) - 0.12, cam.target_cell[1])
    } else {
        muzzle_world
    };
    let fire_report = if let Some(rt) = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
    {
        rt.simulation.set_fps_force_fire_held(ctrl_held);
        rt.simulation.set_fps_cover(state.match_state.input.camera_3d.fps_cover.clone());
        rt.simulation
            .set_fps_aim_world_hint(Some(aim_world_pt.to_array()));
        let count_before = rt.simulation.fps_bullets().len();
        let rep = rt.simulation.spawn_fps_bullet_with_ports(
            unit_id,
            aim_target_id,
            spawn_origin.to_array(),
            bullet_dir.to_array(),
            &rt.resources.rules,
            tracer_col,
            is_beam,
            paired_port,
        );
        if rep.is_some() && let Some(round) = rt.simulation.fps_bullets().get(count_before)
            && round.shooter_id == unit_id && round.passenger.is_none()
            && round.melee_kind.is_none() && !round.is_beam && !round.is_repair
            && !round.is_sonic && !round.is_mind_control(&rt.resources.rules)
        {
            state.match_state.input.camera_3d.kick_for_shot(round.gunner);
        }
        // Emit only after the simulation accepted a physical round. Its start
        // belongs to the firing frame, even if recoil moves the next frame.
        if rep.is_some() && local_ports.is_none() && (third_person || (unit_cat != EntityCategory::Infantry
            && state.match_state.input.camera_3d.fps_use_model_fp))
            && let Some(renderer) = state.renderer.world_3d_renderer.as_mut()
        {
            use crate::render::world_3d_fx::WeaponVfxKind;
            // A single trigger can release the hull gun and multiple passengers.
            for b in rt.simulation.fps_bullets().iter().skip(count_before) {
                if b.shooter_id != unit_id || b.melee_kind.is_some() || b.is_beam
                    || b.is_electric || b.is_repair || b.is_mind_control(&rt.resources.rules)
                    || b.is_sonic || b.projectile_name == "TORP" || unit_type_upper == "ZEP"
                {
                    continue;
                }
                // The IFV's delayed elite pair is fired by the simulation.
                // Draw both pairs at the first sample of each launch in the 3D pass.
                if unit_type_upper == "FV" && b.projectile_name.eq_ignore_ascii_case("AAHeatSeeker2") {
                    continue;
                }
                let kind = if b.homing_turn_rad > 0.0 { WeaponVfxKind::Rocket }
                    else if b.is_explosive { WeaponVfxKind::TankCannon }
                    else { WeaponVfxKind::SmallArms };
                renderer.vfx.spawn_weapon_muzzle_vfx(Vec3::from_array(b.start_pos),
                    Vec3::from_array(b.vel).normalize_or(ray_dir), kind, b.color, 0.75);
            }
        }
        // Sim-provided fire feedback is intentionally not surfaced; the crosshair
        // and shot effects already communicate the result.
        let _ = rt.simulation.take_fps_fire_feedback();
        rep
    } else {
        None
    };
    if let Some(report_sound) = fire_report {
        let cam = &mut state.match_state.input.camera_3d;
        if unit_type_upper == "CAOS" && let Some(renderer) = state.renderer.world_3d_renderer.as_mut() {
            renderer.vfx.spawn_chaos_cloud(Vec3::new(cam.target_cell[0],
                cam.fps_base_world_y.unwrap_or(0.0), cam.target_cell[1]));
        }
        cam.fps_last_shot_secs = now_secs;
        cam.fps_shot_count = cam.fps_shot_count.wrapping_add(1);
        if !report_sound.is_empty() {
            let sound_id = state.rules().map_or_else(
                || crate::rules::ruleset::SoundName::Unlisted(report_sound.as_str().into()),
                |r| r.sound_name(&report_sound),
            );
            state.match_state.match_audio.sound_events.push(
                crate::audio::events::GameSoundEvent::VocAt {
                    sound_id,
                    source: None,
                },
            );
        }
        state.platform.window.request_redraw();
        return true;
    }
    false
}

/// Deploy or undeploy the possessed unit (`G` key in first-person mode).
pub(crate) fn handle_fps_deploy(state: &mut AppState) -> bool {
    if !controls_attached_unit(state) {
        return false;
    }
    let Some(unit_id) = state.match_state.input.camera_3d.fps_unit_id else {
        return false;
    };
    if state.match_state.input.camera_3d.fps_unit_type_upper == "SPY" {
        // G copies infantry only, in either camera. F retains building infiltration.
        if !handle_fps_fire(state) {
            crate::app::input::messages::post_selection_navigation_text(state, "请瞄准另一名步兵进行伪装");
        }
        return true;
    }
    let ctrl_held = state
        .match_state
        .input
        .keys_held
        .contains(&KeyCode::ControlLeft)
        || state
            .match_state
            .input
            .keys_held
            .contains(&KeyCode::ControlRight);

    // During a threaded tick the presentation world has no entity store.
    // Defer classification to the synchronized owner instead of dropping G.
    if state.match_state.session_mode().is_network() {
        let sent = schedule_fps_input(state, unit_id, FpsInput::Deploy).is_some();
        if sent {
            let cam = &mut state.match_state.input.camera_3d;
            cam.last_sent_direct_move = None;
            cam.pending_trigger = None;
            cam.arm_fire_pose = false;
            cam.fire_pose_drawn = false;
        }
        return sent;
    }

    // This is a unit command. Reclaim the live simulation before checking
    // the actor so a deploy edge cannot disappear during a lent tick.
    let Some(rt) = state.match_state.sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
    else { return false; };
    let sim = &rt.simulation;
    let rules = &rt.resources.rules;
    let Some(entity) = sim.entities().get(unit_id) else { return false; };
    let raw_upper = sim.interner().resolve(entity.type_ref()).to_ascii_uppercase();
    let Some(object) = rules.object(&raw_upper) else { return false; };
    let chrono_miner = object.teleporter && object.harvester;
    if !chrono_miner && crate::sim::world::fps_specials_b::fps_unit_has_chrono_jump(sim, unit_id, rules) {
        // Chrono infantry use directional jumps. G must not jump to the reticle.
        return true;
    }
    let is_manual_harvester_g = chrono_miner || raw_upper == "HARV";

    // Chaos Drone G releases its nerve gas; Yuri/Yuri Prime emit the psi
    // shockwave. Both route through the Soviet/Yuri adapter owners.
    if raw_upper == "CAOS" {
        let affected = state
            .match_state
            .sim_runtime
            .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
            .map(|rt| {
                crate::sim::world::fps_units_sov_yuri::fps_chaos_drone_gas(
                    &mut rt.simulation,
                    unit_id,
                    ctrl_held,
                    &rt.resources.rules,
                )
            })
            .unwrap_or(0);
        let cam = &state.match_state.input.camera_3d;
        if let Some(renderer) = state.renderer.world_3d_renderer.as_mut() {
            renderer.vfx.spawn_chaos_cloud(Vec3::new(cam.target_cell[0],
                cam.fps_base_world_y.unwrap_or(0.0),cam.target_cell[1]));
        }
        let msg = if affected > 0 {
            format!("毒气 {affected}")
        } else {
            "毒气 空".to_string()
        };
        crate::app::input::messages::post_selection_navigation_text(state, &msg);
        state.platform.window.request_redraw();
        return true;
    }
    if raw_upper == "YURI" || raw_upper == "YURIPR" {
        let radius = state.match_state.sim_runtime.presentation().and_then(|rt| {
            let rules = &rt.resources.rules;
            let weapon = rules.object(&raw_upper)?.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY)?;
            rules.weapon_warhead(rules.weapon(weapon)?).map(|warhead| warhead.cell_spread_f64 as f32)
        }).unwrap_or(if raw_upper == "YURIPR" { 5.0 } else { 3.0 });
        let struck = state
            .match_state
            .sim_runtime
            .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
            .map(|rt| {
                crate::sim::world::fps_units_sov_yuri::fps_yuri_psi_shockwave(
                    &mut rt.simulation,
                    unit_id,
                    ctrl_held,
                    &rt.resources.rules,
                    Some(rt.resources.rules.overlay_registry()),
                    &mut crate::sim::world::FrameEffects::default(),
                )
            })
            .unwrap_or(0);
        let cam = &state.match_state.input.camera_3d;
        if let Some(renderer) = state.renderer.world_3d_renderer.as_mut() {
            renderer.vfx.spawn_psi_pulse(Vec3::new(cam.target_cell[0],
                cam.fps_base_world_y.unwrap_or(0.0) + 0.06, cam.target_cell[1]), radius);
        }
        crate::app::input::messages::post_selection_navigation_text(
            state,
            &format!("震荡 {struck}"),
        );
        state.platform.window.request_redraw();
        return true;
    }

    // Everything else uses the shared deploy entry: infantry deployer stances
    // (Yuri/Desolator), deploy-fire units (Chaos Drone), MCVs and the deployed
    // miner building's pack-up branch.
    state.match_state.input.camera_3d.fps_was_moving_keys = false;
    let outcome = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
        .map(|rt| {
            rt.simulation
                .toggle_fps_deploy(&rt.resources.rules, Some(rt.resources.rules.overlay_registry()))
        });
    let Some(res) = outcome else {
        return false;
    };
    sync_fps_camera_pose(state);
    match res {
        Ok(true) => {
            let is_transport_g = state
                .match_state
                .sim_runtime
                .frame()
                .zip(state.match_state.sim_runtime.presentation())
                .and_then(|(frame, rt)| {
                    let e = frame.object(unit_id)?;
                    let obj = rt
                        .resources
                        .rules
                        .object(rt.simulation.interner().resolve(e.type_ref()))?;
                    Some(
                        matches!(e.category(), EntityCategory::Unit | EntityCategory::Aircraft)
                            && obj.passengers > 0
                            && !obj.is_simple_deployer,
                    )
                })
                .unwrap_or(false);
            let msg = if is_manual_harvester_g {
                "倒矿完成"
            } else if is_transport_g {
                "卸客完成"
            } else {
                "已部署"
            };
            crate::app::input::messages::post_selection_navigation_text(state, msg);
            state.platform.window.request_redraw();
            true
        }
        Ok(false) => {
            crate::app::input::messages::post_selection_navigation_text(state, "已解除部署");
            state.platform.window.request_redraw();
            true
        }
        Err(_) => false,
    }
}

/// Apply one unified sim interaction result to the FPS camera: message,
/// tracer, and a same-owner re-attach when the adapter replaced the unit.
fn apply_fps_interact_result(
    state: &mut AppState,
    result: crate::sim::world::FpsInteractResult,
) -> bool {
    if !result.consumed {
        return false;
    }
    // Give drivers feedback even if a missed pickup produced no tracer.
    let cam = &state.match_state.input.camera_3d;
    if let Some(message) = result.message.as_deref()
        && (cam.fps_unit_is_transport
            || matches!(
                cam.fps_unit_type_upper.as_str(),
                "SPY" | "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI"
            )
            || message.contains("载具")
            || message.contains("登车")
            || message.contains("装载"))
    {
        crate::app::input::messages::post_selection_navigation_text(state, message);
    }
    if let Some((from, to, color, hostile)) = result.tracer {
        state
            .match_state
            .input
            .camera_3d
            .fps_pending_tracers
            .push((Vec3::from_array(from), Vec3::from_array(to), color, hostile));
    }
    if let Some(new_id) = result.new_attached_id {
        let cam = &state.match_state.input.camera_3d;
        if cam.fps_unit_id != Some(new_id) {
            let current_owner = cam.fps_unit_owner.clone();
            let same_owner = state
                .match_state
                .sim_runtime
                .frame()
                .zip(state.match_state.sim_runtime.presentation())
                .and_then(|(frame, rt)| {
                    let entity = frame.object(new_id)?;
                    Some(
                        rt.simulation
                            .interner()
                            .resolve(entity.owner())
                            .to_owned()
                            == current_owner.as_deref().unwrap_or_default(),
                    )
                })
                .unwrap_or(false);
            // Only follow a replacement the player already owns (deploy
            // successor, boarded transport); never hijack an enemy target.
            if same_owner {
                let _ = possess_fps_unit(state, new_id, false, false);
            }
        }
    }
    sync_fps_camera_pose(state);
    state.platform.window.request_redraw();
    true
}

/// `F` interaction for the piloted unit (engineer/spy/C4/garrison/transport/
/// miner, then Soviet/Yuri specials). Non-consuming air units fall back to the
/// takeoff/landing toggle.
pub(crate) fn handle_fps_interact(state: &mut AppState) -> bool {
    if !controls_attached_unit(state) {
        return false;
    }
    let Some(unit_id) = state.match_state.input.camera_3d.fps_unit_id else {
        return false;
    };
    let ctrl_held = state
        .match_state
        .input
        .keys_held
        .contains(&KeyCode::ControlLeft)
        || state
            .match_state
            .input
            .keys_held
            .contains(&KeyCode::ControlRight);
    let (target_id, aim_cell) = pick_fps_crosshair_target(state);
    if state.match_state.session_mode().is_network() {
        let input = FpsInput::Interact { target: target_id, cell: aim_cell, force: ctrl_held };
        return schedule_fps_input(state, unit_id, input).is_some();
    }
    let result = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
        .map(|rt| {
            rt.simulation.fps_handle_interact_f(
                unit_id,
                target_id,
                aim_cell,
                ctrl_held,
                &rt.resources.rules,
                Some(rt.resources.rules.overlay_registry()),
                &mut crate::sim::world::FrameEffects::default(),
            )
        });
    if let Some(result) = result
        && result.consumed
    {
        return apply_fps_interact_result(state, result);
    }
    if state.match_state.input.camera_3d.fps_unit_air_capable {
        if state.match_state.input.camera_3d.fps_unit_manual_vtol_capable {
            toggle_fps_air_takeoff_land(state);
        } else {
            crate::app::input::messages::post_selection_navigation_text(
                state,
                "不可手动起降",
            );
            state.platform.window.request_redraw();
        }
        return true;
    }
    false
}

/// `R` special for the piloted unit (weapon toggles, RTB/rearm, unload-all,
/// chrono-miner return, Soviet/Yuri switches).
pub(crate) fn handle_fps_special_r(state: &mut AppState) -> bool {
    if !controls_attached_unit(state) {
        return false;
    }
    let Some(unit_id) = state.match_state.input.camera_3d.fps_unit_id else {
        return false;
    };
    let (target_id, _aim_cell) = pick_fps_crosshair_target(state);
    if state.match_state.session_mode().is_network() {
        return schedule_fps_input(state, unit_id, FpsInput::Special { target: target_id }).is_some();
    }
    let result = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
        .map(|rt| {
            rt.simulation.fps_handle_special_r(
                unit_id,
                target_id,
                &rt.resources.rules,
                Some(rt.resources.rules.overlay_registry()),
                &mut crate::sim::world::FrameEffects::default(),
            )
        });
    if let Some(result) = result
        && result.consumed
    {
        return apply_fps_interact_result(state, result);
    }
    false
}

/// Warp any `Teleporter=`/Teleport-locomotor FPS unit to the crosshair cell
/// through the single chrono owner (`fps_chrono_teleport_to`).
fn fps_chrono_deploy_to_aim(state: &mut AppState, unit_id: u64) -> bool {
    let Some((eye, vp_mat, vp)) = active_camera_state_and_vp(state) else {
        return false;
    };
    let Some((ray_orig, ray_dir)) = screen_ray_from_vp(
        eye,
        vp_mat,
        vp,
        vp[0] + vp[2] * 0.5,
        vp[1] + vp[3] * 0.5,
    ) else {
        return false;
    };
    let target_pt = {
        let terrain = state
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|v| v.simulation.resolved_terrain());
        if let Some((_, _, _, hit_t)) = ray_intersect_terrain_forward(terrain, ray_orig, ray_dir) {
            ray_orig + ray_dir * hit_t.clamp(2.0, 18.0)
        } else {
            ray_orig + ray_dir * 12.0
        }
    };
    if state.match_state.session_mode().is_network() {
        return schedule_fps_input(state, unit_id, FpsInput::Teleport { point: target_pt.to_array() }).is_some();
    }
    let res = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
        .map(|rt| {
            rt.simulation.fps_chrono_teleport_to(
                unit_id,
                target_pt.x,
                target_pt.z,
                &rt.resources.rules,
                &mut crate::sim::world::FrameEffects::default(),
            )
        });
    match res {
        Some(Ok(dest)) => {
            state
                .match_state
                .input
                .camera_3d
                .fps_pending_tracers
                .push((eye - Vec3::Y * 0.2, Vec3::from_array(dest), [0.25, 0.92, 1.0], true));
            sync_fps_camera_pose(state);
            crate::app::input::messages::post_selection_navigation_text(state, "传送完成");
            state.platform.window.request_redraw();
            true
        }
        Some(Err(_)) => false,
        None => false,
    }
}

/// Toggle 3D RTS camera view and hotkey lock (~ in non-FPS 3D mode).
/// Toggle between Perspective and Orthographic/Isometric projection in non-FPS 3D mode (`F4`).
pub(crate) fn toggle_3d_projection(state: &mut AppState) {
    let cam = &mut state.match_state.input.camera_3d;
    if !cam.enabled || cam.fps_active {
        return;
    }
    cam.ortho_projection = !cam.ortho_projection;
    let msg = if cam.ortho_projection {
        "3D 视角：等距正交 (F4 切回透视)"
    } else {
        "3D 视角：透视模式 (F4 切换等距)"
    };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    state.platform.window.request_redraw();
}

pub(crate) fn toggle_rts_view_lock(state: &mut AppState) {
    let state_ref = state;
    let locked_level = {
        let terrain = state_ref
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|v| v.simulation.resolved_terrain());
        let tc = state_ref.match_state.input.camera_3d.target_cell;
        sample_terrain_world_y(terrain, tc[0], tc[1]) / ELEVATION_TO_WORLD
    };
    {
        let cam = &mut state_ref.match_state.input.camera_3d;
        if !cam.enabled || cam.fps_active {
            return;
        }
        cam.rts_view_locked = !cam.rts_view_locked;
        if cam.rts_view_locked {
            cam.rts_locked_level = locked_level;
        }
        cam.clear_drag();
    }
    let locked = state_ref.match_state.input.camera_3d.rts_view_locked;
    if locked {
        let target = state_ref.match_state.input.camera_3d.target_cell;
        let lx = (target[0] * 256.0).round() as i32;
        let ly = (target[1] * 256.0).round() as i32;
        let lz = (locked_level * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32).round() as i32;
        crate::app::input::camera::center_camera_on_lepton_point(state_ref, lx, ly, lz);
        sync_locked_target_from_2d_camera(state_ref);
    }
    let msg = if locked {
        "视角锁定 (左右键同按拖动可调角度)"
    } else {
        "视角自由"
    };
    crate::app::input::messages::post_selection_navigation_text(state_ref, msg);
    state_ref.platform.window.request_redraw();
}

/// Handle pointer button press/release over the tactical viewport when 3D mode is active.
/// Returns `true` if the event was consumed by 3D camera drag controls.
pub(crate) fn handle_mouse_button(
    state: &mut AppState,
    button: MouseButton,
    pressed: bool,
) -> bool {
    if !state.match_state.input.camera_3d.enabled || state.match_state.paused() {
        return false;
    }
    if !state.match_state.input.camera_3d.fps_active
        && state.match_state.input.camera_3d.rts_view_locked
    {
        let over_battlefield = crate::app::input::camera::cursor_over_battlefield(state);
        let cursor = [
            state.match_state.input.cursor_x,
            state.match_state.input.cursor_y,
        ];
        if button == MouseButton::Left {
            let cam = &mut state.match_state.input.camera_3d;
            if pressed {
                if over_battlefield {
                    cam.left_held_locked = true;
                    if cam.right_held_locked {
                        // LMB+RMB chord in locked mode: orbit freely and keep new angle locked on release.
                        cam.orbit_dragging = true;
                        cam.pan_dragging = false;
                        cam.right_press_anchor = None;
                        cam.last_drag_cursor = Some(cursor);
                        cam.locked_chord_consumed_left = true;
                        cam.locked_chord_consumed_right = true;
                        state.match_state.input.tactical_mouse.cancel_mouse_drag();
                        state.match_state.input.tactical_mouse.release();
                        return true;
                    }
                }
                return false;
            }
            cam.left_held_locked = false;
            let was_chord = cam.locked_chord_consumed_left || cam.orbit_dragging;
            cam.locked_chord_consumed_left = false;
            if cam.orbit_dragging {
                cam.orbit_dragging = false;
                cam.last_drag_cursor = None;
            }
            if was_chord {
                state.match_state.input.tactical_mouse.cancel_mouse_drag();
                state.match_state.input.tactical_mouse.release();
                return true;
            }
            return false;
        }
        if button == MouseButton::Right {
            let cam = &mut state.match_state.input.camera_3d;
            if pressed {
                if over_battlefield {
                    cam.right_held_locked = true;
                    if cam.left_held_locked {
                        // LMB+RMB chord in locked mode: cancel any in-progress LMB box select & start orbit.
                        cam.orbit_dragging = true;
                        cam.pan_dragging = false;
                        cam.right_press_anchor = None;
                        cam.last_drag_cursor = Some(cursor);
                        cam.locked_chord_consumed_left = true;
                        cam.locked_chord_consumed_right = true;
                        state.match_state.input.tactical_mouse.cancel_mouse_drag();
                        state.match_state.input.tactical_mouse.release();
                        return true;
                    }
                    cam.right_press_anchor = Some(cursor);
                    cam.pan_dragging = false;
                }
                return false;
            }
            cam.right_held_locked = false;
            cam.right_press_anchor = None;
            let was_chord = cam.locked_chord_consumed_right || cam.orbit_dragging;
            cam.locked_chord_consumed_right = false;
            if cam.orbit_dragging {
                cam.orbit_dragging = false;
            }
            let was_pan = cam.pan_dragging;
            cam.pan_dragging = false;
            if !cam.orbit_dragging && !cam.pan_dragging {
                cam.last_drag_cursor = None;
            }
            if was_chord || was_pan {
                state.match_state.input.tactical_mouse.cancel_mouse_drag();
                state.match_state.input.tactical_mouse.release();
                return true;
            }
            return false;
        }
        if button == MouseButton::Middle {
            let cam = &mut state.match_state.input.camera_3d;
            if pressed {
                if !over_battlefield {
                    return false;
                }
                cam.pan_dragging = true;
                cam.last_drag_cursor = Some(cursor);
                return true;
            }
            let was_pan = cam.pan_dragging;
            cam.pan_dragging = false;
            cam.last_drag_cursor = None;
            return was_pan;
        }
        return false;
    }
    if button != MouseButton::Right && button != MouseButton::Middle {
        return false;
    }
    let over_battlefield = crate::app::input::camera::cursor_over_battlefield(state);
    let cursor = [
        state.match_state.input.cursor_x,
        state.match_state.input.cursor_y,
    ];
    let cam = &mut state.match_state.input.camera_3d;
    if pressed {
        if !over_battlefield {
            return false;
        }
        if button == MouseButton::Right {
            // Defer orbit capture until pointer drags past threshold so short right-clicks emit RA2 orders/cancel.
            cam.right_press_anchor = Some(cursor);
            cam.orbit_dragging = false;
            return false;
        }
        cam.pan_dragging = true;
        cam.last_drag_cursor = Some(cursor);
        return true;
    }
    let was_dragging = match button {
        MouseButton::Right => {
            cam.right_press_anchor = None;
            let was = cam.orbit_dragging;
            cam.orbit_dragging = false;
            was
        }
        MouseButton::Middle => {
            let was = cam.pan_dragging;
            cam.pan_dragging = false;
            was
        }
        _ => false,
    };
    if !cam.orbit_dragging && !cam.pan_dragging {
        cam.last_drag_cursor = None;
    }
    was_dragging
}

/// Handle cursor motion while orbiting or panning in 3D mode.
pub(crate) fn handle_cursor_moved(state: &mut AppState) -> bool {
    let cursor = [
        state.match_state.input.cursor_x,
        state.match_state.input.cursor_y,
    ];
    if !state.match_state.input.camera_3d.enabled || state.match_state.paused() {
        return false;
    }
    let locked_rts = !state.match_state.input.camera_3d.fps_active
        && state.match_state.input.camera_3d.rts_view_locked;
    if locked_rts {
        if state.match_state.input.camera_3d.orbit_dragging {
            let cam = &mut state.match_state.input.camera_3d;
            let prev = cam.last_drag_cursor.unwrap_or(cursor);
            let dx = cursor[0] - prev[0];
            let dy = cursor[1] - prev[1];
            cam.last_drag_cursor = Some(cursor);
            cam.yaw = (cam.yaw + dx * ORBIT_SENSITIVITY).rem_euclid(TAU);
            cam.pitch = (cam.pitch + dy * ORBIT_SENSITIVITY).clamp(MIN_PITCH, MAX_PITCH);
            state.platform.window.request_redraw();
            return true;
        }
        if let Some(anchor) = state.match_state.input.camera_3d.right_press_anchor
            && !state.match_state.input.camera_3d.pan_dragging
        {
            let dist = (cursor[0] - anchor[0]).hypot(cursor[1] - anchor[1]);
            if dist <= ORBIT_DRAG_THRESHOLD_PX {
                return false;
            }
            let cam = &mut state.match_state.input.camera_3d;
            cam.pan_dragging = true;
            cam.last_drag_cursor = Some(cursor);
            state.match_state.input.tactical_mouse.cancel_mouse_drag();
        }
        let cam = &mut state.match_state.input.camera_3d;
        if !cam.pan_dragging {
            return false;
        }
        let prev = cam.last_drag_cursor.unwrap_or(cursor);
        let dx = cursor[0] - prev[0];
        let dy = cursor[1] - prev[1];
        cam.last_drag_cursor = Some(cursor);
        // Middle-drag pans directly 1:1 with cursor drag; Right-drag drives 2D RA2 joystick scroll in step_held_keys too.
        if cam.right_press_anchor.is_none() {
            let z = state.match_state.input.zoom_level.max(0.25);
            let sw = state.render_width() as f32;
            let sh = state.render_height() as f32;
            state.match_state.input.camera_x -= dx / z;
            state.match_state.input.camera_y -= dy / z;
            crate::app::input::camera::clamp_camera_to_playable_area(state, sw, sh);
        }
        sync_locked_target_from_2d_camera(state);
        state.platform.window.request_redraw();
        return true;
    }
    if state.match_state.input.camera_3d.fps_active && !state.match_state.paused() {
        // When `fps_free_cursor_look` is active, raw DeviceEvent::MouseMotion drives mouselook;
        // only fall back to RMB drag when the pointer is released via ~.
        if state.match_state.input.camera_3d.fps_free_cursor_look {
            return false;
        }
    }
    if let Some(anchor) = state.match_state.input.camera_3d.right_press_anchor
        && !state.match_state.input.camera_3d.orbit_dragging
    {
        let dist = (cursor[0] - anchor[0]).hypot(cursor[1] - anchor[1]);
        if dist <= ORBIT_DRAG_THRESHOLD_PX {
            return false;
        }
        let cam = &mut state.match_state.input.camera_3d;
        cam.orbit_dragging = true;
        cam.last_drag_cursor = Some(cursor);
        state.match_state.input.tactical_mouse.cancel_mouse_drag();
    }
    let cam = &mut state.match_state.input.camera_3d;
    if !cam.orbit_dragging && !cam.pan_dragging {
        return false;
    }
    let Some(prev) = cam.last_drag_cursor else {
        cam.last_drag_cursor = Some(cursor);
        return true;
    };
    let dx = cursor[0] - prev[0];
    let dy = cursor[1] - prev[1];
    cam.last_drag_cursor = Some(cursor);

    if cam.orbit_dragging {
        if cam.fps_active {
            cam.pilot_mouse_look(dx, dy, true);
        } else {
            cam.yaw = (cam.yaw + dx * ORBIT_SENSITIVITY).rem_euclid(TAU);
            cam.pitch = (cam.pitch + dy * ORBIT_SENSITIVITY).clamp(MIN_PITCH, MAX_PITCH);
        }
    }
    if cam.pan_dragging {
        let right = cam.flat_right();
        let fwd = cam.flat_forward();
        let scale = (cam.distance * 0.0022).max(0.02);
        let delta = (-right * dx + fwd * dy) * scale;
        cam.target_cell[0] += delta.x;
        cam.target_cell[1] += delta.z;
    }
    clamp_target_to_map(state);
    sync_2d_camera_to_target(state);
    state.platform.window.request_redraw();
    true
}

/// Zoom orbit distance in 3D tactical mode. FPS keeps the attached unit on the wheel.
pub(crate) fn handle_mouse_wheel(state: &mut AppState, lines: f32) -> bool {
    if !state.match_state.input.camera_3d.enabled {
        if state.match_state.input.camera_3d.pilot_map
            && crate::app::input::camera::cursor_over_battlefield(state)
        {
            crate::app::input::camera::cycle_view_distance(state, lines);
            return true;
        }
        return false;
    }
    if state.match_state.input.camera_3d.fps_active {
        let cam = &mut state.match_state.input.camera_3d;
        cam.zoom_ghost(lines);
        state.platform.window.request_redraw();
        return true;
    }
    if !crate::app::input::camera::cursor_over_battlefield(state) {
        return false;
    }
    let factor = 0.88_f32.powf(lines);
    let cam = &mut state.match_state.input.camera_3d;
    cam.distance = (cam.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
    state.platform.window.request_redraw();
    true
}

fn sync_locked_target_from_2d_camera(state: &mut AppState) {
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    let zoom_2d = state.match_state.input.zoom_level.max(0.25);
    let wx = state.match_state.input.camera_x + (vx as f32 + vw as f32 * 0.5) / zoom_2d;
    let wy = state.match_state.input.camera_y + (vy as f32 + vh as f32 * 0.5) / zoom_2d;
    let locked_level = state.match_state.input.camera_3d.rts_locked_level;
    let lz = (locked_level * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
        .round() as i32;
    let lift_px = crate::util::native_x87::adjust_for_z_standard(lz) as f32;
    let (fx, fy) = crate::map::terrain::screen_to_iso(wx, wy + lift_px);
    let (tx, tz) = if let Some(terrain) = state
        .match_state
        .sim_runtime
        .presentation()
        .and_then(|v| v.simulation.resolved_terrain())
    {
        (
            (fx + 0.5).clamp(0.0, f32::from(terrain.width()).max(1.0)),
            (fy + 0.5).clamp(0.0, f32::from(terrain.height()).max(1.0)),
        )
    } else {
        (fx + 0.5, fy + 0.5)
    };
    state.match_state.input.camera_3d.target_cell = [tx, tz];
}

/// Advance continuous WASD / Arrow / Q / E 3D camera & standalone FPS motion once per frame.
pub(crate) fn step_held_keys(state: &mut AppState, now_secs: f64) {
    if state.match_state.paused() {
        return;
    }
    sync_network_camera(state, now_secs);
    if !state.match_state.input.camera_3d.enabled {
        return;
    }
    let cam = &mut state.match_state.input.camera_3d;
    if let Some(last) = cam.last_step_secs {
        cam.recoil.advance((now_secs - last).max(0.) as f32);
    }
    sync_fps_camera_pose(state);
    let dt = match state.match_state.input.camera_3d.last_step_secs {
        Some(prev) => ((now_secs - prev) as f32).clamp(0.0, 0.1),
        None => 0.016,
    };
    state.match_state.input.camera_3d.last_step_secs = Some(now_secs);
    if dt <= 0.0 {
        return;
    }

    if state.match_state.input.camera_3d.fps_active {
        let held = &state.match_state.input.keys_held;
        let mut move_fwd = 0.0_f32;
        let mut move_right = 0.0_f32;
        let mut turn_yaw = 0.0_f32;
        if held.contains(&KeyCode::KeyW) || held.contains(&KeyCode::ArrowUp) {
            move_fwd += 1.0;
        }
        if held.contains(&KeyCode::KeyS) || held.contains(&KeyCode::ArrowDown) {
            move_fwd -= 1.0;
        }
        if held.contains(&KeyCode::KeyD) {
            move_right += 1.0;
        }
        if held.contains(&KeyCode::KeyA) {
            move_right -= 1.0;
        }
        if held.contains(&KeyCode::KeyQ) || held.contains(&KeyCode::ArrowLeft) {
            turn_yaw -= 1.0;
        }
        if held.contains(&KeyCode::ArrowRight) {
            turn_yaw += 1.0;
        }
        if turn_yaw != 0.0 {
            let cam = &mut state.match_state.input.camera_3d;
            let sens = if cam.fps_ads_held { 1.1 } else { 2.2 };
            cam.fps_yaw = (cam.fps_yaw + turn_yaw * sens * dt).rem_euclid(TAU);
            cam.fps_last_mouselook_secs = cam.last_step_secs.unwrap_or(0.0);
            state.platform.window.request_redraw();
        }
        if let Some(fps_id) = state.match_state.input.camera_3d.fps_unit_id {
            if !controls_attached_unit(state) {
                return;
            }
            let sprint = held.contains(&KeyCode::ShiftLeft) || held.contains(&KeyCode::ShiftRight);
            // The shoulder, sight and projection use one transition,
            // advanced before the first aim ray is resolved this frame.
            let cam = &mut state.match_state.input.camera_3d;
            let ads_target = if cam.fps_ads_held { 1.0 } else { 0.0 };
            let ads_delta = ads_target - cam.fps_vm_ads_t;
            cam.fps_vm_ads_t = if ads_delta.abs() < 0.002 {
                ads_target
            } else {
                ads_target - ads_delta * (-17.0 * dt).exp()
            };
            let aim_yaw_rad = if state.match_state.input.camera_3d.fps_third_person {
                if let Some((eye, vp_mat, vp)) = active_camera_state_and_vp(state) {
                    let (ax, ay) = fps_aim_screen_point(state);
                    if let Some((ray_orig, ray_dir)) = screen_ray_from_vp(eye, vp_mat, vp, ax, ay) {
                        let (_, aim_pt) = crosshair_point(state, ray_orig, ray_dir);
                        let cam = &state.match_state.input.camera_3d;
                        let dx = aim_pt.x - cam.target_cell[0];
                        let dz = aim_pt.z - cam.target_cell[1];
                        let fwd = cam.flat_forward();
                        if dx * dx + dz * dz > 0.04 && (dx * fwd.x + dz * fwd.z) > 0.1 {
                            dz.atan2(dx).rem_euclid(TAU)
                        } else {
                            cam.fps_yaw
                        }
                    } else {
                        state.match_state.input.camera_3d.fps_yaw
                    }
                } else {
                    state.match_state.input.camera_3d.fps_yaw
                }
            } else {
                state.match_state.input.camera_3d.fps_yaw
            };
            let aim_facing = world_yaw_to_ra2_facing(aim_yaw_rad);
            let (is_aircraft, unit_category, hull_drive) = state
                .match_state
                .sim_runtime
                .frame()
                .and_then(|f| f.object(fps_id))
                .map_or((false, EntityCategory::Unit, false), |ent| {
                    (ent.category() == EntityCategory::Aircraft, ent.category(), state.match_state.sim_runtime.frame().and_then(|f| f.pilot_input(fps_id)).is_some_and(|p|p.hull))
                });
            let cam = &state.match_state.input.camera_3d;
            // Use exactly the aim frame carried by Move. A close object
            // under a third-person reticle must never bias the controls.
            let forward = if hull_drive {
                let [x, z] = crate::sim::world::Simulation::fps_hull_axis(aim_facing);
                Vec3::new(x, 0., z)
            } else { cam.flat_forward() };
            let right = Vec3::new(-forward.z, 0., forward.x);
            let dir = (forward * move_fwd + right * move_right).normalize_or_zero();
            let speed_scale = if sprint { 1.35_f32 } else { 1.0_f32 };
            // A deployed miner building only turns the view; WASD and fire are
            // locked. Chrono infantry warps on held movement, while a Chrono
            // Miner keeps ordinary driving (and uses G to return home).
            let can_drive = cam.fps_garrison_host_id.is_none()
                && crate::sim::world::fps_specials_a::fps_direct_drive_allowed(unit_category);
            let chrono_jump = can_drive
                && !is_harvester_type_name(&cam.fps_unit_type_upper)
                && state
                    .match_state
                    .sim_runtime
                    .frame()
                    .and_then(|f| f.object(fps_id))
                    .map_or_else(
                        || {
                            state
                                .match_state
                                .sim_runtime
                                .presentation()
                                .is_some_and(|rt| {
                                    crate::sim::world::fps_specials_b::fps_unit_has_chrono_jump(
                                        &rt.simulation,
                                        fps_id,
                                        &rt.resources.rules,
                                    )
                                })
                        },
                        |e| e.fps_has_chrono_jump(),
                    );
            let robot_blocked = state.match_state.input.camera_3d.fps_unit_type_upper == "ROBO"
                && state
                    .match_state
                    .sim_runtime
                    .frame()
                    .and_then(|f| f.object(fps_id))
                    .map_or_else(
                        || {
                            state
                                .match_state
                                .sim_runtime
                                .presentation()
                                .is_some_and(|rt| {
                                    crate::sim::world::fps_units_allied::fps_robot_tank_operational(
                                        &rt.simulation,
                                        fps_id,
                                        &rt.resources.rules,
                                    )
                                    .is_err()
                                })
                        },
                        |e| !e.fps_robot_operational(),
                    );
            let moving = can_drive && dir.length_squared() > 0.01 && !robot_blocked;
            let (vx, vz) = if moving && !chrono_jump {
                (dir.x * speed_scale, dir.z * speed_scale)
            } else {
                (0.0, 0.0)
            };
            // Display the actual hull as it steers toward W's aim heading.
            // Ballistic ships keep their independent facing.
            let (sim_body_yaw, sim_turret_yaw, sim_body_rot, sim_has_turret) = state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|rt| {
                    let frame = state.match_state.sim_runtime.frame()?;
                    let ent = frame.object(fps_id)?;
                    let raw = rt.simulation.interner().resolve(ent.type_ref());
                    let obj = rt.resources.rules.object(raw);
                    let rot = obj.map_or(0, |o| o.turret_rot);
                    let has_turret = ent.category() == EntityCategory::Unit
                        && obj.is_some_and(|o| o.has_turret);
                    let body = ent.body_facing_current(rt.simulation.session().binary_frame());
                    let yaw = if hull_drive {
                        let [x, z] = crate::sim::world::Simulation::fps_hull_axis(body);
                        z.atan2(x).rem_euclid(TAU)
                    } else { unit_facing_to_world_yaw(body) };
                    let tyaw = unit_facing_to_world_yaw(ent.pose.turret);
                    Some((yaw, tyaw, rot, has_turret))
                })
                .unwrap_or((aim_yaw_rad, aim_yaw_rad, 0, false));
            let target_body_yaw = if is_aircraft || chrono_jump {
                // Aircraft / chrono infantry have no independent hull turn.
                aim_yaw_rad
            } else {
                sim_body_yaw
            };
            let structure_powered = unit_category != EntityCategory::Structure
                || state
                    .match_state
                    .sim_runtime
                    .presentation()
                    .and_then(|rt| {
                        let ent = state.match_state.sim_runtime.frame()?.object(fps_id)?;
                        Some(rt.simulation.fps_structure_has_power(
                            ent.owner(),
                            ent.type_ref(),
                            ent.building_online(),
                            ent.emp_remaining(),
                            &rt.resources.rules,
                        ))
                    })
                    .unwrap_or(true);
            let target_aim_yaw = if unit_category == EntityCategory::Structure {
                if structure_powered {
                    aim_yaw_rad
                } else {
                    sim_turret_yaw
                }
            } else if sim_has_turret && !is_aircraft && !chrono_jump {
                // Track the sim's ROT-limited `barrel_facing` so the 3P turret
                // matches the 2D minimap sprite instead of spinning ahead or flipping.
                sim_turret_yaw
            } else {
                aim_yaw_rad
            };
            let cam = &mut state.match_state.input.camera_3d;
            cam.fps_was_moving_keys = moving && !chrono_jump;
            let turn_err = shortest_angle_diff(cam.fps_smooth_body_yaw, target_body_yaw);
            let aim_err = shortest_angle_diff(cam.fps_smooth_aim_yaw, target_aim_yaw);
            // The sim already turns the hull at `ROT` deg/15-fps tick, so track
            // that heading quickly (only smoothing inter-tick steps) rather than
            // integrating a second, slower turn on top of it.
            let body_rate = if is_aircraft {
                10.5
            } else {
                20.0 + sim_body_rot.max(0) as f32
            };
            let aim_rate = if sim_has_turret && !is_aircraft {
                20.0 + (sim_body_rot.max(0) as f32) * 2.0
            } else {
                22.0
            };
            cam.fps_smooth_body_yaw = if hull_drive {
                // The chassis already turns by a bounded amount per tick.
                // A second camera-dependent delay looks like lateral drift.
                target_body_yaw
            } else {
                lerp_angle_rad(cam.fps_smooth_body_yaw, target_body_yaw, (dt * body_rate).min(1.0))
            };
            cam.fps_smooth_aim_yaw =
                lerp_angle_rad(cam.fps_smooth_aim_yaw, target_aim_yaw, (dt * aim_rate).min(1.0));
            let target_bank = if is_aircraft {
                (turn_err * 0.35 + move_right * 0.20).clamp(-0.26, 0.26)
            } else {
                0.0
            };
            let target_pitch_lean = if is_aircraft {
                (-move_fwd * 0.14).clamp(-0.16, 0.14)
            } else {
                0.0
            };
            let bank_alpha = (dt * 8.0).min(1.0);
            cam.fps_smooth_turn_bank += (target_bank - cam.fps_smooth_turn_bank) * bank_alpha;
            cam.fps_smooth_pitch_lean +=
                (target_pitch_lean - cam.fps_smooth_pitch_lean) * bank_alpha;
            if moving
                || cam.fps_firing_held || cam.pending_trigger.is_some()
                || (now_secs - cam.fps_last_shot_secs) < 0.25
                || turn_err.abs() > 0.002
                || aim_err.abs() > 0.002
                || cam.fps_smooth_turn_bank.abs() > 0.002
                || cam.fps_smooth_pitch_lean.abs() > 0.002
                || cam.recoil.lift > 0.0 || ads_delta.abs() >= 0.002
            {
                state.platform.window.request_redraw();
            }
            if chrono_jump
                && moving
                && now_secs - state.match_state.input.camera_3d.fps_cleg_last_warp_secs
                    >= state.match_state.input.camera_3d.fps_cleg_cooldown_secs
            {
                let start_x = state.match_state.input.camera_3d.target_cell[0];
                let start_z = state.match_state.input.camera_3d.target_cell[1];
                let base_y = state.match_state.input.camera_3d.fps_base_world_y.unwrap_or(0.0);
                let step_dists = if sprint {
                    [5.5_f32, 4.0, 2.8, 1.5]
                } else {
                    [3.8_f32, 2.6, 1.6, 1.0]
                };
                let mut warped_dest = None;
                for dist in step_dists {
                    let tx = start_x + dir.x * dist;
                    let tz = start_z + dir.z * dist;
                    if state.match_state.session_mode().is_network() {
                        let input = FpsInput::Teleport { point: [tx, base_y, tz] };
                        if schedule_fps_input(state, fps_id, input).is_some() {
                            let cam = &mut state.match_state.input.camera_3d;
                            cam.fps_cleg_last_warp_secs = now_secs;
                            cam.fps_cleg_cooldown_secs =
                                crate::sim::world::fps_specials_b::fps_chrono_walk_cooldown_secs(dist);
                        }
                        break;
                    }
                    let res = state
                        .match_state
                        .sim_runtime
                        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
                        .map(|rt| {
                            rt.simulation.fps_chrono_teleport_to(
                                fps_id,
                                tx,
                                tz,
                                &rt.resources.rules,
                                &mut crate::sim::world::FrameEffects::default(),
                            )
                        });
                    if let Some(Ok(dest)) = res {
                        warped_dest = Some(dest);
                        break;
                    }
                }
                if let Some(dest) = warped_dest {
                    let dist_cells = ((dest[0] - start_x).powi(2)
                        + (dest[2] - start_z).powi(2))
                    .sqrt();
                    let cam = &mut state.match_state.input.camera_3d;
                    cam.fps_cleg_last_warp_secs = now_secs;
                    cam.fps_cleg_cooldown_secs =
                        crate::sim::world::fps_specials_b::fps_chrono_walk_cooldown_secs(
                            dist_cells,
                        );
                    cam.fps_pending_tracers.push((
                        Vec3::new(start_x, base_y + 0.48, start_z),
                        Vec3::from_array(dest),
                        [0.25, 0.92, 1.0],
                        true,
                    ));
                    sync_fps_camera_pose(state);
                }
            }

            // Continuous weapon fire & Magnetron (`TELE`) hold-to-levitate / release-to-drop beam.
            // Support units with no combat weapon never fire at all.
            let combat_capable = fps_unit_has_combat_capability(state, fps_id);
            let cam = &mut state.match_state.input.camera_3d;
            if cam.pending_trigger.is_some_and(|(id, born, yaw, pitch)| {
                id != fps_id || now_secs - born > 3.0 || !combat_capable
                    || shortest_angle_diff(yaw, cam.fps_yaw).abs() > 0.13
                    || (pitch - cam.fps_pitch).abs() > 0.13
            }) {
                cam.pending_trigger = None;
            }
            let tapped = cam.pending_trigger.is_some();
            let fire_held = combat_capable && (tapped || cam.fps_firing_held);
            // Heading intent precedes any Fire command, including a short tap.
            // Do not wait for the gun to be aligned before asking it to turn.
            let is_gattling = state
                .match_state
                .sim_runtime
                .presentation()
                .is_some_and(|rt| {
                    rt.resources
                        .rules
                        .object(&cam.fps_unit_type_upper)
                        .is_some_and(|o| o.is_gattling)
                });
            let free_launch = matches!(cam.fps_unit_type_upper.as_str(),
                "DRED" | "DREAD" | "VLAD" | "V3" | "BSUB" | "AEGIS" | "ZEP"
                | "CARRIER" | "CAOS" | "DISK")
                || cam.fps_garrison_host_id.is_some()
                || unit_category == EntityCategory::Structure
                || is_gattling;
            let turn_for_shot = fire_held && unit_category==EntityCategory::Unit
                && !sim_has_turret && !free_launch;
            sync_pilot_motion(state,Some((vx,vz,aim_facing)),turn_for_shot);
            let ctrl_held = state
                .match_state
                .input
                .keys_held
                .contains(&KeyCode::ControlLeft)
                || state
                    .match_state
                    .input
                    .keys_held
                    .contains(&KeyCode::ControlRight);
            sync_sim_fps_firing_held(state, fire_held);
            let network_fire = state.match_state.session_mode().is_network();
            let cam = &mut state.match_state.input.camera_3d;
            let turret_ready = !cam.fps_unit_type_upper.eq_ignore_ascii_case("FV")
                || state.match_state.sim_runtime.frame().and_then(|f| f.object(fps_id))
                    .is_some_and(|e| Some(e.current_turret_index()) == cam.muzzle_turret_index);
            let pulse = fire_held && cam.fps_unit_type_upper == "FV"
                && state.match_state.sim_runtime.frame().and_then(|f| f.pilot_input(fps_id))
                    .is_some_and(|p|p.pulse);
            let aligned = pulse || turret_ready && {
                // Deck launchers, dropped ordnance and area effects have no trainable barrel.
                free_launch || cam.rendered_heading.is_some_and(|(id,body,turret)| {
                    let (actual, drawn) = if sim_has_turret && !is_aircraft {
                        (sim_turret_yaw, turret)
                    } else {
                        (sim_body_yaw, body)
                    };
                    id == fps_id && shot_aligned(aim_yaw_rad,actual,drawn)
                })
            };
            // Both cameras must evaluate the same attack pose before taking its tip.
            cam.arm_fire_pose = aligned && fire_held
                && unit_category == EntityCategory::Infantry && cam.fps_garrison_host_id.is_none();
            let pose_ready = !cam.arm_fire_pose || cam.fire_pose_drawn;
            let is_magnetron = cam.fps_unit_type_upper == "TELE";
            if network_fire {
                // Renew held intent on the simulation clock. Stop the old ray
                // while turning; the next volley needs a confirmed heading.
                if fire_held && !aligned && !is_magnetron && !is_gattling {
                    sync_sim_fps_firing_held(state, false);
                }
                if fire_held && aligned && pose_ready
                    && let Some(frame) = state.match_state.sim_runtime.presentation()
                        .map(|rt| rt.simulation.session().binary_frame())
                    && state.match_state.input.camera_3d.network_fire_frame
                        .is_none_or(|last| last != frame && (tapped || frame.wrapping_sub(last) >= 2))
                    && fire_aligned_shot(state)
                {
                    state.match_state.input.camera_3d.pending_trigger = None;
                    state.match_state.input.camera_3d.network_fire_frame = Some(frame);
                }
            } else if is_magnetron {
                if fire_held && (aligned || cam.fps_magnet_active) {
                    if tapped {
                        state.match_state.input.camera_3d.pending_trigger = None;
                        fire_aligned_shot(state);
                    }
                    state.match_state.input.camera_3d.fps_magnet_active = true;
                    state.match_state.input.camera_3d.fps_last_shot_secs = now_secs;
                    if let Some((eye, vp_mat, vp)) = active_camera_state_and_vp(state) {
                        let (ax, ay) = fps_aim_screen_point(state);
                        if let Some((ray_orig, ray_dir)) = screen_ray_from_vp(eye, vp_mat, vp, ax, ay) {
                            let target_id = pick_entity_id_under_ray(state, ax, ay, Some(fps_id));
                            let aim_pt = if let Some(tid) = target_id
                                && let Some(ent) = state.match_state.sim_runtime.frame().and_then(|f| f.object(tid))
                            {
                                let (b, e) = entity_3d_bounds_for_pos(state, ent.category(), &ent.position, ent.type_ref());
                                Vec3::new(b.x, b.y + e.y * 0.55, b.z)
                            } else if let Some((_, _, _, hit_t)) = ray_intersect_terrain_forward(
                                state
                                    .match_state
                                    .sim_runtime
                                    .presentation()
                                    .and_then(|v| v.simulation.resolved_terrain()),
                                ray_orig,
                                ray_dir,
                            ) {
                                ray_orig + ray_dir * hit_t.clamp(2.5, 13.0)
                            } else {
                                ray_orig + ray_dir * 12.0
                            };
                            let beam_end = if let Some(rt) = state
                                .match_state
                                .sim_runtime
                                .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
                            {
                                // Ctrl must be latched before the sim step
                                // reads it for the allied-target guard.
                                rt.simulation.set_fps_force_fire_held(ctrl_held);
                                rt.simulation.set_fps_magnet_beam(Some((
                                    fps_id,
                                    target_id,
                                    aim_pt.to_array(),
                                )))
                            } else {
                                Some(aim_pt.to_array())
                            };
                            let cam = &mut state.match_state.input.camera_3d;
                            let end_v = beam_end.map_or(aim_pt, Vec3::from_array);
                            cam.fps_magnet_target_world = Some(end_v);
                            if now_secs >= cam.fps_magnet_next_emit_secs {
                                cam.fps_magnet_next_emit_secs = now_secs + 0.055;
                                if !cam.fps_third_person {
                                    let primary_rail = cam.fps_vm_muzzle_world.unwrap_or_else(|| {
                                        eye - cam.flat_right() * 0.22 + Vec3::Y * -0.10 + ray_dir * 0.95
                                    });
                                    cam.fps_pending_tracers.push((
                                        primary_rail,
                                        end_v,
                                        [0.78, 0.24, 1.0],
                                        true,
                                    ));
                                    if let Some(alt_rail) = cam.fps_vm_muzzle_alt_world {
                                        cam.fps_pending_tracers.push((
                                            alt_rail,
                                            end_v,
                                            [0.78, 0.24, 1.0],
                                            true,
                                        ));
                                    }
                                }
                                state.platform.window.request_redraw();
                            }
                        }
                    }
                } else if state.match_state.input.camera_3d.fps_magnet_active {
                    state.match_state.input.camera_3d.fps_magnet_active = false;
                    state.match_state.input.camera_3d.fps_magnet_target_world = None;
                    if let Some(rt) = state
                        .match_state
                        .sim_runtime
                        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
                    {
                        let _ = rt.simulation.set_fps_magnet_beam(None);
                    }
                }
            } else if fire_held && aligned && pose_ready
                && now_secs - state.match_state.input.camera_3d.fps_last_fire_secs >= 0.032
            {
                state.match_state.input.camera_3d.pending_trigger = None;
                state.match_state.input.camera_3d.fps_last_fire_secs = now_secs;
                fire_aligned_shot(state);
            }
            // Hold-F continuous ore harvesting for miners (`CMIN`/`HARV`/`SMIN`).
            if state.match_state.input.keys_held.contains(&KeyCode::KeyF)
                && now_secs - state.match_state.input.camera_3d.fps_last_harvest_secs >= 0.22
            {
                let is_harvester = state
                    .match_state
                    .sim_runtime
                    .presentation()
                    .and_then(|rt| {
                        let telem = state.match_state.sim_runtime.frame().map_or_else(
                            || rt.simulation.fps_hud_telemetry(fps_id, &rt.resources.rules),
                            |frame| frame.fps_hud_telemetry(fps_id, &rt.simulation, &rt.resources.rules),
                        );
                        telem.miner_cargo
                    })
                    .is_some_and(|(_, bales, max_bales)| bales < max_bales);
                if is_harvester {
                    state.match_state.input.camera_3d.fps_last_harvest_secs = now_secs;
                    handle_fps_interact(state);
                }
            }
        } else {
            // Ghost Free-Roam flying over the AI/RTS battle
            let sprint = held.contains(&KeyCode::ShiftLeft) || held.contains(&KeyCode::ShiftRight);
            let ascend = held.contains(&KeyCode::Space);
            let descend = held.contains(&KeyCode::KeyC);
            let speed = if sprint { 34.0_f32 } else { 15.0_f32 };
            let cam = &mut state.match_state.input.camera_3d;
            let dir = (cam.flat_forward() * move_fwd + cam.flat_right() * move_right)
                .normalize_or_zero();
            if dir.length_squared() > 0.01 {
                cam.target_cell[0] += dir.x * speed * dt;
                cam.target_cell[1] += dir.z * speed * dt;
                clamp_target_to_map(state);
                sync_2d_camera_to_target(state);
                state.platform.window.request_redraw();
            }
            if ascend || descend {
                let cam = &mut state.match_state.input.camera_3d;
                let dy = (if ascend { 1.0 } else { 0.0 }) - (if descend { 1.0 } else { 0.0 });
                cam.fps_ghost_y_offset = (cam.fps_ghost_y_offset + dy * 7.5 * dt).clamp(0.0, 26.0);
                state.platform.window.request_redraw();
            }
        }
        return;
    }

    if state.match_state.input.camera_3d.rts_view_locked {
        // Drive smooth 2D-style right-drag joystick panning when RMB drag is active
        let anchor_opt = {
            let cam = &state.match_state.input.camera_3d;
            if cam.pan_dragging {
                cam.right_press_anchor
            } else {
                None
            }
        };
        if let Some(anchor) = anchor_opt {
            let dx_px = state.match_state.input.cursor_x - anchor[0];
            let dy_px = state.match_state.input.cursor_y - anchor[1];
            let rate = state
                .match_state
                .match_presentation
                .in_game_options
                .scroll_rate
                .min(6) as f32;
            let divisor = rate + 1.0;
            let step_mult = (dt * 60.0).clamp(0.25, 3.0);
            let z = state.match_state.input.zoom_level.max(0.25);
            let sw = state.render_width() as f32;
            let sh = state.render_height() as f32;
            state.match_state.input.camera_x += (dx_px / divisor) * step_mult / z;
            state.match_state.input.camera_y += (dy_px / divisor) * step_mult / z;
            crate::app::input::camera::clamp_camera_to_playable_area(state, sw, sh);
            state.platform.window.request_redraw();
        }
        sync_locked_target_from_2d_camera(state);
        return;
    }
    let held = &state.match_state.input.keys_held;
    let mut move_fwd = 0.0_f32;
    let mut move_right = 0.0_f32;
    let mut turn_yaw = 0.0_f32;
    if held.contains(&KeyCode::KeyW) || held.contains(&KeyCode::ArrowUp) {
        move_fwd += 1.0;
    }
    if held.contains(&KeyCode::KeyS) || held.contains(&KeyCode::ArrowDown) {
        move_fwd -= 1.0;
    }
    if held.contains(&KeyCode::KeyD) || held.contains(&KeyCode::ArrowRight) {
        move_right += 1.0;
    }
    if held.contains(&KeyCode::KeyA) || held.contains(&KeyCode::ArrowLeft) {
        move_right -= 1.0;
    }
    if held.contains(&KeyCode::KeyQ) {
        turn_yaw -= 1.0;
    }
    if held.contains(&KeyCode::KeyE) {
        turn_yaw += 1.0;
    }
    if move_fwd == 0.0 && move_right == 0.0 && turn_yaw == 0.0 {
        return;
    }

    let cam = &mut state.match_state.input.camera_3d;
    cam.yaw = (cam.yaw + turn_yaw * YAW_KEY_SPEED_RAD_PER_SEC * dt).rem_euclid(TAU);
    let speed = PAN_SPEED_CELLS_PER_SEC * (cam.distance / DEFAULT_DISTANCE).clamp(0.45, 9.5);
    let dir = (cam.flat_forward() * move_fwd + cam.flat_right() * move_right).normalize_or_zero();
    cam.target_cell[0] += dir.x * speed * dt;
    cam.target_cell[1] += dir.z * speed * dt;
    clamp_target_to_map(state);
    sync_2d_camera_to_target(state);
    state.platform.window.request_redraw();
}

pub(crate) fn adjust_fps_pip_zoom(state: &mut AppState, delta: f32) {
    let cam = &mut state.match_state.input.camera_3d;
    let next = (cam.fps_pip_zoom + delta).clamp(0.45, 2.5);
    cam.fps_pip_zoom = (next * 20.0).round() / 20.0;
    state.platform.window.request_redraw();
}

pub(crate) fn toggle_fps_third_person(state: &mut AppState) {
    let cam = &mut state.match_state.input.camera_3d;
    if !cam.fps_active {
        return;
    }
    if cam.fps_unit_is_structure {
        cam.fps_third_person = true;
        crate::app::input::messages::post_selection_navigation_text(
            state,
            "防御建筑仅支持第三人称",
        );
        state.platform.window.request_redraw();
        return;
    }
    cam.fps_third_person = !cam.fps_third_person;
    cam.fps_local_ports = None;
    cam.fps_vm_muzzle_world = None;
    cam.fps_vm_muzzle_alt_world = None;
    cam.fps_vm_muzzle_third_world = None;
    cam.muzzle_turret_index = None;
    cam.pending_trigger = None;
    cam.rendered_heading = None;
    cam.arm_fire_pose = false;
    cam.fire_pose_drawn = false;
    let msg = if cam.fps_third_person {
        "第三人称"
    } else {
        "第一人称"
    };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    state.platform.window.request_redraw();
}

/// Toggle vertical takeoff / landing state (`F` key) for airborne-capable FPS units.
pub(crate) fn toggle_fps_air_takeoff_land(state: &mut AppState) {
    let cam = &state.match_state.input.camera_3d;
    if !cam.fps_active || !controls_attached_unit(state) {
        return;
    }
    if !cam.fps_unit_air_capable {
        crate::app::input::messages::post_selection_navigation_text(
            state,
            "不可起降",
        );
        return;
    }
    if !cam.fps_unit_manual_vtol_capable {
        crate::app::input::messages::post_selection_navigation_text(
            state,
            "不可手动起降",
        );
        return;
    }
    if state.match_state.session_mode().is_network() {
        if let Some(actor) = cam.fps_unit_id {
            let _ = schedule_fps_input(state, actor, FpsInput::Interact {
                target: None, cell: None, force: false,
            });
        }
        return;
    }
    let next_landed = !cam.fps_unit_air_landed;
    if let Some(rt) = state
        .match_state
        .sim_runtime
        .write_sim(crate::app::match_runtime::sim_host::SimWrite::Command)
    {
        rt.simulation.set_fps_air_landed(next_landed);
    }
    state.match_state.input.camera_3d.fps_unit_air_landed = next_landed;
    let msg = if next_landed { "降落" } else { "起飞" };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    state.platform.window.request_redraw();
}

fn clamp_target_to_map(state: &mut AppState) {
    let clamped = if let Some(pres) = state.match_state.sim_runtime.presentation()
        && let Some(terrain) = pres.simulation.resolved_terrain()
    {
        let w = f32::from(terrain.width()).max(1.0);
        let h = f32::from(terrain.height()).max(1.0);
        let target = state.match_state.input.camera_3d.target_cell;
        let mut point = [
            target[0].clamp(0.0, (w - 0.01).max(0.0)),
            target[1].clamp(0.0, (h - 0.01).max(0.0)),
        ];
        // Clamp free-camera focus in rotated LocalSize space. Projecting
        // onto an edge lets a diagonal drag slide along it. A cell centre
        // adds one to x+z. Re-sample after crossing a height discontinuity.
        if let Some(b) = pres.simulation.playfield_bounds()
            && b.off_104 > 0 && b.off_108 > 0
        {
            let low = b.base as f32 + 2.0 * b.off_100 as f32;
            let high = low + 2.0 * (b.off_108 as f32 + 1.0);
            let left = 2.0 * b.off_fc as f32 - b.base as f32;
            let right = left + 2.0 * b.off_104 as f32;
            let side = (point[0] - point[1]).clamp(left + 1.0, right - 1.0);
            for _ in 0..3 {
                let level = terrain.cell(point[0] as u16, point[1] as u16)
                    .map_or(0.0, |c| f32::from(c.level as i8));
                let sum = (point[0] + point[1]).clamp(low + level + 2.0, high + level + 0.5);
                let next = [(sum + side) * 0.5, (sum - side) * 0.5];
                if next == point { break; }
                point = next;
            }
            point[0] = point[0].clamp(0.0, w - 0.01);
            point[1] = point[1].clamp(0.0, h - 0.01);
        }
        Some(point)
    } else {
        None
    };
    if let Some(pos) = clamped {
        state.match_state.input.camera_3d.target_cell = pos;
    }
}

/// Keep the 2D minimap viewport indicator synced with the 3D camera target cell.
pub(crate) fn sync_2d_camera_to_target(state: &mut AppState) {
    let cam = &state.match_state.input.camera_3d;
    if !cam.enabled || (!cam.fps_active && cam.rts_view_locked) {
        return;
    }
    let target = cam.target_cell;
    let target_world_y = sample_terrain_world_y(
        state
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|v| v.simulation.resolved_terrain()),
        target[0],
        target[1],
    );
    let lx = (target[0] * 256.0).round() as i32;
    let ly = (target[1] * 256.0).round() as i32;
    let lz = ((target_world_y / ELEVATION_TO_WORLD)
        * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
        .round() as i32;
    crate::app::input::camera::center_camera_on_lepton_point(state, lx, ly, lz);
    state.match_state.input.camera_3d.target_cell = target;
}

/// Compute active `(eye, view_proj, [vx, vy, vw, vh])` matching `render_3d_tactical_pass`.
pub(crate) fn active_camera_state_and_vp(state: &AppState) -> Option<(Vec3, Mat4, [f32; 4])> {
    let cam_state = &state.match_state.input.camera_3d;
    if !cam_state.enabled {
        return None;
    }
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    let target_level = if !cam_state.fps_active && cam_state.rts_view_locked {
        cam_state.rts_locked_level
    } else {
        let terrain = state
            .match_state
            .sim_runtime
            .presentation()
            .and_then(|v| v.simulation.resolved_terrain());
        let target_world_y =
            sample_terrain_world_y(terrain, cam_state.target_cell[0], cam_state.target_cell[1]);
        target_world_y / ELEVATION_TO_WORLD
    };
    let aspect = (vw as f32) / (vh.max(1) as f32);
    let (eye, _right, _up, view_proj) = cam_state.matrices(aspect, target_level);
    Some((
        eye,
        view_proj,
        [vx as f32, vy as f32, vw.max(1) as f32, vh.max(1) as f32],
    ))
}

fn screen_ray_from_vp(
    eye: Vec3,
    view_proj: Mat4,
    vp: [f32; 4],
    screen_x: f32,
    screen_y: f32,
) -> Option<(Vec3, Vec3)> {
    let ndc_x = ((screen_x - vp[0]) / vp[2]) * 2.0 - 1.0;
    let ndc_y = 1.0 - ((screen_y - vp[1]) / vp[3]) * 2.0;
    let is_ortho = view_proj.row(3).truncate().length_squared() < 1e-6;
    if is_ortho {
        let inv = view_proj.inverse();
        let near_pt = inv.project_point3(Vec3::new(ndc_x, ndc_y, 0.0));
        let far_pt = inv.project_point3(Vec3::new(ndc_x, ndc_y, 1.0));
        let dir = (far_pt - near_pt).normalize_or_zero();
        return if dir.length_squared() < 1e-6 {
            None
        } else {
            Some((near_pt, dir))
        };
    }
    // The center ray is the exact camera forward axis. Avoid subtracting
    // large world coordinates at high zoom near the far corner of a map.
    let dir = if ndc_x == 0.0 && ndc_y == 0.0 && view_proj.row(3).w.is_finite()
        && view_proj.row(3).truncate().length_squared() > 0.99
    {
        view_proj.row(3).truncate().normalize()
    } else {
        let far_pt = view_proj.inverse().project_point3(Vec3::new(ndc_x, ndc_y, 0.95));
        (far_pt - eye).normalize_or_zero()
    };
    if dir.length_squared() < 1e-6 {
        None
    } else {
        Some((eye, dir))
    }
}

fn bisect_terrain_hit(
    terrain: Option<&crate::map::resolved_terrain::ResolvedTerrainGrid>,
    ray_orig: Vec3,
    ray_dir: Vec3,
    mut lo: f32,
    mut hi: f32,
) -> (f32, f32, f32, f32) {
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        let mp = ray_orig + ray_dir * mid;
        let mgy = sample_terrain_world_y(terrain, mp.x, mp.z);
        if mp.y <= mgy {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let hit = ray_orig + ray_dir * hi;
    let gy_final = sample_terrain_world_y(terrain, hit.x, hit.z);
    (hit.x, hit.z, gy_final, hi)
}

fn ray_intersect_terrain_forward(
    terrain: Option<&crate::map::resolved_terrain::ResolvedTerrainGrid>,
    ray_orig: Vec3,
    ray_dir: Vec3,
) -> Option<(f32, f32, f32, f32)> {
    let mut prev_t = 0.1_f32;
    let mut t = 0.1_f32;
    let step = 0.20_f32;
    while t <= 260.0 {
        let p = ray_orig + ray_dir * t;
        let gy = sample_terrain_world_y(terrain, p.x, p.z);
        if p.y <= gy {
            return Some(bisect_terrain_hit(terrain, ray_orig, ray_dir, prev_t, t));
        }
        prev_t = t;
        t += step;
    }
    None
}

/// Intersect `ray_dir` from `ray_orig` with terrain, continuing smoothly onto a
/// near plateau behind a raised cliff rim when aiming slightly above the cliff
/// horizon so low-to-high aiming glides across the plateau instead of jumping.
pub(crate) fn ray_intersect_terrain_or_cliff_plateau(
    terrain: Option<&crate::map::resolved_terrain::ResolvedTerrainGrid>,
    ray_orig: Vec3,
    ray_dir: Vec3,
) -> Option<(f32, f32, f32, f32)> {
    let geom_hit = ray_intersect_terrain_forward(terrain, ray_orig, ray_dir);
    let dir_xz_len = ray_dir.x.hypot(ray_dir.z);
    if dir_xz_len < 1e-4 {
        return geom_hit;
    }
    let ray_pitch = ray_dir.y.atan2(dir_xz_len);
    if ray_pitch <= 0.0 {
        return geom_hit;
    }
    let dir_xz = Vec3::new(ray_dir.x / dir_xz_len, 0.0, ray_dir.z / dir_xz_len);
    let geom_d = geom_hit.map(|(gx, gz, _, _)| (gx - ray_orig.x).hypot(gz - ray_orig.z));
    let max_scan = geom_d.map_or(52.0, |d| d.min(52.0));
    let mut best: Option<(f32, f32, f32)> = None;
    let mut d = 0.5_f32;
    while d <= max_scan {
        let px = ray_orig.x + dir_xz.x * d;
        let pz = ray_orig.z + dir_xz.z * d;
        let gy = sample_terrain_world_y(terrain, px, pz);
        if gy > ray_orig.y + 0.12 {
            let pitch = (gy - ray_orig.y).atan2(d);
            if pitch <= ray_pitch && best.is_none_or(|(_, _, bp)| pitch > bp) {
                best = Some((d, gy, pitch));
            }
        }
        d += 0.25;
    }
    if let Some((rim_d, rim_y, rim_pitch)) = best {
        let over = ray_pitch - rim_pitch;
        if over > 0.0 && over <= 0.26 {
            let extra_d = (over / 0.24).clamp(0.0, 1.35).powf(1.25) * 28.0;
            let target_d = rim_d + extra_d;
            if geom_d.is_none_or(|gd| target_d < gd) {
                let rx = ray_orig.x + dir_xz.x * target_d;
                let rz = ray_orig.z + dir_xz.z * target_d;
                let in_bounds = rx >= 0.0
                    && rz >= 0.0
                    && terrain.is_none_or(|t| t.cell(rx.floor() as u16, rz.floor() as u16).is_some());
                if in_bounds {
                    let gy = sample_terrain_world_y(terrain, rx, rz);
                    if gy >= rim_y - 0.35 {
                        let t_out = (Vec3::new(rx, gy, rz) - ray_orig).length();
                        return Some((rx, rz, gy, t_out));
                    }
                }
            }
        }
    }
    geom_hit
}

pub(super) fn pick_ground_cell(state: &AppState, x: f32, y: f32) -> Option<(u16, u16)> {
    let (eye, view_proj, viewport) = active_camera_state_and_vp(state)?;
    let (origin, direction) = screen_ray_from_vp(eye, view_proj, viewport, x, y)?;
    let runtime = state.match_state.sim_runtime.presentation()?;
    let terrain = runtime.simulation.resolved_terrain()?;
    let (rx, ry, _, _) = ray_intersect_terrain_forward(Some(terrain), origin, direction)?;
    if rx < 0.0 || ry < 0.0 {
        return None;
    }
    let cell = (rx.floor() as u16, ry.floor() as u16);
    terrain.cell(cell.0, cell.1).map(|_| cell)
}

fn fps_forward_clearance_t(cam: &Camera3DState, origin: Vec3, direction: Vec3) -> f32 {
    if cam.fps_active && cam.fps_third_person {
        let base_y = cam.fps_base_world_y.unwrap_or(0.0);
        let h_off = if cam.fps_unit_is_structure {
            cam.fps_eye_offset_y
        } else {
            0.55
        };
        let unit_p = Vec3::new(cam.target_cell[0], base_y + h_off, cam.target_cell[1]);
        (unit_p - origin).dot(direction).max(0.0) + 0.85
    } else {
        0.0
    }
}

fn shot_clearance(cam: &Camera3DState, origin: Vec3, dir: Vec3, lock: bool) -> f32 {
    if lock || !cam.fps_active || !cam.fps_third_person {
        return fps_forward_clearance_t(cam, origin, dir);
    }
    let h_off = if cam.fps_unit_is_structure {
        cam.fps_eye_offset_y
    } else {
        0.55
    };
    // Exclude the chase camera's rear space without skipping close targets.
    let base = Vec3::new(cam.target_cell[0], cam.fps_base_world_y.unwrap_or(0.0) + h_off, cam.target_cell[1]);
    (base - origin).dot(dir).max(0.0)
}

/// Raycasts from the FPS crosshair center (screen viewport center), advancing
/// past the player's own unit in third-person so foreground/rear geometry
/// never steals an Attack or Rally aim.
pub(super) fn pick_fps_crosshair_target(state: &AppState) -> (Option<u64>, Option<(u16, u16)>) {
    let Some((eye, view_proj, viewport)) = active_camera_state_and_vp(state) else {
        return (None, None);
    };
    let (cx, cy) = fps_aim_screen_point(state);
    let cam = &state.match_state.input.camera_3d;
    let entity = pick_entity_id_under_ray(state, cx, cy, cam.fps_unit_id);
    let cell = (|| {
        let (origin, direction) = screen_ray_from_vp(eye, view_proj, viewport, cx, cy)?;
        let runtime = state.match_state.sim_runtime.presentation()?;
        let terrain = runtime.simulation.resolved_terrain()?;
        let forward_clearance_t = fps_forward_clearance_t(cam, origin, direction);
        let fwd_orig = origin + direction * forward_clearance_t;
        let (rx, ry) = if let Some((rx, ry, _, _)) =
            ray_intersect_terrain_or_cliff_plateau(Some(terrain), fwd_orig, direction)
        {
            (rx, ry)
        } else if direction.y <= 0.04 {
            let ahead = fwd_orig + direction * 24.0;
            (ahead.x, ahead.z)
        } else {
            return None;
        };
        if rx < 0.0 || ry < 0.0 {
            return None;
        }
        let cell = (rx.floor() as u16, ry.floor() as u16);
        terrain.cell(cell.0, cell.1).map(|_| cell)
    })();
    (entity, cell)
}

fn ray_intersect_terrain(
    terrain: Option<&crate::map::resolved_terrain::ResolvedTerrainGrid>,
    ray_orig: Vec3,
    ray_dir: Vec3,
    fallback_y: f32,
) -> (f32, f32, f32, f32) {
    let mut prev_t = 0.1_f32;
    let mut t = 0.1_f32;
    let step = 0.20_f32;
    while t <= 260.0 {
        let p = ray_orig + ray_dir * t;
        let gy = sample_terrain_world_y(terrain, p.x, p.z);
        if p.y <= gy {
            return bisect_terrain_hit(terrain, ray_orig, ray_dir, prev_t, t);
        }
        prev_t = t;
        t += step;
    }
    let denom = if ray_dir.y.abs() > 1e-4 {
        ray_dir.y
    } else {
        -1.0
    };
    let raw_t = (fallback_y - ray_orig.y) / denom;
    let plane_t = if raw_t <= 0.0 {
        220.0
    } else {
        raw_t.clamp(1.0, 220.0)
    };
    let hit = ray_orig + ray_dir * plane_t;
    let gy_final = sample_terrain_world_y(terrain, hit.x, hit.z);
    (hit.x, hit.z, gy_final, plane_t)
}

/// Cast a ray from `(screen_x, screen_y)` onto the 3D terrain heightfield, returning `(rx, ry, ground_level)`.
pub(crate) fn screen_to_ray_world_cell(
    state: &AppState,
    screen_x: f32,
    screen_y: f32,
) -> Option<(f32, f32, f32)> {
    let (eye, vp_mat, vp) = active_camera_state_and_vp(state)?;
    let (orig, dir) = screen_ray_from_vp(eye, vp_mat, vp, screen_x, screen_y)?;
    let terrain = state
        .match_state
        .sim_runtime
        .presentation()
        .and_then(|v| v.simulation.resolved_terrain());
    let cam = &state.match_state.input.camera_3d;
    if cam.fps_active {
        let lock = fps_uses_target_lock(state) || cam.fps_unit_id.is_none();
        let fwd_orig = orig + dir * shot_clearance(cam, orig, dir, lock);
        let (rx, ry, gy, _) = if lock {
            ray_intersect_terrain_or_cliff_plateau(terrain, fwd_orig, dir)
        } else {
            ray_intersect_terrain_forward(terrain, fwd_orig, dir)
        }?;
        return Some((rx, ry, gy / ELEVATION_TO_WORLD));
    }
    let fallback_y = sample_terrain_world_y(terrain, cam.target_cell[0], cam.target_cell[1]);
    let (rx, ry, gy, _t) = ray_intersect_terrain(terrain, orig, dir, fallback_y);
    Some((rx, ry, gy / ELEVATION_TO_WORLD))
}

fn ray_aabb_t(orig: Vec3, dir: Vec3, bmin: Vec3, bmax: Vec3) -> Option<f32> {
    let inv = Vec3::new(
        if dir.x.abs() > 1e-6 { 1.0 / dir.x } else { 1e9 },
        if dir.y.abs() > 1e-6 { 1.0 / dir.y } else { 1e9 },
        if dir.z.abs() > 1e-6 { 1.0 / dir.z } else { 1e9 },
    );
    let t1 = (bmin - orig) * inv;
    let t2 = (bmax - orig) * inv;
    let tmin = t1.min(t2).max_element();
    let tmax = t1.max(t2).min_element();
    if tmax >= tmin.max(0.0) {
        Some(tmin.max(0.0))
    } else {
        None
    }
}

fn entity_3d_bounds_for_pos(
    state: &AppState,
    cat: EntityCategory,
    pos: &crate::sim::components::Position,
    type_ref: crate::sim::intern::InternedId,
) -> (Vec3, Vec3) {
    let terrain = state
        .match_state
        .sim_runtime
        .presentation()
        .and_then(|v| v.simulation.resolved_terrain());
    let rules = state.rules();
    let obj_type = state
        .match_state
        .sim_runtime
        .presentation()
        .and_then(|v| {
            let name = v.simulation.interner().resolve(type_ref);
            rules.and_then(|r| r.object(name))
        });
    let (fw, fh) = if cat == EntityCategory::Structure {
        obj_type.map_or((1, 1), |o| o.foundation.dimensions())
    } else {
        (0, 0)
    };
    let cx = if fw > 0 {
        pos.rx() as f32 + fw as f32 * 0.5
    } else {
        pos.rx() as f32 + pos.sub_x().to_num::<f32>() / 256.0
    };
    let cz = if fh > 0 {
        pos.ry() as f32 + fh as f32 * 0.5
    } else {
        pos.ry() as f32 + pos.sub_y().to_num::<f32>() / 256.0
    };
    let ground_y = sample_terrain_world_y(terrain, cx, cz);
    let z_lep = pos.exact_z_leptons().unwrap_or_else(|| {
        i32::from(pos.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
    });
    let world_y = ((z_lep as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
        * ELEVATION_TO_WORLD)
        .max(ground_y);
    let (hx, h, hz) = match cat {
        EntityCategory::Structure => {
            let name = state.match_state.sim_runtime.presentation()
                .map_or("", |v| v.simulation.interner().resolve(type_ref));
            let art_h = rules.and_then(|r| r.art().get(name)).map_or(0.0, |a| a.height as f32 * 0.42);
            crate::sim::world::fps_structure_extents(name, fw, fh, art_h).into()
        }
        EntityCategory::Infantry => (0.34, 0.92, 0.34),
        EntityCategory::Aircraft => (0.72, 0.78, 0.72),
        EntityCategory::Unit => (0.64, 0.95, 0.64),
    };
    (Vec3::new(cx, world_y, cz), Vec3::new(hx, h, hz))
}

/// Airborne Jumpjet infantry (`ROCK`/`JJET`/`JUMPJET`) hover at `base.y`;
/// their fallback AABB must centre on that body height, not the ground below.
fn is_airborne_jumpjet_infantry(
    state: &AppState,
    cat: EntityCategory,
    type_ref: crate::sim::intern::InternedId,
    base: Vec3,
) -> bool {
    if cat != EntityCategory::Infantry {
        return false;
    }
    let Some(rt) = state.match_state.sim_runtime.presentation() else {
        return false;
    };
    let raw = rt.simulation.interner().resolve(type_ref);
    let upper = raw.to_ascii_uppercase();
    let jumpjet = matches!(upper.as_str(), "ROCK" | "JJET" | "JUMPJET")
        || rt.resources.rules.object(raw).is_some_and(|object| {
            object.jumpjet
                || object.locomotor == crate::rules::locomotor_type::LocomotorKind::Jumpjet
        });
    if !jumpjet {
        return false;
    }
    let ground_y = sample_terrain_world_y(rt.simulation.resolved_terrain(), base.x, base.z);
    base.y > ground_y + 0.08
}

/// Tight world-space AABB `(bmin, bmax)` bound directly to the entity's actual rendered 3D model
/// geometry when cached by `view_3d.rs`, falling back to `entity_3d_bounds_for_pos`.
pub(crate) fn entity_world_aabb_for_id(
    state: &AppState,
    entity_id: u64,
    cat: EntityCategory,
    pos: &crate::sim::components::Position,
    type_ref: crate::sim::intern::InternedId,
) -> (Vec3, Vec3) {
    if let Some(&(mn, mx)) = state.match_state.input.camera_3d.entity_world_bounds.get(&entity_id) {
        return (Vec3::from_array(mn), Vec3::from_array(mx));
    }
    let (base, ext) = entity_3d_bounds_for_pos(state, cat, pos, type_ref);
    // A flying trooper's body sits at `base.y`; a ground-centred box would make
    // the reticle pick and shots land on empty air above their head.
    let (lo_y, hi_y) = if is_airborne_jumpjet_infantry(state, cat, type_ref, base) {
        (base.y - 0.42, base.y + 0.46)
    } else if cat == EntityCategory::Aircraft {
        (base.y - 0.34, base.y + 0.56)
    } else {
        (base.y - 0.05, base.y + ext.y)
    };
    (
        Vec3::new(base.x - ext.x, lo_y, base.z - ext.z),
        Vec3::new(base.x + ext.x, hi_y, base.z + ext.z),
    )
}

fn entity_3d_center_and_bounds(state: &AppState, entity: &GameEntity) -> (Vec3, Vec3) {
    entity_3d_bounds_for_pos(state, entity.category(), &entity.position, entity.type_ref())
}

/// Ray-pick the closest visible entity in 3D view and return its 2D tactical world coordinate.
pub(crate) fn pick_entity_under_ray(
    state: &AppState,
    screen_x: f32,
    screen_y: f32,
) -> Option<(f32, f32)> {
    let exclude_id = state.match_state.input.camera_3d.fps_unit_id;
    pick_entity_ray_hit(state, screen_x, screen_y, exclude_id).map(|(_, wx, wy)| (wx, wy))
}

/// Ray-pick an entity under `(screen_x, screen_y)` returning its `stable_id`.
pub(crate) fn pick_entity_id_under_ray(
    state: &AppState,
    screen_x: f32,
    screen_y: f32,
    exclude_id: Option<u64>,
) -> Option<u64> {
    pick_entity_ray_hit(state, screen_x, screen_y, exclude_id).map(|(id, _, _)| id)
}

fn pick_entity_ray_hit(
    state: &AppState,
    screen_x: f32,
    screen_y: f32,
    exclude_id: Option<u64>,
) -> Option<(u64, f32, f32)> {
    let (eye, vp_mat, vp) = active_camera_state_and_vp(state)?;
    let (orig, dir) = screen_ray_from_vp(eye, vp_mat, vp, screen_x, screen_y)?;
    let cam = &state.match_state.input.camera_3d;
    let lock = cam.fps_unit_id.is_none() || fps_uses_target_lock(state);
    let limit = shot_obstruction(state, orig, dir, lock);
    pick_entity_along_ray(state, orig, dir, exclude_id, lock, limit, false).map(|(id, x, y, _)| (id, x, y))
}

fn pick_entity_along_ray(
    state: &AppState, orig: Vec3, dir: Vec3, exclude_id: Option<u64>, lock: bool, terrain_t: f32,
    weapon_ray: bool,
) -> Option<(u64, f32, f32, f32)> {
    let rt = state.match_state.sim_runtime.presentation()?;
    let frame = state.match_state.sim_runtime.frame()?;
    let sim = &rt.simulation;
    let cam = &state.match_state.input.camera_3d;
    let fwd_clearance = shot_clearance(cam, orig, dir, lock);
    let min_pick_t = if lock { fwd_clearance * 0.85 } else { fwd_clearance };

    let viewer = crate::app::input::commands::preferred_local_owner_name(state)
        .and_then(|name| sim.interner().get(&name))
        .filter(|&v| !sim.session().watcher_observes() && !sim.session().is_observer_house(v));
    let fog_on = sim.session().game_options().fog_of_war;
    let sandbox = state.match_state.sandbox_full_visibility
        || !state.match_state.input.camera_3d.fog_enabled
        || viewer.is_none();

    let mut best_t = f32::INFINITY;
    let mut best_hit: Option<(u64, f32, f32)> = None;
    let mut best_soft: Option<(bool, f32, f32, u64, f32, f32)> = None;
    // Keep interaction, boarding and possession picks independent of damage.
    let side_filter = if weapon_ray && !lock {
        let held = &state.match_state.input.keys_held;
        let force = held.contains(&KeyCode::ControlLeft) || held.contains(&KeyCode::ControlRight);
        cam.fps_unit_id.and_then(|id| frame.pilot_input(id)?.filter.filter(|&(_,repair)|repair || !force))
    } else {
        None
    };
    let shooter_owner = cam
        .fps_unit_id
        .and_then(|uid| frame.object(uid).map(|e| e.owner()));
    for entity in frame.objects() {
        if !entity.is_object_alive() || entity.in_limbo() {
            continue;
        }
        if Some(entity.stable_id()) == exclude_id
            || entity.place.structure.is_some_and(|art| art.invisible_in_game)
        {
            continue;
        }
        let fog_ok = sandbox
            || viewer.is_none_or(|v| {
                crate::app::presentation::instances::cell_shows_objects(
                    v,
                    sim.fog(),
                    entity.position.rx(),
                    entity.position.ry(),
                    fog_on,
                )
            });
        if !fog_ok {
            continue;
        }
        let (bmin, bmax) = entity_world_aabb_for_id(
            state,
            entity.stable_id(),
            entity.category(),
            &entity.position,
            entity.type_ref(),
        );
        let terrain_margin = if !lock {
            0.0
        } else if entity.category() == EntityCategory::Structure {
            1.35
        } else {
            0.65
        };
        let max_t = best_t.min(terrain_t + terrain_margin);
        if let Some(box_t) = ray_aabb_t(orig, dir, bmin, bmax)
            && box_t <= max_t
        {
            let t = if lock {
                box_t
            } else {
                let Some(hit) = cam.fps_cover.refine(entity.stable_id(), orig, dir, max_t, box_t, None)
                    else { continue };
                hit
            };
            if t < min_pick_t { continue; }
            if side_filter.is_some_and(|(owner, repair)| {
                let allied = crate::sim::combat::combat_weapon::is_ally_by_object(
                    Some(sim.house_alliances()), sim.interner(), owner, entity.owner(),
                );
                allied != repair
            }) || rt.resources.rules.object(sim.interner().resolve(entity.type_ref()))
                .is_some_and(|kind| crate::sim::world::fps_hidden_object(kind, entity.category()))
            {
                continue;
            }
            best_t = t;
            let [cx, cy] = entity.place.center_xy;
            let (wx, wy) =
                crate::util::lepton::absolute_leptons_to_screen(cx, cy, entity.place.world_z_leptons);
            best_hit = Some((entity.stable_id(), wx, wy));
        } else if lock && best_hit.is_none() && cam.fps_active {
            // Soft-lock fallback for elevated cliff / ridge targets: if the
            // center ray skims just over a cliff rim or grazes slightly above
            // a partially occluded unit/building, lock onto the nearest target
            // within a narrow crosshair cone.
            let center = (bmin + bmax) * 0.5;
            let proj = (center - orig).dot(dir);
            let soft_terrain_margin = if center.y > orig.y + 0.18 {
                3.0
            } else {
                1.35
            };
            if proj >= min_pick_t.max(1.2) && proj <= terrain_t + soft_terrain_margin {
                let ray_pt = orig + dir * proj;
                let closest = ray_pt.clamp(bmin, bmax);
                let miss = (closest - ray_pt).length();
                let max_pad = (0.38 + 0.018 * proj).clamp(0.38, 1.20);
                let ang_miss = miss / proj.max(1.0);
                if miss <= max_pad && ang_miss <= 0.045
                    && !rt.resources.rules.object(sim.interner().resolve(entity.type_ref()))
                        .is_some_and(|kind| crate::sim::world::fps_hidden_object(kind, entity.category()))
                {
                    let is_enemy = shooter_owner.is_some_and(|so| {
                        !crate::sim::combat::combat_weapon::is_ally_by_object(
                            Some(sim.house_alliances()),
                            sim.interner(),
                            so,
                            entity.owner(),
                        )
                    });
                    let better = match best_soft {
                        None => true,
                        Some((prev_enemy, prev_ang, prev_proj, _, _, _)) => {
                            (is_enemy && !prev_enemy)
                                || (is_enemy == prev_enemy
                                    && (ang_miss < prev_ang - 0.004
                                        || ((ang_miss - prev_ang).abs() <= 0.004
                                            && proj < prev_proj)))
                        }
                    };
                    if better {
                        let [cx, cy] = entity.place.center_xy;
                        let (wx, wy) = crate::util::lepton::absolute_leptons_to_screen(
                            cx,
                            cy,
                            entity.place.world_z_leptons,
                        );
                        best_soft = Some((is_enemy, ang_miss, proj, entity.stable_id(), wx, wy));
                    }
                }
            }
        }
    }
    best_hit.map(|(id, x, y)| (id, x, y, best_t))
        .or_else(|| best_soft.map(|(_, _, depth, id, x, y)| (id, x, y, depth)))
}

/// The firing reticle must not turn red/yellow for an object its shot skips.
pub(crate) fn fps_weapon_pick(state: &AppState) -> Option<u64> {
    let (eye, matrix, vp) = active_camera_state_and_vp(state)?;
    let (x, y) = fps_aim_screen_point(state);
    let (origin, direction) = screen_ray_from_vp(eye, matrix, vp, x, y)?;
    crosshair_point(state, origin, direction).0
}

/// Returns `(target_world_xyz, locked_on_entity, within_weapon_range)` for the
/// bottom-left 2D PiP minimap aim/lock indicator in FPS mode.
pub(crate) fn fps_pip_aim_target(state: &AppState) -> Option<([f32; 3], bool, bool)> {
    let cam = &state.match_state.input.camera_3d;
    if !cam.enabled || !cam.fps_active {
        return None;
    }
    let unit_id = cam.fps_unit_id?;
    let (eye, vp_mat, vp) = active_camera_state_and_vp(state)?;
    let (ax, ay) = fps_aim_screen_point(state);
    let (ray_orig, ray_dir) = screen_ray_from_vp(eye, vp_mat, vp, ax, ay)?;
    let rt = state.match_state.sim_runtime.presentation()?;
    let frame = state.match_state.sim_runtime.frame()?;
    let unit_ent = frame.object(unit_id)?;
    let sim = &rt.simulation;
    let (hit, point) = crosshair_point(state, ray_orig, ray_dir);
    let target_pt = point.to_array();
    let is_locked = hit.is_some() && fps_uses_target_lock(state);
    let raw_type = sim.interner().resolve(unit_ent.type_ref());
    let upper = raw_type.to_ascii_uppercase();
    let max_range = rt
        .resources
        .rules
        .object(raw_type)
        .and_then(|obj| {
            let tier = unit_ent.veterancy.rank();
            let secondary = (upper == "BORIS" && sim.fps_boris_is_airstrike_mode(unit_id))
                || (upper == "BSUB" && if state.match_state.sim_runtime.is_lent() {
                    // While the authoritative world is on its worker, read the
                    // target's current displayed cell instead of its empty store.
                    let seen = hit.and_then(|id| frame.object(id));
                    let (x, y) = seen.map_or((target_pt[0] as u16, target_pt[2] as u16),
                        |obj| (obj.position.rx(), obj.position.ry()));
                    seen.is_some_and(|o| o.on_bridge())
                        || sim.fps_boomer_land_cell(x, y)
                } else {
                    sim.fps_boomer_uses_cruise(unit_id, hit, target_pt, &rt.resources.rules)
                });
            let wname = if secondary {
                crate::sim::combat::combat_weapon::secondary_for_tier(obj, tier)
                    .or_else(|| obj.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
                    .or_else(|| crate::sim::combat::combat_weapon::primary_for_tier(obj, tier))
            } else {
                crate::sim::combat::combat_weapon::primary_for_tier(obj, tier)
                    .or_else(|| obj.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
            }?;
            rt.resources.rules.weapon(wname)
        })
        .map_or(f32::INFINITY, |w| {
            ((w.range_leptons as f32 / 256.0) + 0.5) * sim.fps_range_mult()
        });
    let dx = target_pt[0] - cam.target_cell[0];
    let dz = target_pt[2] - cam.target_cell[1];
    let in_range = (dx * dx + dz * dz).sqrt() <= max_range;
    Some((target_pt, is_locked, in_range))
}

/// Project a 3D world point onto tactical window pixel coordinates `(sx, sy)`.
pub(crate) fn project_world_to_screen(state: &AppState, world_pos: Vec3) -> Option<[f32; 2]> {
    let (_eye, view_proj, vp) = active_camera_state_and_vp(state)?;
    let clip = view_proj * world_pos.extend(1.0);
    if clip.w <= 1e-5 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some([
        vp[0] + (ndc.x * 0.5 + 0.5) * vp[2],
        vp[1] + (1.0 - (ndc.y * 0.5 + 0.5)) * vp[3],
    ])
}

/// True when `entity`'s 3D world center projects inside the screen-space selection box.
pub(crate) fn entity_in_screen_box(
    state: &AppState,
    entity: &GameEntity,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
) -> bool {
    let (base, ext) = entity_3d_center_and_bounds(state, entity);
    let mid = Vec3::new(base.x, base.y + ext.y * 0.35, base.z);
    let Some([sx, sy]) = project_world_to_screen(state, mid) else {
        return false;
    };
    sx >= min_x && sx <= max_x && sy >= min_y && sy <= max_y
}

#[cfg(all(test, tests_app_input_a_c))]
mod tests {
    use super::*;

    #[test]
    fn possession_lock_and_altitude_use_distinct_physical_keys() {
        let mut cam = Camera3DState::default();
        assert_eq!(cam.view_key(KeyCode::Space), None);
        assert_eq!(cam.view_key(KeyCode::KeyC), None);
        assert_eq!(cam.view_key(KeyCode::KeyV), Some(ViewKey::Possession));
        cam.enabled = true;
        assert_eq!(cam.view_key(KeyCode::Tab), None);
        assert_eq!(cam.view_key(KeyCode::Backquote), Some(ViewKey::Lock));
        cam.fps_active = true;
        for actor in [None, Some(42)] {
            cam.fps_unit_id = actor;
            assert_eq!(cam.view_key(KeyCode::KeyV), Some(ViewKey::Possession));
            assert_eq!(cam.view_key(KeyCode::KeyC), Some(ViewKey::Vertical));
            assert_eq!(cam.view_key(KeyCode::Space), Some(ViewKey::Vertical));
            assert_eq!(cam.view_key(KeyCode::Backquote), Some(ViewKey::Lock));
        }
    }

    #[test]
    fn help_toggles_once_per_press_in_global_and_actor_modes() {
        let mut cam = Camera3DState::default();
        assert!(cam.toggle_unit_help(true, false));
        cam.toggle_unit_help(true, true);
        cam.toggle_unit_help(false, false);
        assert!(cam.unit_help_open);
        cam.toggle_unit_help(true, false);
        assert!(!cam.unit_help_open);
        cam.fps_active = true;
        cam.fps_unit_id = Some(42);
        assert!(cam.toggle_unit_help(true, false));
        assert!(cam.unit_help_open);
    }

    #[test]
    fn manual_fire_preserves_the_ray_at_a_building_edge() {
        let lo = Vec3::new(10., 0., 12.);
        let hi = Vec3::new(13., 4., 15.);
        let eye = Vec3::new(13.01, 1.8, 3.);
        assert_eq!(ray_aabb_t(eye, Vec3::Z, lo, hi), None);
        let direction = Vec3::new(-0.01, 0., 1.).normalize();
        let depth = ray_aabb_t(eye, direction, lo, hi).unwrap();
        let hit = eye + direction * depth;
        assert!((hit.z - lo.z).abs() < 1e-5);
        assert!(hit.x > 12.9);
    }

    #[test]
    fn first_person_ports_project_to_the_visible_tip_through_turns_and_zoom() {
        for aspect in [4.0 / 3.0, 16.0 / 9.0, 2.3] {
            for (yaw, pitch, fov) in [(0.0_f32, 0.0_f32, 62.0_f32), (2.6, -0.65, 26.0), (-1.8, 0.8, 62.0)] {
                let eye = Vec3::new(145.5, 3.0, 99.4);
                let forward = Vec3::new(yaw.cos() * pitch.cos(), pitch.sin(), yaw.sin() * pitch.cos());
                let vp = Mat4::perspective_rh(fov.to_radians(), aspect, 0.10, 210.)
                    * Mat4::look_at_rh(eye, eye + forward, Vec3::Y);
                for tip in [Vec3::new(-0.228, -0.136, -0.926), Vec3::new(0.31, -0.18, -1.49)] {
                    let p = viewmodel_port_world(tip, eye, vp, aspect, 0.4).unwrap();
                    let q = crate::render::world_3d::viewmodel_projection(aspect).project_point3(tip);
                    assert!((vp.project_point3(p) - q).truncate().length() < 0.001);
                    assert!((p - eye).dot(forward) < 0.41);
                    let aim = eye + forward * 10.;
                    let ray = (aim - p).normalize();
                    assert!(vp.project_point3(p + ray * p.distance(aim)).truncate().length() < 0.001);
                }
            }
        }
    }

    #[test]
    fn screen_ray_round_trips_with_world_projection_at_default_and_rotated_yaw() {
        let mut cam = Camera3DState::default();
        cam.target_cell = [24.5, 31.25];
        cam.distance = 22.0;
        let vp = [0.0_f32, 0.0, 1280.0, 720.0];
        let aspect = vp[2] / vp[3];
        for yaw in [FRAC_PI_4, 1.9_f32, 4.1_f32] {
            cam.yaw = yaw;
            let (eye, _r, _u, view_proj) = cam.matrices(aspect, 2.0);
            let test_pt = Vec3::new(26.4, 2.0 * ELEVATION_TO_WORLD, 29.1);
            let clip = view_proj * test_pt.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            let sx = (ndc.x * 0.5 + 0.5) * vp[2];
            let sy = (1.0 - (ndc.y * 0.5 + 0.5)) * vp[3];
            let (orig, dir) = screen_ray_from_vp(eye, view_proj, vp, sx, sy).unwrap();
            let t = (test_pt.y - orig.y) / dir.y;
            let hit = orig + dir * t;
            assert!(
                (hit.x - test_pt.x).abs() < 0.02 && (hit.z - test_pt.z).abs() < 0.02,
                "yaw={yaw}: expected ({}, {}), got ({}, {})",
                test_pt.x,
                test_pt.z,
                hit.x,
                hit.z
            );
        }
    }

    #[test]
    fn fps_matrices_face_forward_and_screen_ray_aligns_with_center_reticle() {
        let mut cam = Camera3DState::default();
        cam.enabled = true;
        cam.fps_unit_id = Some(42);
        cam.target_cell = [20.5, 25.5];
        cam.fps_yaw = 0.75;
        cam.fps_pitch = -0.15;
        cam.fps_eye_offset_y = 0.72;
        cam.fps_base_world_y = Some(0.0);

        let vp = [0.0_f32, 0.0, 1280.0, 720.0];
        let (eye, right, up, view_proj) = cam.matrices(vp[2] / vp[3], 0.0);
        assert!(eye.y > 0.65 && eye.y < 0.85, "eye.y={}", eye.y);
        assert!(right.cross(up).length() > 0.99);

        let (_orig, center_dir) =
            screen_ray_from_vp(eye, view_proj, vp, vp[2] * 0.5, vp[3] * 0.5).unwrap();
        let expected_dir = Vec3::new(
            cam.fps_pitch.cos() * cam.fps_yaw.cos(),
            cam.fps_pitch.sin(),
            cam.fps_pitch.cos() * cam.fps_yaw.sin(),
        )
        .normalize();
        assert!(
            center_dir.dot(expected_dir) > 0.999,
            "center_dir={center_dir:?}, expected={expected_dir:?}"
        );
    }

    #[test]
    fn tinted_rifle_shots_are_not_beams() {
        assert!(!fps_tracer_style_for_type("VIRUS").1);
        assert!(!fps_tracer_style_for_type("CCOMAND").1);
        assert!(fps_tracer_style_for_type("DESO").1);
        assert!(fps_tracer_style_for_type("CLEG").1);
    }

    #[test]
    fn pilot_recoil_preserves_the_launch_ray_and_does_not_pull_down_after_compensation() {
        let mut cam = Camera3DState::default();
        cam.fps_unit_id = Some(1);
        cam.fps_unit_type_upper = "SNIPE".into();
        cam.fps_pitch = 0.0;
        cam.kick_for_shot(None);
        assert_eq!(cam.recoil.lift, 0.0);
        let mut fast = cam.clone();
        for _ in 0..4 { fast.recoil.advance(1.0 / 120.0); }
        cam.recoil.advance(1.0 / 30.0);
        assert!(cam.recoil.lift > 0.0);
        assert!((fast.recoil.lift - cam.recoil.lift).abs() < 1e-6);
        let (eye, _, _, vp) = cam.matrices(1.0, 0.0);
        let (_, ray) = screen_ray_from_vp(eye, vp, [0., 0., 800., 800.], 400., 400.).unwrap();
        assert!((ray.y - cam.recoil.lift.sin()).abs() < 1e-4);
        cam.turn_pitch(-cam.recoil.lift);
        cam.recoil.advance(1.0 / 60.0);
        assert_eq!((cam.fps_pitch, cam.recoil.lift), (0., 0.));
    }

    #[test]
    fn pilot_recoil_is_bounded_in_bursts_and_skips_psychic_and_naval_fire() {
        let mut cam = Camera3DState::default();
        cam.fps_unit_type_upper = "DRED".into();
        cam.kick_for_shot(None);
        cam.kick_for_shot(Some(crate::sim::world::GunnerShot::Psychic));
        assert_eq!(cam.recoil.impulse, 0.);
        cam.fps_unit_type_upper = "E1".into();
        for _ in 0..30 {
            cam.kick_for_shot(None);
            cam.recoil.advance(0.032);
            assert!(cam.recoil.lift > 0. && cam.recoil.lift <= 0.018);
        }
        cam.recoil.advance(1.);
        assert_eq!(cam.recoil.lift, 0.);
    }

    #[test]
    fn pilot_mouse_preferences_apply_to_capture_and_drag_without_changing_sniper_zoom() {
        let mut cam = Camera3DState::default();
        cam.fps_yaw = 0.0;
        cam.fps_pitch = 0.0;
        cam.pilot_tuning.look = 200;
        cam.pilot_tuning.ads = 50;
        cam.pilot_mouse_look(10., 10., false);
        assert!((cam.fps_yaw - 0.068).abs() < 1e-6);
        assert!((cam.fps_pitch + 0.068).abs() < 1e-6);
        cam.fps_ads_held = true;
        cam.fps_unit_type_upper = "SNIPE".into();
        cam.pilot_tuning.invert = 1;
        cam.pilot_mouse_look(10., 10., false);
        assert!((cam.fps_pitch + 0.0635).abs() < 1e-6);
        cam.pilot_mouse_look(10., 10., true);
        assert!((cam.fps_pitch + 0.0425).abs() < 1e-6);
        assert!((cam.fps_yaw - 0.0965).abs() < 1e-6);
    }

    #[test]
    fn pilot_camera_adjusts_the_shoulder_and_fov_without_moving_the_reticle() {
        let mut cam = Camera3DState::default();
        cam.fps_unit_id = Some(1);
        cam.fps_third_person = true;
        cam.fps_yaw = 0.0;
        cam.fps_pitch = 0.0;
        cam.target_cell = [10., 10.];
        let (right, _, _, default_view) = cam.matrices(1., 0.);
        cam.pilot_tuning.shoulder = 0;
        cam.pilot_tuning.distance = 150;
        cam.pilot_tuning.fov = 85;
        cam.pilot_tuning.shake = 0;
        cam.last_step_secs = Some(2.0);
        cam.fps_damage_flash_until_secs = 2.1;
        let (left, _, _, wide_view) = cam.matrices(1., 0.);
        assert!(right.z > 10. && left.z < 10. && left.x < right.x);
        assert!(wide_view.row(0).truncate().length() < default_view.row(0).truncate().length());
        let center = wide_view.project_point3(left + Vec3::X * 10.);
        assert!(center.truncate().length() < 1e-5);
        cam.pilot_tuning.shoulder = 1;
        assert_eq!(cam.matrices(1., 0.).0.z, 10.);
        cam.fps_ads_held = true;
        cam.fps_vm_ads_t = 1.0;
        let zoom = cam.matrices(1., 0.).3;
        cam.pilot_tuning.fov = 62;
        assert_eq!(cam.matrices(1., 0.).3, zoom);
    }

    #[test]
    fn ghost_zoom_preserves_center_ray_and_does_not_affect_the_hero() {
        let mut cam = Camera3DState::default();
        cam.enabled = true;
        cam.fps_active = true;
        cam.target_cell = [60.5, 42.5];
        cam.fps_ghost_y_offset = 4.0;
        cam.turn_pitch(-2.);
        assert_eq!(cam.fps_pitch, -1.48);
        let (eye, _, _, wide) = cam.matrices(16. / 9., 0.);
        cam.zoom_ghost(20.);
        let (same_eye, _, _, near) = cam.matrices(16. / 9., 0.);
        assert_eq!(eye, same_eye);
        assert_eq!(wide.row(3), near.row(3));
        assert!(wide.row(0).truncate().length() < near.row(0).truncate().length());
        cam.zoom_ghost(-200.);
        assert_eq!(cam.ghost_fov, 92.);
        cam.fps_unit_id = Some(12);
        cam.zoom_ghost(20.);
        cam.turn_pitch(0.);
        assert_eq!(cam.fps_pitch, -0.78);
        assert_eq!(cam.ghost_fov, 92.);
        cam.ghost_target = Some((12, true));
        cam.pilot_map = true;
        cam.reset_for_world_start();
        assert_eq!(cam.ghost_fov, 62.);
        assert!(cam.ghost_target.is_none() && !cam.pilot_map);
    }

    #[test]
    fn unlocked_fps_pointer_leaves_left_clicks_to_the_interface() {
        let mut cam = Camera3DState::default();
        cam.enabled = true;
        cam.fps_active = true;
        cam.fps_unit_id = Some(42);
        assert!(cam.fps_pointer_captured(), "entering FPS locks the pointer");

        // `~` releases the pointer: the same left click must reach the
        // sidebar and the tactical viewport instead of firing.
        cam.fps_free_cursor_look = false;
        assert!(!cam.fps_pointer_captured());

        cam.fps_free_cursor_look = true;
        assert!(cam.fps_pointer_captured(), "~ locks it again");
    }

    #[test]
    fn underslung_eye_follows_the_airframe_and_clears_the_runway() {
        let mut cam = Camera3DState::default();
        cam.fps_active = true;
        cam.fps_unit_id = Some(3);
        cam.fps_third_person = false;
        cam.fps_base_world_y = Some(4.0);
        cam.fps_smooth_body_yaw = 0.0;
        cam.fps_yaw = 1.0;
        cam.air_camera_floor = Some(0.05);
        cam.fps_fp_eye_local = Some(Vec3::new(7.2, -0.3, -1.3));
        let eye = cam.matrices(1.6, 0.0).0;
        assert!(eye.y < 4.0 && eye.x > cam.target_cell[0] + 0.15);
        cam.fps_base_world_y = Some(0.0);
        assert_eq!(cam.matrices(1.6, 0.0).0.y, 0.05);
    }

    #[test]
    fn shot_requires_simulation_and_drawn_turret_to_finish_turning() {
        assert!(!shot_aligned(0.0, 1.5, 0.0));
        assert!(!shot_aligned(0.0, 0.0, -0.4));
        assert!(shot_aligned(TAU - 0.01, 0.01, TAU - 0.04));
    }

    #[test]
    fn rts_locked_view_pans_xy_while_keeping_angles_and_zoom_fixed() {
        let mut cam = Camera3DState::default();
        cam.enabled = true;
        cam.rts_view_locked = true;
        cam.pan_dragging = true;
        let orig_yaw = cam.yaw;
        let orig_pitch = cam.pitch;
        let orig_dist = cam.distance;
        cam.target_cell = [30.0, 40.0];

        // Simulated XY pan via 2D camera centering keeps camera angles/distance invariant.
        cam.target_cell = [36.5, 42.25];
        let (_eye, _r, _u, _vp) = cam.matrices(16.0 / 9.0, 0.0);
        assert_eq!(cam.yaw, orig_yaw);
        assert_eq!(cam.pitch, orig_pitch);
        assert_eq!(cam.distance, orig_dist);
        assert_eq!(cam.target_cell, [36.5, 42.25]);
    }

    #[test]
    fn low_to_high_cliff_aiming_glides_across_near_plateau() {
        let map_text = "[Map]\nTheater=TEMPERATE\nSize=0,0,40,40\nLocalSize=0,0,40,40\n[IsoMapPack5]\n1=DwALABwBAAIA/////wAAABEAAA==\n";
        let mut map = crate::map::map_file::MapFile::from_bytes(map_text.as_bytes()).unwrap();
        for rx in 24_u16..38 {
            for ry in 10_u16..30 {
                map.cells.push(crate::map::map_file::MapCell {
                    rx,
                    ry,
                    tile_index: 0,
                    sub_tile: 0,
                    z: 4,
                    legacy_ice_byte: 0,
                });
            }
        }
        let grid = crate::map::resolved_terrain::ResolvedTerrainGrid::build_generated_materialized_for_test(&map);
        // Eye on low ground (z = 0) at cell x = 16.5 looking east (+X) toward cliff edge x = 24 (z = 4).
        let eye = Vec3::new(16.5, 0.72, 20.5);
        let rim_y = sample_terrain_world_y(Some(&grid), 24.1, 20.5);
        let rim_pitch = (rim_y - eye.y).atan2(24.1 - eye.x);
        let mut prev_x = 0.0_f32;
        for step in 0..=8 {
            let pitch = rim_pitch + (step as f32) * 0.015;
            let dir = Vec3::new(pitch.cos(), pitch.sin(), 0.0).normalize();
            let (hx, _hz, gy, _) = ray_intersect_terrain_or_cliff_plateau(Some(&grid), eye, dir)
                .expect("aim above cliff rim must continue onto near plateau");
            assert!(
                gy >= rim_y - 0.35,
                "step={step} must land on plateau height (~{rim_y}), got {gy}"
            );
            assert!(
                hx >= prev_x && hx < 36.0,
                "step={step} must advance continuously across near plateau without sky jump (prev={prev_x}, hx={hx})"
            );
            prev_x = hx;
        }
        assert!(
            prev_x > 26.0 && prev_x < 36.5,
            "increasing pitch over cliff rim must traverse near plateau cleanly, ended at x={prev_x}"
        );
    }
}
