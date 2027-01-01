//! Bridge between `AppState` / `PresentationFrame` / `DrawPassData` and `render::world_3d`.

use crate::app::AppState;
use crate::app::input::camera_3d;
use crate::app::presentation::instances::CellBodyAtlas;
use crate::app::presentation::render::draw_plan_lowering::ObjectTexture;
use crate::app::presentation::render::draw_passes::DrawPassData;
use crate::map::entities::EntityCategory;
use crate::map::terrain::ELEVATION_TO_WORLD;
use crate::map::voxel_pose::{
    compute_slope_rotation, ground_locomotor_matrix, normal_fly_locomotor_matrix,
    rocket_locomotor_matrix, voxel_body_facing,
};
use crate::render::batch::SpriteInstance;
use crate::render::draw_state::FX_SHADOW;
use crate::render::terrain_draw::TerrainPiece;
use crate::render::vxl_raster;
use crate::render::world_3d::{
    BillboardBatch, BillboardInstanceGpu, Camera3DUniform, MeshInstanceGpu, VXL_TO_WORLD_SCALE,
    VoxelInstanceGpu, VoxelMeshKey, World3DRenderer,
    limb_local_transform_with_scale, sample_terrain_world_y, shp_screen_rect_to_world_anchor,
    vxl_to_world_basis,
};
use crate::render::world_3d_fx::{
    FxVertex3D, MissileTrailId, SmokeStyle, WeaponVfxKind, push_beam_segment, push_electric_bolt_3d,
    push_falling_bomb_3d, push_flak_streak, push_glow_disc, push_magnetron_ribbon_3d_ex, push_missile_dart_3d,
    push_muzzle_star, push_nuke_thruster_3d, push_rad_beam_3d, push_star_flare,
    push_storm_cloud_3d, push_tapered_streak, push_tesla_arc_cluster_3d,
};
use crate::rules::house_colors;
use crate::rules::voxel_asset_catalog::VoxelPart;
use crate::rules::voxel_frame_catalog::{
    object_draws_turret_parts, object_voxel_turret_index, voxel_image_id,
};
use glam::{Mat4, Vec3};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Instant;

// Upper bits of VoxelInstanceGpu::remap_and_pal[1], consumed by world_3d.wgsl.
const VXL_AUTO_PAINT: u32 = 0x100;
const VXL_NEUTRAL_BUILDING: u32 = 0x200;
const VXL_GARRISON_PAINT: u32 = 0x400;
const VXL_WEATHERED_MASONRY: u32 = 0x800;

const NATIONAL_FLAG_POLE: &str = "CAFRFGL";

fn national_flag_mesh(building: &str) -> Option<&'static str> {
    match building {
        "CACUFGL" => Some("NATIONAL_FLAG_CU"),
        "CAFRFGL" => Some("NATIONAL_FLAG_FR"),
        "CAGEFGL" => Some("NATIONAL_FLAG_DE"),
        "CAIRFGL" => Some("NATIONAL_FLAG_IQ"),
        "CALBFGL" => Some("NATIONAL_FLAG_LY"),
        "CAPOFGL" => Some("NATIONAL_FLAG_PL"),
        "CARUFGL" => Some("NATIONAL_FLAG_RU"),
        "CASKFGL" => Some("NATIONAL_FLAG_KR"),
        "CAUKFGL" => Some("NATIONAL_FLAG_GB"),
        "CAUSFGL" => Some("NATIONAL_FLAG_US"),
        _ => None,
    }
}

fn structure_3d_color(
    owner: house_colors::HouseColorIndex,
    neutral: bool,
    occupant: Option<house_colors::HouseColorIndex>,
) -> house_colors::HouseColorIndex {
    occupant.unwrap_or(if neutral { house_colors::NO_REMAP } else { owner })
}

fn wall_model_prefix(overlay: &str) -> Option<&'static str> {
    match overlay.to_ascii_uppercase().as_str() {
        "GAWALL" => Some("WALL_GA"),
        "NAWALL" | "NTWALL" => Some("WALL_NA"),
        "GAFWLL" | "YAWALL" | "YGWALL" => Some("WALL_YA"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldWall {
    Sandbags,
    BlackPickets,
    WhitePickets,
    Wire,
    BarbedWire,
    PrisonWire,
    Kremlin,
}

fn field_wall(overlay: &str) -> Option<FieldWall> {
    match overlay.to_ascii_uppercase().as_str() {
        "GASAND" => Some(FieldWall::Sandbags),
        "CAFNCB" => Some(FieldWall::BlackPickets),
        "CAFNCW" => Some(FieldWall::WhitePickets),
        "CYCL" => Some(FieldWall::Wire),
        "BARB" => Some(FieldWall::BarbedWire),
        "CAFNCP" => Some(FieldWall::PrisonWire),
        "CAKRMW" => Some(FieldWall::Kremlin),
        _ => None,
    }
}

fn projectile_coord_to_world(coord: crate::sim::projectile::ProjectileCoord) -> Vec3 {
    Vec3::new(
        coord.x as f32 / 256.0,
        (coord.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
            * ELEVATION_TO_WORLD,
        coord.y as f32 / 256.0,
    )
}

/// How a live projectile should be drawn in 3D. Missiles get a real aligned
/// body + exhaust + smoke wake, bombs a falling silhouette, flak a tracer, and
/// plain shells keep a short direction-aligned tracer (never a long flat line).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectileVisKind {
    Torpedo,
    Bomb,
    Flak,
    Missile,
    Shell,
}

// Flight clips supply the body pose, with heading applied by body_rot.
// VXL +X points forward, so an extra X rotation would bank the whole soldier.
fn jumpjet_air_pose(phase: f32, piloted: bool) -> (f32, Mat4) {
    let amplitude = if piloted { 0.25 } else { 1.0 };
    let bob = ((phase * 3.8).sin() * 0.085 + (phase * 1.9).cos() * 0.035) * amplitude;
    (bob, Mat4::IDENTITY)
}

fn gunner_fx(shot: crate::sim::world::GunnerShot) -> WeaponVfxKind {
    use crate::sim::world::GunnerShot as G;
    match shot {
        G::Rifle | G::Sniper => WeaponVfxKind::SmallArms,
        G::Flak => WeaponVfxKind::Flak,
        G::Heavy => WeaponVfxKind::TankCannon,
        G::Missile => WeaponVfxKind::Rocket,
        G::Virus | G::Radiation => WeaponVfxKind::Radiation,
        G::Chrono => WeaponVfxKind::Chrono,
        G::Tesla => WeaponVfxKind::Tesla,
        G::Laser | G::Psychic | G::Repair => WeaponVfxKind::Prism,
    }
}

fn unit_weapon_fx(unit: &str) -> WeaponVfxKind {
    match unit {
        "HTNK" | "MTNK" | "APOC" | "LTNK" | "TNKD" | "DEST" | "CDEST" | "SCHD" | "XCOMET"
        | "UTNK" => WeaponVfxKind::TankCannon,
        "FLAKT" | "HTK" | "HYD" => WeaponVfxKind::Flak,
        "YTNK" => WeaponVfxKind::Gattling,
        "SREF" | "DISK" => WeaponVfxKind::Prism,
        "TTNK" | "SHK" => WeaponVfxKind::Tesla,
        "MGTK" => WeaponVfxKind::Mirage,
        "DESO" | "VIRUS" => WeaponVfxKind::Radiation,
        "CLEG" | "CCOMAND" => WeaponVfxKind::Chrono,
        "DLPH" => WeaponVfxKind::Sonic,
        "CAOS" => WeaponVfxKind::Chaos,
        "SUB" | "BSUB" => WeaponVfxKind::Torpedo,
        "V3" | "DRED" | "VLAD" | "AEGIS" | "ORCA" | "BEAG" | "HORNET" => WeaponVfxKind::Rocket,
        _ => WeaponVfxKind::SmallArms,
    }
}

/// Art.ini MuzzleFlash positions are screen pixels (BuildingClass::GetFLH
/// 0x00453840). In 3D, trace inward from the side facing the target until
/// we reach the drawn wall. Keep the projected altitude only inside the facade.
fn garrison_muzzle(
    cover: &crate::sim::world::FpsCover, id: u64, (lo, hi): (Vec3, Vec3),
    projected: Vec3, target: Vec3,
) -> Vec3 {
    let mid = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    let d = target - mid;
    let out = Vec3::new(d.x, 0., d.z).normalize_or(Vec3::Z);
    let depth = (half.x / out.x.abs().max(1e-5)).min(half.z / out.z.abs().max(1e-5));
    let height = (projected.y - lo.y) / (hi.y - lo.y).max(0.01);
    let first = if (0.22..=0.78).contains(&height) { height } else { 0.42 };
    let reach = depth + 0.1;
    for fraction in [first, 0.30, 0.60, 0.18] {
        let start = Vec3::new(mid.x, lo.y + fraction * (hi.y - lo.y), mid.z) + out * reach;
        if let Some(t) = cover.refine(id, start, -out, reach, 0.1, None) {
            return (start - out * t).clamp(lo, hi);
        }
    }
    Vec3::new(mid.x, lo.y + first * (hi.y - lo.y), mid.z) + out * depth
}

// The 1P camera can pitch independently of a tank's chassis. Traverse still
// belongs to the turret. Elevate only an actual barrel about its breech, then
// transform its calibrated outlet with the identical matrix used for drawing.
fn first_person_barrel(turret_world: Mat4, look: Vec3, tip: Vec3) -> Mat4 {
    let local = turret_world.inverse().transform_vector3(look).normalize_or_zero();
    if local.x <= 0.0 || tip.x <= 0.0 {
        return Mat4::IDENTITY;
    }
    let pivot = Vec3::Z * tip.z;
    let mut elevation = local.z.atan2(local.x);
    if elevation < 0.0 {
        // Leave the end of the tube above the plane supporting this vehicle.
        elevation = elevation.max(-((tip.z - 3.0) / tip.x).clamp(0.0, 1.0).asin());
    }
    let yaw = local.y.atan2(local.x);
    let trim = if yaw.abs() <= 0.102 { yaw } else { 0.0 };
    let rot = Mat4::from_rotation_z(trim) * Mat4::from_rotation_y(-elevation);
    Mat4::from_translation(pivot) * rot * Mat4::from_translation(-pivot)
}

// Model-local outlet centers for stock models or pre-variant calibration files.
fn ifv_turret_mount(id: &str, turret: i32) -> Option<(&'static str, [f32; 3])> {
    match (id, turret) {
        ("FV", 1) => Some(("FV_TUR1", [18.15, -0.47, 20.14])),
        ("FV", 2) => Some(("FV_TUR2", [14.88, -0.24, 39.43])),
        ("FV", 3) => Some(("FV_TUR3", [10.50, 0.03, 22.28])),
        _ => None,
    }
}

/// The viewmodel can use a different projection from the world. Its projected
/// socket takes precedence over the hull only for this pilot's own weapon.
fn pilot_launch_tip(
    shooter: Option<u64>, pilot: Option<u64>, offset: Option<u8>, shot_count: u32,
    ports: Option<crate::render::world_3d_fx::MuzzleTips>,
) -> Option<Vec3> {
    if shooter? != pilot? {
        return None;
    }
    let shot = shot_count.saturating_sub(1).wrapping_add(u32::from(offset?));
    let tip = crate::render::world_3d_fx::select_muzzle(ports?, shot);
    tip.is_finite().then_some(tip)
}

// Spawned rockets are full aircraft models. Only small ordnance with the
// native line-trail flag or a DRAGON / MEDUSA sprite gets a white ribbon.
fn small_missile_trail(name: &str, image: Option<&str>, line: bool) -> bool {
    !matches!(name, "V3ROCKET" | "DMISL" | "CMISL" | "BSUBMISL" | "V3")
        && (line || image.is_some_and(|s| s.eq_ignore_ascii_case("DRAGON")
            || s.eq_ignore_ascii_case("MEDUSA"))
            || matches!(name, "NORMALBOMB" | "MEDUSAPROJECTILE" | "AAHEATSEEKER2"))
}

fn classify_projectile_visual(
    name_upper: &str,
    ptype: Option<&crate::rules::projectile_type::ProjectileType>,
    shooter_upper: Option<&str>,
) -> ProjectileVisKind {
    let shooter_is = |needle: &str| {
        shooter_upper.is_some_and(|s| s.eq_ignore_ascii_case(needle))
    };
    if name_upper == "TORP"
        || name_upper.contains("TORPEDO")
        || shooter_is("SUB")
    {
        return ProjectileVisKind::Torpedo;
    }
    // HORNET's NormalBomb uses the tiny DRAGON image and a LineTrail.
    if name_upper == "NORMALBOMB" || shooter_is("HORNET")
        || ptype.is_some_and(|p| p.image.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("DRAGON")))
    {
        return ProjectileVisKind::Missile;
    }
    if ptype.is_some_and(|p| p.dropping)
        || name_upper.contains("BOMB")
        || shooter_is("ZEP")
    {
        return ProjectileVisKind::Bomb;
    }
    if ptype.is_some_and(|p| p.flak_scatter)
        || name_upper.contains("FLAK")
        || shooter_is("HTK")
    {
        return ProjectileVisKind::Flak;
    }
    let missile_shooter = [
        "AEGIS", "ORCA", "BEAG",
    ]
    .iter()
    .any(|s| shooter_is(s));
    if ptype.is_some_and(|p| p.rot > 0 || p.very_high)
        || name_upper.contains("MISSILE")
        || name_upper.contains("SEEKER")
        || name_upper.contains("ROCKET")
        || name_upper.contains("HORNET")
        || name_upper == "DMISL"
        || name_upper == "CMISL"
        || missile_shooter
    {
        return ProjectileVisKind::Missile;
    }
    ProjectileVisKind::Shell
}

fn anim_coord_to_world(coord: crate::sim::anim_class::AnimWorldCoord) -> Vec3 {
    Vec3::new(
        coord.x as f32 / 256.0,
        (coord.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
            * ELEVATION_TO_WORLD,
        coord.y as f32 / 256.0,
    )
}

fn explosion_fx_scale(upper_name: &str) -> Option<(f32, bool)> {
    if upper_name.eq_ignore_ascii_case("RING")
        || upper_name.eq_ignore_ascii_case("RING1")
        || upper_name.contains("MOVEFLSH")
    {
        return None;
    }
    if upper_name.eq_ignore_ascii_case("NUKETO") {
        return Some((1.15, false));
    }
    if upper_name.contains("NUKE") || upper_name.contains("ATOMB") || upper_name.contains("DEMOB") {
        return Some((5.5, true));
    }
    if upper_name.contains("TWLT100")
        || upper_name.contains("TWLT070")
        || upper_name.contains("V3EXP")
        || upper_name.contains("KTSTL")
    {
        return Some((2.35, true));
    }
    if upper_name.contains("SONIC") || upper_name.contains("PSYGAS") {
        return None;
    }
    if upper_name.contains("VEH-HIT") || upper_name.contains("S_CLSN")
        || upper_name.contains("S_BANG") || upper_name.contains("S_BRNL")
        || upper_name.contains("S_TUMU") || upper_name.contains("PIFF")
        || upper_name.contains("SMOKE") || upper_name.contains("SMKPUFF")
        || upper_name.contains("HTRKPUFF")
    {
        return Some((0.48, false));
    }
    if upper_name.contains("EXPL")
        || upper_name.contains("TWLT")
        || upper_name.contains("ARTY")
        || upper_name.contains("NAPALM")
        || upper_name.contains("BOMB")
        || upper_name.contains("FLAK")
        || upper_name.contains("METEOR")
        || upper_name.contains("RING")
        || upper_name.contains("CHRONO")
        || upper_name.contains("RAD")
        || upper_name.contains("FIRE")
    {
        return Some((1.05, false));
    }
    None
}

// A pilot can cross a shoreline between native SHP action updates. Resolve
// travel from the displayed terrain and actual movement, keeping one-shots.
fn pilot_ground_pose(doing: i32, moving: bool, swimming: bool) -> i32 {
    match (moving, swimming, doing) {
        (_, _, 4 | 8 | 22 | 26 | 40 | 41) => doing,
        (true, true, _) => 17,
        (false, true, 18 | 19) => doing,
        (false, true, _) => 16,
        (true, false, 2 | 6) => 6,
        (true, false, 37) => 37,
        (true, false, _) => 3,
        (false, false, 6) => 2,
        (false, false, 3 | 16..=19 | 24 | 37) => 0,
        _ => doing,
    }
}

fn pilot_stride_clock(seconds: f64, id: u64) -> u32 {
    // Avoid locking six-frame loops to a repeated pose at 1 or 2 draws/s.
    ((seconds * 11.0) as u32).wrapping_add((id as u32).wrapping_mul(7))
}

pub(crate) fn wall_clock_secs() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

struct ShpParentAnchor {
    iso_screen: [f32; 2],
    pose_screen: [f32; 2],
    world_anchor: Vec3,
    half_w_px: f32,
    half_h_up_px: f32,
    half_h_down_px: f32,
    replaced_by_vxl: bool,
    is_structure: bool,
    foot_min_xz: [f32; 2],
    foot_max_xz: [f32; 2],
    max_top_y: f32,
    /// Stable id of the owning entity, for bookkeeping when it has no 3D model.
    entity_id: Option<u64>,
    /// Airborne jumpjet infantry (`ROCK`/`JJET`/`JUMPJET`) still drawn as a
    /// flat SHP billboard. Its frame canvas hangs far below the unit row, so
    /// the generic `dy_up` clamp would drag the visible trooper under its
    /// logical altitude and away from the sim's hitbox.
    airborne_jumpjet: bool,
}

fn push_box_prism_3d(verts: &mut Vec<FxVertex3D>, min: Vec3, max: Vec3, color: [f32; 4]) {
    let faces: [([Vec3; 4], [f32; 3]); 6] = [
        (
            [
                Vec3::new(min.x, max.y, min.z),
                Vec3::new(max.x, max.y, min.z),
                Vec3::new(max.x, max.y, max.z),
                Vec3::new(min.x, max.y, max.z),
            ],
            [0.0, 1.0, 0.0],
        ),
        (
            [
                Vec3::new(min.x, min.y, max.z),
                Vec3::new(max.x, min.y, max.z),
                Vec3::new(max.x, max.y, max.z),
                Vec3::new(min.x, max.y, max.z),
            ],
            [0.0, 0.0, 1.0],
        ),
        (
            [
                Vec3::new(max.x, min.y, min.z),
                Vec3::new(min.x, min.y, min.z),
                Vec3::new(min.x, max.y, min.z),
                Vec3::new(max.x, max.y, min.z),
            ],
            [0.0, 0.0, -1.0],
        ),
        (
            [
                Vec3::new(max.x, min.y, max.z),
                Vec3::new(max.x, min.y, min.z),
                Vec3::new(max.x, max.y, min.z),
                Vec3::new(max.x, max.y, max.z),
            ],
            [1.0, 0.0, 0.0],
        ),
        (
            [
                Vec3::new(min.x, min.y, min.z),
                Vec3::new(min.x, min.y, max.z),
                Vec3::new(min.x, max.y, max.z),
                Vec3::new(min.x, max.y, min.z),
            ],
            [-1.0, 0.0, 0.0],
        ),
        (
            [
                Vec3::new(min.x, min.y, min.z),
                Vec3::new(max.x, min.y, min.z),
                Vec3::new(max.x, min.y, max.z),
                Vec3::new(min.x, min.y, max.z),
            ],
            [0.0, -1.0, 0.0],
        ),
    ];
    let uv = [0.0, -10.0];
    for (q, norm) in faces {
        let v = q.map(|p| FxVertex3D {
            pos: p.to_array(),
            normal: norm,
            uv,
            color,
        });
        verts.extend_from_slice(&[v[0], v[1], v[2], v[0], v[2], v[3]]);
    }
}

/// A filled fabric bag has a broader bottom, a crown that tapers in both
/// directions, and softened seams at the corners.
fn push_sandbag_3d(
    out: &mut Vec<FxVertex3D>,
    base: Vec3,
    along: Vec3,
    half_length: f32,
    half_depth: f32,
    height: f32,
    color: [f32; 4],
) {
    let across = along.cross(Vec3::Y);
    let outline = [
        (-0.69, -1.0),
        (0.69, -1.0),
        (1.0, -0.65),
        (1.0, 0.65),
        (0.69, 1.0),
        (-0.69, 1.0),
        (-1.0, 0.65),
        (-1.0, -0.65),
    ];
    let rings = [(0.0, 0.90), (0.23, 1.0), (0.72, 0.89), (1.0, 0.67)].map(|(y, width)| {
        outline.map(|(x, z)| {
            base + Vec3::Y * (height * y)
                + along * (x * half_length * width)
                + across * (z * half_depth * width)
        })
    });
    let vert = |pos: Vec3, normal: Vec3| FxVertex3D {
        pos: pos.to_array(),
        normal: normal.to_array(),
        color,
        uv: [0.0; 2],
    };
    for pair in rings.windows(2) {
        for i in 0..outline.len() {
            let next = (i + 1) % outline.len();
            let a = pair[0][i];
            let b = pair[0][next];
            let c = pair[1][next];
            let d = pair[1][i];
            let normal = (d - a).cross(b - a).normalize_or_zero();
            out.extend_from_slice(&[
                vert(a, normal),
                vert(b, normal),
                vert(c, normal),
                vert(a, normal),
                vert(c, normal),
                vert(d, normal),
            ]);
        }
    }
    let top = rings[3];
    for i in 1..top.len() - 1 {
        out.extend_from_slice(&[
            vert(top[0], Vec3::Y),
            vert(top[i], Vec3::Y),
            vert(top[i + 1], Vec3::Y),
        ]);
    }
}

/// Build a section from the live overlay's N/E/S/W mask. Two half-sections
/// meet on the cell boundary and share the same orientation at a corner.
fn push_field_wall_geometry(
    out: &mut Vec<FxVertex3D>,
    center: Vec3,
    connections: u8,
    damaged: bool,
    style: FieldWall,
    tint: [f32; 4],
    has_kremlin_post: bool,
) {
    let tint_color = |rgb: [f32; 3]| {
        [
            rgb[0] * tint[0],
            rgb[1] * tint[1],
            rgb[2] * tint[2],
            tint[3],
        ]
    };
    let box_at = |out: &mut Vec<FxVertex3D>, point: Vec3, half: Vec3, color| {
        push_box_prism_3d(out, point - half, point + half, tint_color(color));
    };
    let height = match style {
        FieldWall::Sandbags => 0.24,
        FieldWall::BlackPickets | FieldWall::WhitePickets => 0.52,
        FieldWall::Wire => 0.58,
        FieldWall::BarbedWire => 0.46,
        FieldWall::PrisonWire => 0.82,
        FieldWall::Kremlin => 0.58,
    };
    let rail_color = match style {
        FieldWall::BlackPickets => [0.21, 0.22, 0.24],
        FieldWall::WhitePickets => [0.78, 0.77, 0.68],
        FieldWall::Kremlin => [0.38, 0.29, 0.25],
        FieldWall::Sandbags => [0.31, 0.29, 0.23],
        _ => [0.53, 0.57, 0.60],
    };
    let post = |out: &mut Vec<FxVertex3D>, point: Vec3| match style {
        FieldWall::Sandbags => {
            push_sandbag_3d(
                out,
                point,
                Vec3::X,
                0.128,
                0.117,
                0.104,
                tint_color([0.25, 0.24, 0.20]),
            );
            if !damaged {
                push_sandbag_3d(
                    out,
                    point + Vec3::Y * 0.082,
                    Vec3::X,
                    0.104,
                    0.092,
                    0.096,
                    tint_color(rail_color),
                );
            }
        }
        FieldWall::Kremlin => {
            box_at(
                out,
                point + Vec3::Y * 0.39,
                Vec3::new(0.115, 0.39, 0.115),
                rail_color,
            );
            box_at(
                out,
                point + Vec3::Y * 0.80,
                Vec3::new(0.132, 0.032, 0.132),
                [0.47, 0.45, 0.40],
            );
        }
        _ => {
            let radius = if style == FieldWall::PrisonWire {
                0.037
            } else {
                0.027
            };
            let mid = (height + 0.04) * 0.5;
            box_at(
                out,
                point + Vec3::Y * mid,
                Vec3::new(radius, mid, radius),
                rail_color,
            );
        }
    };
    if !has_kremlin_post {
        post(out, center);
    }
    let alone = connections == 0;
    let arms = if alone { 0b1010 } else { connections };
    for (bit, along) in [Vec3::NEG_Z, Vec3::X, Vec3::Z, Vec3::NEG_X]
        .into_iter()
        .enumerate()
    {
        if arms & (1 << bit) == 0 {
            continue;
        }
        let length = if alone { 0.41 } else { 0.50 };
        let end = center + along * length;
        if alone && style != FieldWall::Sandbags && style != FieldWall::Kremlin {
            post(out, end);
        }
        let normal = along.cross(Vec3::Y);
        let half_extent =
            |width, tall, deep| along.abs() * width + Vec3::Y * tall + normal.abs() * deep;
        let midpoint = center + along * (length * 0.5);
        match style {
            FieldWall::Sandbags => {
                for course in 0..if damaged { 1 } else { 2 } {
                    let (half_length, half_depth, height, y) = if course == 0 {
                        (length * 0.27, 0.117, 0.104, 0.0)
                    } else {
                        (length * 0.22, 0.092, 0.096, 0.082)
                    };
                    for (i, t) in [0.25, 0.75].into_iter().enumerate() {
                        let offset = if course == 0 { 0.0 } else { -0.022 };
                        let point = center + along * (length * t + offset) + Vec3::Y * y;
                        let color = if (i + course) % 2 == 0 {
                            rail_color
                        } else {
                            [0.26, 0.25, 0.21]
                        };
                        push_sandbag_3d(
                            out,
                            point,
                            along,
                            half_length,
                            half_depth,
                            height,
                            tint_color(color),
                        );
                    }
                }
            }
            FieldWall::BlackPickets | FieldWall::WhitePickets => {
                let remain = if damaged { height * 0.65 } else { height };
                for y in [0.19, remain * 0.76] {
                    box_at(
                        out,
                        midpoint + Vec3::Y * y,
                        half_extent(length * 0.5, 0.025, 0.019),
                        rail_color,
                    );
                }
                for (i, t) in [0.19, 0.46, 0.73, 0.97].into_iter().enumerate() {
                    if damaged && i == 1 {
                        continue;
                    }
                    let high = remain - 0.022 * (i % 2) as f32;
                    let p = center + along * (length * t) + Vec3::Y * (high * 0.5 + 0.04);
                    box_at(out, p, half_extent(0.021, high * 0.5, 0.026), rail_color);
                }
            }
            FieldWall::Kremlin => {
                let top = if damaged { 0.38 } else { 0.49 };
                box_at(
                    out,
                    midpoint + Vec3::Y * (top * 0.50),
                    half_extent(length * 0.5, top * 0.5, 0.081),
                    [0.29, 0.26, 0.23],
                );
                box_at(
                    out,
                    midpoint + Vec3::Y * 0.050,
                    half_extent(length * 0.5, 0.050, 0.121),
                    [0.36, 0.34, 0.29],
                );
                let brick_colors = [
                    rail_color,
                    [0.34, 0.27, 0.24],
                    [0.43, 0.34, 0.29],
                    [0.37, 0.33, 0.27],
                ];
                let start =
                    (center.x.floor() as i32 ^ center.z.floor() as i32 ^ bit as i32) as usize;
                for course in 0..if damaged { 3 } else { 4 } {
                    let split = if course % 2 == 0 { 0.39 } else { 0.62 };
                    for (joint, (left, right)) in
                        [(0.0, split), (split, 1.0)].into_iter().enumerate()
                    {
                        let xi = length * (left + right) * 0.5;
                        let y = 0.145 + 0.096 * course as f32;
                        let color = brick_colors
                            [start.wrapping_add(course + joint * 2) % brick_colors.len()];
                        box_at(
                            out,
                            center + along * xi + Vec3::Y * y,
                            half_extent(length * (right - left) * 0.5 - 0.006, 0.043, 0.103),
                            color,
                        );
                    }
                }
                for (i, t) in [0.23, 0.75].into_iter().enumerate() {
                    if damaged && i == 0 {
                        continue;
                    }
                    let missing_corner = (start ^ i) & 1 == 0;
                    let rise = if missing_corner { 0.030 } else { 0.060 };
                    box_at(
                        out,
                        center + along * (length * t) + Vec3::Y * (top + rise * 0.6),
                        half_extent(length * 0.145, rise, 0.108),
                        brick_colors[(i + 1) % brick_colors.len()],
                    );
                }
            }
            FieldWall::Wire | FieldWall::BarbedWire | FieldWall::PrisonWire => {
                let steel = tint_color(rail_color);
                let low = 0.12;
                let top = if damaged { height * 0.72 } else { height };
                let mid = (low + top) * 0.5;
                for y in [low, mid, top] {
                    push_beam_segment(
                        out,
                        center + Vec3::Y * y,
                        end + Vec3::Y * y,
                        normal,
                        0.011,
                        steel,
                    );
                }
                let half = (end - center) * 0.5;
                for y in [low, mid] {
                    let a = center + Vec3::Y * y;
                    let b = a + Vec3::Y * (mid - low);
                    push_beam_segment(out, a, b + half, normal, 0.008, steel);
                    push_beam_segment(out, b, a + half, normal, 0.008, steel);
                    push_beam_segment(out, a + half, b + half * 2.0, normal, 0.008, steel);
                    push_beam_segment(out, b + half, a + half * 2.0, normal, 0.008, steel);
                }
                if matches!(style, FieldWall::BarbedWire | FieldWall::PrisonWire) {
                    let rail = center + Vec3::Y * (top + 0.11);
                    push_beam_segment(out, rail, rail + along * length, normal, 0.007, steel);
                    push_beam_segment(out, center + Vec3::Y * top, rail, normal, 0.012, steel);
                    if alone {
                        push_beam_segment(
                            out,
                            end + Vec3::Y * top,
                            rail + along * length,
                            normal,
                            0.012,
                            steel,
                        );
                    }
                    for t in [0.23, 0.63, 0.95] {
                        let point = rail + along * (length * t);
                        let barb = along * 0.037 + Vec3::Y * 0.043;
                        push_beam_segment(out, point - barb, point + barb, normal, 0.010, steel);
                    }
                }
            }
        }
    }
}

fn push_kremlin_post_3d(
    world: &mut World3DRenderer,
    device: &wgpu::Device,
    out: &mut Vec<(VoxelMeshKey, VoxelInstanceGpu)>,
    center: Vec3,
    tint_alpha: [f32; 4],
) -> bool {
    let Some((limbs, _, _)) = world.custom_vxl_limbs_at_frame_async(device, "CAKRMW", 0) else {
        return false;
    };
    let anchor = Mat4::from_translation(center) * vxl_to_world_basis();
    out.extend(limbs.into_iter().enumerate().map(|(index, local)| (
        VoxelMeshKey::new("CAKRMW", 0, 0, index),
        VoxelInstanceGpu {
            model: (anchor * local).to_cols_array_2d(),
            tint_alpha,
            remap_and_pal: [0, VXL_WEATHERED_MASONRY],
            slice_params: [1.0, 0.0, 1.0, 0.0],
        },
    )));
    true
}

/// Half-submerged lurking state for amphibious/stealth sea units (`SUB`, `BSUB`, `SQD`)
/// while cloaked or transitioning in water; surfaces completely once detected or uncloaked.
fn naval_stealth_submerge_frac(
    cloak_state: i32,
    cloak_depth: i32,
    cloaking_stages: i32,
    is_allied: bool,
    detects_cloak: bool,
) -> (f32, bool) {
    if !is_allied && detects_cloak {
        return (0.0, false);
    }
    match cloak_state {
        2 => (0.48, true),
        1 | 3 => {
            let frac = (cloak_depth as f32 / (cloaking_stages.max(1) as f32)).clamp(0.0, 1.0);
            (0.48 * frac, frac > 0.05)
        }
        _ => (0.0, false),
    }
}

/// World-space cargo indicators belong only to transports. The occupied
/// facade and low sandbags are drawn with the building's own VXL transform.
fn push_transport_cargo_3d(
    solid_verts: &mut Vec<FxVertex3D>,
    add_verts: &mut Vec<FxVertex3D>,
    wmin: Vec3,
    wmax: Vec3,
    ground_y: f32,
    house_rgb: [f32; 3],
    occ_cur: u16,
) {
    let cx = (wmin.x + wmax.x) * 0.5;
    let cz = (wmin.z + wmax.z) * 0.5;
    let top_y = wmax.y.max(ground_y + 0.45);
    // Transport roof cargo rack + glowing house-tinted passenger pips
    let slots = occ_cur.min(6) as usize;
    let step = 0.12_f32;
    let span = (slots as f32 - 1.0) * step;
    let rack_y = top_y + 0.05;
    for i in 0..slots {
        let ox = cx + i as f32 * step - span * 0.5;
        let pmin = Vec3::new(ox - 0.04, rack_y, cz - 0.05);
        let pmax = Vec3::new(ox + 0.04, rack_y + 0.07, cz + 0.05);
        push_box_prism_3d(solid_verts, pmin, pmax, [0.16, 0.20, 0.24, 0.96]);
        push_box_prism_3d(
            add_verts,
            pmin + Vec3::new(0.01, 0.04, 0.01),
            pmax + Vec3::new(-0.01, 0.02, -0.01),
            [house_rgb[0].max(0.35), house_rgb[1].max(0.65), house_rgb[2].max(0.45), 0.90],
        );
    }
}

fn occupied_facade(id: &str, occupants: u16, damaged: bool, building: bool) -> Option<String> {
    (building && occupants > 0 && !damaged && id.starts_with("CA"))
        .then(|| format!("{id}_GARRISON"))
}

// Resolve both the clothing sample and the personal GLB before rig
// fallback. The actual rules type still owns commands and team colour.
fn infantry_viewmodel_actor(id: &str) -> &str {
    match id {
        "ENGI" | "ENGINEER" | "SENGINEER" => "YENGINEER",
        _ => id,
    }
}

fn infantry_rig(id: &str) -> &str {
    let id = infantry_viewmodel_actor(id);
    match id {
        "ROCK" | "JJET" => "JUMPJET",
        "SEAL" | "CCOMAND" => "GHOST",
        "PTROOP" => "YURI",
        "CIVAN" => "IVAN",
        "BRUT" => "BRUTE",
        "PENTGEN" | "CLNT" | "CIVB" | "CIVC" | "CIVA" | "VLADIMIR" | "CTECH" => "SSRV",
        "WWLF" => "MUMY",
        "STLN" => "E2",
        "ARND" => "E1",
        "WEEDGUY" => "DESO",
        _ => id,
    }
}

fn voxel_limb_local_bounds_max_y(final_mat: Mat4, limb: &crate::assets::vxl_file::VxlLimb) -> f32 {
    let dx = limb.bounds[3] - limb.bounds[0];
    let dy = limb.bounds[4] - limb.bounds[1];
    let dz = limb.bounds[5] - limb.bounds[2];
    let mut max_y = f32::NEG_INFINITY;
    for x in [0.0, dx] {
        for y in [0.0, dy] {
            for z in [0.0, dz] {
                let p = final_mat.transform_point3(Vec3::new(x, y, z));
                max_y = max_y.max(p.y);
            }
        }
    }
    max_y
}

fn world_voxel_limb_pose(
    part: &VoxelPart,
    limb_idx: usize,
    frame: u32,
    siege_chopper_rotor_phase: Option<f32>,
) -> Mat4 {
    let limbs = &part.vxl().limbs;
    let limb = &limbs[limb_idx];
    let root_scale = limbs[0].scale;
    let local = |frame| {
        limb_local_transform_with_scale(limb, frame, part.hva(), limb_idx, root_scale)
    };
    let spin = siege_chopper_rotor_phase.and_then(|phase| {
        // Retail SCHP.HVA advances CYLINDER19 about -Z and CYLINDER57 about
        // +Y by 30 and 90 degrees respectively. DUMMY01 is the stationary hull.
        match limb.name.as_str() {
            "CYLINDER19" => Some(Mat4::from_rotation_z(-phase)),
            "CYLINDER57" => Some(Mat4::from_rotation_y(3.0 * phase)),
            _ => None,
        }
    });
    let Some(spin) = spin else {
        return local(frame);
    };

    // Mesh vertices start at the section bounds' minimum. The shaft is at
    // the HVA section origin, whose translation uses limb zero's scale
    // (native 0x005F823E). Spin in that section space before placing it.
    let corner = Vec3::from_slice(&limb.bounds[..3]);
    local(0) * Mat4::from_translation(-corner) * spin * Mat4::from_translation(corner)
}

/// Ensure `state.renderer.world_3d_renderer` exists and its GPU shader pipelines
/// are compiled (using the disk `PipelineCache` when supported).
pub(crate) fn ensure_world_3d_renderer(state: &mut AppState) {
    if state.renderer.world_3d_renderer.is_some() {
        return;
    }
    let surface_format = state.renderer.gpu.surface_format;
    let mut renderer = World3DRenderer::new(
        &state.renderer.gpu.device,
        surface_format,
        &state.renderer.batch_renderer,
    );
    renderer.set_custom_assets_root(
        state
            .platform
            .game_config
            .as_ref()
            .and_then(|cfg| cfg.paths.assets_3d_dir.clone()),
    );
    state.renderer.world_3d_renderer = Some(renderer);
}

/// Pre-initialize the 3D renderer, compile WGSL pipelines, build the 3D terrain
/// heightmap mesh, load calibration data, and warm initial map 3D VXL meshes
/// during match entry so toggling into 3D/FPS mode never stalls mid-game.
pub(crate) fn prewarm_3d_scene_for_match(state: &mut AppState) {
    let t0 = std::time::Instant::now();
    ensure_world_3d_renderer(state);
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        world_3d.begin_3d_frame();
        world_3d.drain_overview_poses(&state.renderer.gpu.device);
    }
    let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() else {
        return;
    };
    world_3d.release_map_gpu_resources(&state.renderer.gpu.device);
    world_3d.poll_unit_calibrations(wall_clock_secs());

    let device = &state.renderer.gpu.device;
    let sim_pres = state.match_state.sim_runtime.presentation();
    let live_terrain = sim_pres.and_then(|rt| rt.view().resolved_terrain());
    let lighting_grid = state.match_state.match_presentation.lighting.grid();

    if let (Some(grid), Some(tile_atlas)) = (
        state.match_state.match_presentation.terrain_grid.as_ref(),
        state.match_state.match_presentation.tile_atlas.as_ref(),
    ) {
        world_3d.ensure_terrain_mesh(
            device,
            grid,
            live_terrain,
            Some(lighting_grid),
            tile_atlas,
        );
    }

    let mut warmed_types: HashSet<String> = HashSet::new();
    let mut warmed_trees: HashSet<String> = HashSet::new();
    let mut warmed_meshes = 0usize;
    let queue = &state.renderer.gpu.queue;
    let batch_renderer = &state.renderer.batch_renderer;
    let is_snow_theater = state
        .match_state
        .match_presentation
        .theater_name
        .eq_ignore_ascii_case("SNOW");
    if let (Some(rt), Some(frame)) = (sim_pres, state.match_state.sim_runtime.frame()) {
        let rules = &rt.resources.rules;
        let interner = rt.simulation.interner();
        let unit_atlas = state.match_state.match_presentation.unit_atlas.as_ref();
        for entity in frame.objects() {
            if !entity.is_object_alive() || entity.in_limbo() {
                continue;
            }
            let raw_type = interner.resolve(entity.type_ref());
            let upper = raw_type.to_ascii_uppercase();
            if !warmed_types.insert(upper.clone()) {
                continue;
            }
            let cat = entity.category();
            let structure = cat == EntityCategory::Structure;
            if rules.object(raw_type).is_some_and(|o| o.invisible || (structure && o.invisible_in_game)) {
                continue;
            }
            if world_3d.prewarm_vram_budget_reached() {
                continue;
            }
            if cat == EntityCategory::Infantry {
                if let Some((pose_key, sample)) = world_3d.infantry_pose_frame(&upper, 0, 0, 1, 0, 0) {
                    if world_3d.custom_vxl_limbs_at_frame(device, &pose_key, sample).is_some() {
                        warmed_meshes += 1;
                    }
                } else if world_3d.custom_vxl_limbs_at_frame(device, &upper, 0).is_some() {
                    warmed_meshes += 1;
                }
            } else {
                if world_3d
                    .custom_glb_max_y(device, queue, batch_renderer, &upper)
                    .is_some()
                {
                    warmed_meshes += 1;
                    // The building draw path selects exactly one replacement.
                    // Skip lower-priority fallbacks and their disk/GPU work.
                    if structure { continue; }
                }
                if structure
                    && world_3d
                        .custom_split_building_parts(device, &upper, 0)
                        .is_some()
                {
                    warmed_meshes += 1;
                    continue;
                }
                if world_3d.custom_vxl_limbs_at_frame(device, &upper, 0).is_some() {
                    warmed_meshes += 1;
                    if structure { continue; }
                }
                if let Some(atlas) = unit_atlas {
                    let voxel_id = voxel_image_id(raw_type, Some(rules));
                    let (part_model_id, model_opt) = if let Some(m) = atlas.model(raw_type) {
                        (raw_type, Some(m))
                    } else {
                        (voxel_id.as_str(), atlas.model(&voxel_id))
                    };
                    if let Some(model) = model_opt {
                        if let Some(body) = model.body() {
                            for (limb_idx, limb) in body.vxl().limbs.iter().enumerate() {
                                let key = VoxelMeshKey::new(part_model_id, 0, 0, limb_idx);
                                if world_3d.ensure_voxel_limb_mesh(device, key, limb) {
                                    warmed_meshes += 1;
                                }
                            }
                        }
                        let obj_t = rules.object(raw_type);
                        let t_idx = object_voxel_turret_index(obj_t, entity.current_turret_index());
                        let (tur_part, bar_part) = model.gun_parts(t_idx);
                        if let Some(tur) = tur_part {
                            for (limb_idx, limb) in tur.vxl().limbs.iter().enumerate() {
                                let key = VoxelMeshKey::new(part_model_id, 1, t_idx, limb_idx);
                                if world_3d.ensure_voxel_limb_mesh(device, key, limb) {
                                    warmed_meshes += 1;
                                }
                            }
                        }
                        if let Some(bar) = bar_part {
                            for (limb_idx, limb) in bar.vxl().limbs.iter().enumerate() {
                                let key = VoxelMeshKey::new(part_model_id, 2, t_idx, limb_idx);
                                if world_3d.ensure_voxel_limb_mesh(device, key, limb) {
                                    warmed_meshes += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Pre-warm unique map terrain tree models (numbered snow/temperate VXLs)
        // so switching into 3D never stalls loading 10-25 tree models from disk.
        for obj in rt.simulation.terrain_objects().objects().values() {
            if !obj.is_live() || world_3d.prewarm_vram_budget_reached() {
                continue;
            }
            let upper_id = interner.resolve(obj.type_ref()).to_ascii_uppercase();
            if !warmed_trees.insert(upper_id.clone()) {
                continue;
            }
            let snow_upper = is_snow_theater.then(|| format!("{upper_id}_SNO"));
            for k in [snow_upper.as_deref(), Some(upper_id.as_str())]
                .into_iter()
                .flatten()
            {
                if world_3d.custom_vxl_limbs_at_frame(device, k, 0).is_some() {
                    warmed_meshes += 1;
                    break;
                }
            }
        }
        // Pre-warm the heavy 3D parachute canopy GLB during the loading screen so
        // the first mid-match AI paradrop never causes a ~150 ms main-thread stall.
        if !world_3d.prewarm_vram_budget_reached()
            && world_3d
                .custom_glb_max_y(device, queue, batch_renderer, "PARACH")
                .is_some()
        {
            warmed_meshes += 1;
        }
        // Asynchronously background-stream core faction building VXLs after match load
        // (0 ms added to load screen, 0 ms main-thread stall when AIs start constructing bases).
        if !world_3d.prewarm_vram_budget_reached() {
            const CORE_FACTION_BUILDINGS: &[&str] = &[
                "GACNST", "GAPOWR", "GAREFN", "GAPILE", "GAWEAP", "AMRADR", "GATECH",
                "GAPILL", "NASAM", "GAWALL",
                "NACNST", "NAPOWR", "NAREFN", "NAHAND", "NAWEAP", "NARADR", "NATECH",
                "NATBNK", "NAWALL",
                "YACNST", "YAPOWR", "YAREFN", "YABRCK", "YAWEAP", "YATECH", "YAGGUN",
            ];
            for id in CORE_FACTION_BUILDINGS {
                world_3d.request_static_vxl_async(id);
            }
        }
    }
    world_3d.begin_3d_frame();
    let static_vxl_mb = world_3d.static_vxl_vram_bytes() as f64 / (1024.0 * 1024.0);
    // Pre-allocate the FPS 2D PiP offscreen render target so first FPS toggle has zero GPU alloc stall.
    let rw = state.render_width().max(1);
    let rh = state.render_height().max(1);
    let pip = crate::app::renderer_state::FpsPip2dTarget::ensure(
        &mut state.renderer.fps_pip_2d_target,
        &state.renderer.gpu,
        &state.renderer.batch_renderer,
        rw,
        rh,
    );
    pip.invalidate();
    log::info!(
        "Pre-warmed 3D scene for match in {:.1} ms ({} unit/building types, {} tree types, {} meshes, static_vxl={:.1} MiB)",
        t0.elapsed().as_secs_f64() * 1000.0,
        warmed_types.len(),
        warmed_trees.len(),
        warmed_meshes,
        static_vxl_mb,
    );
}

/// Render the full 3D tactical viewport (terrain heightmap, 3D voxels, and SHP billboards).
pub(super) fn render_3d_tactical_pass(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    world_depth: &wgpu::TextureView,
    viewport_rect: [u32; 4],
    data: &DrawPassData<'_>,
) {
    camera_3d::step_held_keys(state, wall_clock_secs());

    let nearby_hp = state.persistence.options_profile.pilot.nearby_hp != 0;
    let sandbox_full_visibility = state.match_state.sandbox_full_visibility;
    let local_owner_name = crate::app::input::commands::preferred_local_owner_name(state);

    let surface_format = state.renderer.gpu.surface_format;
    if state.renderer.world_3d_renderer.is_none() {
        let mut renderer = World3DRenderer::new(
            &state.renderer.gpu.device,
            surface_format,
            &state.renderer.batch_renderer,
        );
        renderer.set_custom_assets_root(
            state
                .platform
                .game_config
                .as_ref()
                .and_then(|cfg| cfg.paths.assets_3d_dir.clone()),
        );
        state.renderer.world_3d_renderer = Some(renderer);
    }
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        world_3d.begin_3d_frame();
        world_3d.drain_overview_poses(&state.renderer.gpu.device);
    }

    let armed_building_upper = state
        .armed_building_type()
        .map(|id| id.to_ascii_uppercase());
    let drag_rect_opt = state.match_state.input.selection_state.drag_rect();
    let fps_unit_id = state.match_state.input.camera_3d.fps_unit_id;
    let fps_view_unit_id = fps_unit_id.map(|uid| {
        if let Some(frame) = state.match_state.sim_runtime.frame()
            && frame.object(uid).is_some_and(|e| e.in_limbo())
        {
            frame
                .fps_parasite_host(uid)
                .or_else(|| frame.fps_embarked_host(uid).map(|(hid, _)| hid))
                .unwrap_or(uid)
        } else {
            uid
        }
    });
    let now_secs = wall_clock_secs();
    let fps_unit_state_now = fps_unit_id.and_then(|uid| {
        let rt = state.match_state.sim_runtime.presentation()?;
        let ent = state.match_state.sim_runtime.frame()?.object(uid)?;
        let human = rt.simulation.house_is_human_player(ent.owner());
        let vet = ent.veterancy.rank_kind();
        let promo_sound = match vet {
            crate::sim::combat::veterancy::VeterancyRank::Elite => rt
                .resources
                .rules
                .general
                .upgrade_elite_sound
                .clone()
                .or_else(|| Some("UpgradeElite".to_string())),
            crate::sim::combat::veterancy::VeterancyRank::Veteran => rt
                .resources
                .rules
                .general
                .upgrade_veteran_sound
                .clone()
                .or_else(|| Some("UpgradeVeteran".to_string())),
            crate::sim::combat::veterancy::VeterancyRank::Rookie => None,
        };
        Some((uid, ent.health.current(), vet, human, promo_sound))
    });
    let mut fps_promoted_audio: Option<(bool, Option<String>)> = None;
    {
        let cam = &mut state.match_state.input.camera_3d;
        let mut last_dmg_seq = cam.fps_last_seen_damage_seq;
        let mut max_dmg_seq = last_dmg_seq;
        if let Some(rt) = state.match_state.sim_runtime.presentation() {
            let sim_dmg_seq = rt.simulation.fps_damage_taken_seq();
            if last_dmg_seq > sim_dmg_seq {
                last_dmg_seq = 0;
                max_dmg_seq = 0;
            }
            for ev in rt.simulation.fps_damage_taken_events() {
                if ev.seq > last_dmg_seq {
                    max_dmg_seq = max_dmg_seq.max(ev.seq);
                    cam.fps_damage_flash_until_secs = now_secs + 0.24;
                    if let Some([ax, _ay, az]) = ev.attacker_pos {
                        let dir = Vec3::new(ax - cam.target_cell[0], 0.0, az - cam.target_cell[1])
                            .normalize_or_zero();
                        if dir.length_squared() > 1e-4 {
                            cam.fps_damage_indicators.push((dir, now_secs + 1.15, ev.damage));
                        }
                    }
                }
            }
        }
        cam.fps_last_seen_damage_seq = max_dmg_seq;
        cam.fps_damage_indicators
            .retain(|&(_, expires, _)| expires > now_secs);
        let fps_unit_hp_now = fps_unit_state_now.as_ref().map(|(u, hp, _, _, _)| (*u, *hp));
        match (fps_unit_hp_now, cam.fps_prev_hp_unit) {
            (Some((uid, hp)), Some((prev_uid, prev_hp))) if uid == prev_uid && hp < prev_hp => {
                if cam.fps_damage_flash_until_secs < now_secs + 0.05 {
                    cam.fps_damage_flash_until_secs = now_secs + 0.24;
                }
            }
            _ => {}
        }
        cam.fps_prev_hp_unit = fps_unit_hp_now;
        let fps_unit_vet_now = fps_unit_state_now.as_ref().map(|(u, _, v, _, _)| (*u, *v));
        let rank_tier = |r: crate::sim::combat::veterancy::VeterancyRank| -> u8 {
            match r {
                crate::sim::combat::veterancy::VeterancyRank::Rookie => 0,
                crate::sim::combat::veterancy::VeterancyRank::Veteran => 1,
                crate::sim::combat::veterancy::VeterancyRank::Elite => 2,
            }
        };
        if let (Some((uid, cur_rank)), Some((prev_uid, prev_rank))) =
            (fps_unit_vet_now, cam.fps_prev_vet_rank)
            && uid == prev_uid
            && rank_tier(cur_rank) > rank_tier(prev_rank)
        {
            cam.fps_promote_banner = Some((cur_rank, now_secs + 3.2));
            let (_, _, _, human, ref promo_sound) =
                *fps_unit_state_now.as_ref().expect("present");
            fps_promoted_audio = Some((human, promo_sound.clone()));
        }
        cam.fps_prev_vet_rank = fps_unit_vet_now;
        if let Some((_, exp)) = cam.fps_promote_banner
            && exp <= now_secs
        {
            cam.fps_promote_banner = None;
        }
    }
    if let Some((owner_is_human, promo_sound)) = fps_promoted_audio {
        if let Some(sound_name) = promo_sound
            && !sound_name.is_empty()
        {
            let sound_id = state.rules().map_or_else(
                || crate::rules::ruleset::SoundName::Unlisted(sound_name.as_str().into()),
                |r| r.sound_name(&sound_name),
            );
            state.match_state.match_audio.sound_events.push(
                crate::audio::events::GameSoundEvent::VocAt {
                    sound_id,
                    source: None,
                },
            );
        }
        if !owner_is_human {
            state.match_state.match_audio.sound_events.push(
                crate::audio::events::GameSoundEvent::Eva {
                    event: "EVA_UnitPromoted".to_string(),
                    type_override: None,
                },
            );
        }
    }

    let (live_bullets, new_impacts, max_impact_seq) = {
        let mut live = Vec::new();
        let mut impacts = Vec::new();
        let mut last_seq = state.match_state.input.camera_3d.fps_last_seen_impact_seq;
        let mut max_seq = last_seq;
        if let Some(rt) = state.match_state.sim_runtime.presentation() {
            let sim_seq = rt.simulation.fps_impact_seq();
            if last_seq > sim_seq {
                last_seq = 0;
                max_seq = 0;
            }
            for b in rt.simulation.fps_bullets() {
                // Only genuine beam / electric / prism / laser weapons keep the
                // screen-space beam-streak treatment. Missiles, flak, bombs and
                // ordinary bullets are drawn as real 3D projectiles in the
                // tactical pass instead of a flat line back to the muzzle.
                if b.is_sonic || b.is_mind_control(&rt.resources.rules) || b.melee_kind.is_some() || !(b.is_beam || b.is_electric || b.is_prism)
                    || b.projectile_name.eq_ignore_ascii_case("Sonic") {
                    continue;
                }
                let pos = Vec3::from_array(b.pos);
                let start = Vec3::from_array(b.start_pos);
                let seg = Vec3::from_array(b.vel) * 0.42;
                let tail = if pos.distance_squared(start) <= seg.length_squared() {
                    start
                } else {
                    pos - seg
                };
                if !rt.simulation.network_crew_active() {
                    // In multiplayer the synchronized impact emits the beam
                    // after both endpoints pass the viewer's fog checks.
                    live.push((tail, pos, b.color));
                }
            }
            for ev in rt.simulation.fps_impact_events() {
                if ev.seq > last_seq {
                    max_seq = max_seq.max(ev.seq);
                    let extra_sound = if ev.killed
                        && let Some(tid) = ev.target_id
                        && let Some(ent) = state.match_state.sim_runtime.frame().and_then(|f| f.object(tid))
                    {
                        let raw = rt.simulation.interner().resolve(ent.type_ref());
                        rt.resources
                            .rules
                            .object(raw)
                            .and_then(|o| o.die_sounds.first())
                            .cloned()
                    } else if ev.is_explosive {
                        Some("Explosion".to_string())
                    } else {
                        None
                    };
                    impacts.push((*ev, extra_sound));
                }
            }
        }
        (live, impacts, max_seq)
    };
    state.match_state.input.camera_3d.fps_last_seen_impact_seq = max_impact_seq;
    state
        .match_state
        .input
        .camera_3d
        .fps_damage_popups
        .retain(|&(_, _, _, born)| now_secs - born <= 0.95);
    state
        .match_state
        .input
        .camera_3d
        .fps_kill_feed
        .retain(|entry| now_secs - entry.born <= 2.60);

    let impact_owner = crate::app::input::commands::preferred_local_owner(state);
    let directly_controlled = crate::app::input::control_modes::play_mode(state).controls_unit();
    let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() else {
        return;
    };
    world_3d.vfx.set_live_fps_bullets(live_bullets);
    let fps_unit_vfx_kind = unit_weapon_fx(&state.match_state.input.camera_3d.fps_unit_type_upper);
    for (from, to, color, is_beam) in state
        .match_state
        .input
        .camera_3d
        .fps_pending_tracers
        .drain(..)
    {
        if is_beam {
            world_3d.vfx.spawn_fps_shot(from, to, color, true);
        } else {
            world_3d
                .vfx
                .spawn_weapon_shot_vfx(from, to, fps_unit_vfx_kind, color);
        }
    }
    let pending_fire_events: Vec<crate::app::presentation::state::PendingFireEvent3d> = state
        .match_state
        .match_presentation
        .pending_fire_events_3d
        .drain(..)
        .collect();
    let mut fps_hit_this_frame: HashSet<u64> = HashSet::new();
    let impact_fog_on = state.match_state.input.camera_3d.fog_enabled
        && !state.match_state.sandbox_full_visibility;
    let impact_fog_visible = |sim_runtime: &crate::app::match_runtime::sim_host::SimHost, world_p: Vec3| -> bool {
        if !impact_fog_on {
            return true;
        }
        let Some(rt) = sim_runtime.presentation() else {
            return true;
        };
        let sim = &rt.simulation;
        let viewer = impact_owner
            .as_deref()
            .and_then(|owner| sim.interner().get(owner))
            .or_else(|| sim.session().current_house());
        let Some(v) = viewer else {
            return true;
        };
        let rx = world_p.x.floor().max(0.0) as u16;
        let ry = world_p.z.floor().max(0.0) as u16;
        crate::app::presentation::instances::cell_shows_objects(
            v,
            sim.fog(),
            rx,
            ry,
            sim.session().game_options().fog_of_war,
        )
    };
    let network = state.match_state.session_mode().is_network();
    let fps_mode_active = state.match_state.input.camera_3d.fps_active && !network;
    // Delay geometry until the firing animation has supplied this frame's ports.
    let mut pilot_impacts = Vec::new();
    let pilot = fps_unit_id.filter(|id| {
        let cam = &state.match_state.input.camera_3d;
        cam.fps_active && !cam.fps_third_person && cam.fps_garrison_host_id.is_none()
            && Some(*id) == fps_view_unit_id
    });
/// Classify the terrain/water surface under world position `pos` for physical projectile impact VFX
/// (water geyser + wave rings, golden desert/beach sand plume, dirt/grass clods, snow spray, concrete dust).
fn classify_surface_impact(
    terrain: Option<&crate::map::resolved_terrain::ResolvedTerrainGrid>,
    theater_name: &str,
    pos: Vec3,
) -> crate::render::world_3d_fx::SurfaceImpactKind {
    use crate::render::world_3d_fx::SurfaceImpactKind;
    use crate::rules::terrain_rules::LandType;
    let theater_up = theater_name.to_ascii_uppercase();
    let is_snow = theater_up.contains("SNOW");
    let is_desert = theater_up.contains("DESERT");
    let is_urban = theater_up.contains("URBAN");
    if let Some(rt) = terrain {
        let rx = pos.x.floor().max(0.0) as u16;
        let ry = pos.z.floor().max(0.0) as u16;
        if let Some(cell) = rt.cell(rx, ry) {
            let water_y = f32::from(cell.level as i8) * ELEVATION_TO_WORLD;
            let on_high_bridge = cell.high_bridge_deck_level().is_some() && pos.y > water_y + 0.55;
            if on_high_bridge {
                return SurfaceImpactKind::Concrete;
            }
            if cell.land_type == LandType::Water as u8 {
                return SurfaceImpactKind::Water;
            }
            if cell.land_type == LandType::Beach as u8 {
                return if is_snow { SurfaceImpactKind::Snow } else { SurfaceImpactKind::Sand };
            }
            if cell.land_type == LandType::Road as u8
                || cell.land_type == LandType::Railroad as u8
                || cell.land_type == LandType::Rock as u8
                || cell.land_type == LandType::Wall as u8
                || cell.has_bridge_deck
            {
                return SurfaceImpactKind::Concrete;
            }
            // Buildable concrete slabs / plazas / piers / airport aprons use `LandType::Clear` in RA2!
            // Detect neutral grey pavement/concrete directly from the resolved tile radar RGB so
            // shells hitting concrete slabs kick up grey stone dust instead of yellow/brown dirt.
            let r = (u16::from(cell.radar_left[0]) + u16::from(cell.radar_right[0])) / 2;
            let g = (u16::from(cell.radar_left[1]) + u16::from(cell.radar_right[1])) / 2;
            let b = (u16::from(cell.radar_left[2]) + u16::from(cell.radar_right[2])) / 2;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let sat = max_c - min_c;
            let luma = (r * 3 + g * 6 + b) / 10;
            if !is_snow && sat <= 24 && (56..=212).contains(&luma) {
                return SurfaceImpactKind::Concrete;
            }
            if !is_snow && !is_desert && r >= 148 && g >= 122 && b <= 112 && r.saturating_sub(b) >= 34 {
                return SurfaceImpactKind::Sand;
            }
            if is_snow && luma >= 175 {
                return SurfaceImpactKind::Snow;
            }
        }
    }
    if is_snow {
        SurfaceImpactKind::Snow
    } else if is_desert {
        SurfaceImpactKind::Sand
    } else if is_urban {
        SurfaceImpactKind::Concrete
    } else {
        SurfaceImpactKind::Dirt
    }
}

    for (ev, extra_sound) in new_impacts {
        let from = Vec3::from_array(ev.start_pos);
        let to = Vec3::from_array(ev.hit_pos);
        let to_visible = impact_fog_visible(&state.match_state.sim_runtime, to) || fps_mode_active;
        if network && !to_visible {
            continue;
        }
        let from_visible = (!network && to_visible) || impact_fog_visible(&state.match_state.sim_runtime, from);
        // Psychic Jab is also purple. Only the Magnetron has a separately
        // rendered held beam; never suppress gunner fire by its RGB value.
        let is_magnet_impact = ev.is_beam && ev.gunner.is_none()
            && ev.shooter_id.is_some_and(|id| {
                let frame = state.match_state.sim_runtime.frame();
                let rt = state.match_state.sim_runtime.presentation();
                frame.zip(rt).is_some_and(|(frame, rt)| {
                    frame.object(id).is_some_and(|entity| {
                        rt.simulation.interner().resolve(entity.type_ref()).eq_ignore_ascii_case("TELE")
                    })
                })
            });
        let impact_kind = ev.passenger.and_then(|rider| {
            state.match_state.sim_runtime.presentation().map(|rt| {
                unit_weapon_fx(rt.simulation.interner().resolve(rider.infantry_type))
            })
        }).or_else(|| ev.gunner.map(gunner_fx)).unwrap_or(fps_unit_vfx_kind);
        let socketed = ev.launch_port.is_some()
            && (ev.passenger.is_some() || ev.gunner.is_some() || (pilot.is_some() && ev.shooter_id == pilot));
        if ev.contact_only || ev.secondary_hit {
            // Contact animation and damage feedback only.
        } else if ev.sonic && from_visible {
            world_3d.vfx.spawn_weapon_shot_vfx(from, to, WeaponVfxKind::Sonic, [0.5,0.9,1.0]);
        } else if ev.missile && to_visible {
            world_3d.vfx.spawn_weapon_impact_vfx(to, WeaponVfxKind::Rocket, ev.color, ev.killed);
            let live_t = state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|rt| rt.simulation.resolved_terrain());
            let surf = classify_surface_impact(
                live_t,
                &state.match_state.match_presentation.theater_name,
                to,
            );
            let surf_y = sample_terrain_world_y(live_t, to.x, to.z);
            if (to.y - surf_y).abs() <= 1.35 || ev.target_id.is_none() {
                world_3d.vfx.spawn_surface_impact_vfx(
                    Vec3::new(to.x, surf_y.max(to.y.min(surf_y + 0.12)), to.z),
                    surf,
                    if ev.killed { 1.30 } else { 0.95 },
                    live_t,
                );
            }
        } else if ev.is_beam && !is_magnet_impact && from_visible {
            let beam_kind = if ev.is_electric {
                WeaponVfxKind::Tesla
            } else if matches!(
                impact_kind,
                WeaponVfxKind::Prism
                    | WeaponVfxKind::Mirage
                    | WeaponVfxKind::Radiation
                    | WeaponVfxKind::Chrono
                    | WeaponVfxKind::Sonic
            ) {
                impact_kind
            } else {
                WeaponVfxKind::Prism
            };
            if socketed {
                pilot_impacts.push((ev, Some(beam_kind)));
            } else {
                world_3d.vfx.spawn_weapon_shot_vfx(from, to, beam_kind, ev.color);
            }
        } else if to_visible {
            if socketed
                && from_visible && !ev.is_beam && !ev.sonic && !ev.missile
            {
                pilot_impacts.push((ev, None));
            }
            let live_t_impact = state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|rt| rt.simulation.resolved_terrain());
            let impact_surf = if ev.is_explosive {
                Some(classify_surface_impact(
                    live_t_impact,
                    &state.match_state.match_presentation.theater_name,
                    to,
                ))
            } else {
                None
            };
            let hits_open_water = ev.is_explosive
                && ev.target_id.is_none()
                && impact_surf == Some(crate::render::world_3d_fx::SurfaceImpactKind::Water);
            if ev.is_explosive {
                // Shells splashing into empty open water produce clean 3D water geysers & ripples
                // without an orange land-explosion fireball inside the water column.
                if !hits_open_water {
                    let imp_kind = match impact_kind {
                        WeaponVfxKind::Rocket
                        | WeaponVfxKind::Flak
                        | WeaponVfxKind::Prism
                        | WeaponVfxKind::Tesla
                        | WeaponVfxKind::Mirage
                        | WeaponVfxKind::Radiation
                        | WeaponVfxKind::Chrono
                        | WeaponVfxKind::Sonic
                        | WeaponVfxKind::Torpedo
                        | WeaponVfxKind::Chaos => impact_kind,
                        _ => WeaponVfxKind::TankCannon,
                    };
                    world_3d
                        .vfx
                        .spawn_weapon_impact_vfx(to, imp_kind, ev.color, ev.killed);
                }
            } else {
                world_3d
                    .vfx
                    .spawn_weapon_impact_vfx(to, impact_kind, ev.color, ev.killed);
            }
            // Physical explosive shell/cannon/bomb-to-surface interaction: ONLY explosive ordnance
            // (not small-arms bullets!) kicks up sand plumes, dirt/grass clods, concrete dust & water waves.
            if let Some(surf) = impact_surf {
                let surf_y = sample_terrain_world_y(live_t_impact, to.x, to.z);
                if (to.y - surf_y).abs() <= 1.25 || ev.target_id.is_none() {
                    let surf_pos = Vec3::new(to.x, surf_y.max(to.y.min(surf_y + 0.12)), to.z);
                    let power = if ev.killed { 1.35 } else { 1.0 };
                    world_3d.vfx.spawn_surface_impact_vfx(surf_pos, surf, power, live_t_impact);
                }
            }
        }
        let own_hit = !network || (fps_unit_id.is_some() && ev.shooter_id == fps_unit_id);
        if ev.hit_enemy && own_hit {
            if let Some(tid) = ev.target_id {
                fps_hit_this_frame.insert(tid);
                if to_visible {
                    world_3d.vfx.mark_entity_hit(tid, now_secs + 0.24);
                    world_3d.vfx.mark_entity_attacked(tid, now_secs + 4.5);
                    world_3d.vfx.mark_player_target(tid, now_secs);
                }
            }
            let mut kill_reward: Option<(String, i32)> = None;
            if ev.killed {
                let mut cost = ev.target_value;
                let mut raw_up = String::new();
                let mut cat_kind = ev.target_kind;
                if let Some(tid) = ev.target_id
                    && let Some(ent) = state.match_state.sim_runtime.frame().and_then(|f| f.object(tid))
                    && let Some(rt) = state.match_state.sim_runtime.presentation()
                {
                    let raw = rt.simulation.interner().resolve(ent.type_ref());
                    raw_up = raw.to_ascii_uppercase();
                    if cost <= 0 {
                        cost = rt.resources.rules.object(raw).map_or(0, |o| o.cost);
                    }
                    if cat_kind == 0 {
                        cat_kind = match ent.category() {
                            crate::map::entities::EntityCategory::Infantry => 1,
                            crate::map::entities::EntityCategory::Structure => 2,
                            crate::map::entities::EntityCategory::Unit
                            | crate::map::entities::EntityCategory::Aircraft => 3,
                        };
                    }
                }
                let pts = if cost > 0 { (cost / 10).max(1) } else { 10 };
                let prefix = match cat_kind {
                    2 => "BUILDING DESTROYED",
                    1 => "ENEMY KILLED",
                    3 => "VEHICLE DESTROYED",
                    _ => "ENEMY KILLED",
                };
                let lbl = if raw_up.is_empty() {
                    prefix.to_string()
                } else {
                    format!("{prefix} {raw_up}")
                };
                kill_reward = Some((lbl, pts));
            }
            let cam = &mut state.match_state.input.camera_3d;
            // A simultaneous, nonlethal splash must not erase the kill confirmation.
            if ev.killed || (ev.damage_dealt > 0
                && (!cam.fps_hit_was_kill || cam.fps_hitmarker_until_secs <= now_secs))
            {
                cam.fps_hitmarker_until_secs = now_secs + if ev.killed { 0.28 } else { 0.16 };
                cam.fps_hit_was_kill = ev.killed;
                cam.fps_last_hit_damage = ev.damage_dealt;
            }
            if ev.damage_dealt > 0 && cam.damage_popups_enabled && to_visible {
                cam.fps_damage_popups
                    .push((to + Vec3::Y * 0.60, ev.damage_dealt, ev.killed, now_secs));
            }
            if let Some((lbl, pts)) = kill_reward {
                cam.fps_total_score = cam.fps_total_score.saturating_add(pts);
                cam.fps_last_score_secs = now_secs;
                cam.fps_kill_feed.push(camera_3d::KillFeedEntry {
                    label: lbl,
                    points: pts,
                    born: now_secs,
                    headshot: ev.headshot_kill,
                    human_kill: false,
                });
                if cam.fps_kill_feed.len() > 5 {
                    cam.fps_kill_feed.remove(0);
                }
            } else if ev.damage_dealt > 0 {
                let hit_pts = ((ev.damage_dealt + 24) / 25).clamp(1, 10);
                cam.fps_total_score = cam.fps_total_score.saturating_add(hit_pts);
                cam.fps_last_score_secs = now_secs;
            }
        }
        if let Some(sim_score) = state
            .match_state
            .sim_runtime
            .presentation()
            .map(|rt| rt.simulation.local_fps_stats().score)
            && sim_score > 0
        {
            state.match_state.input.camera_3d.fps_total_score = sim_score;
        }
        if let Some(sound_name) = extra_sound
            && !sound_name.is_empty()
        {
            let sound_id = state.match_state.sim_runtime.presentation().map_or_else(
                || crate::rules::ruleset::SoundName::Unlisted(sound_name.as_str().into()),
                |rt| rt.resources.rules.sound_name(&sound_name),
            );
            state.match_state.match_audio.sound_events.push(
                crate::audio::events::GameSoundEvent::VocAt {
                    sound_id,
                    source: None,
                },
            );
        }
    }

    world_3d.poll_unit_calibrations(now_secs);
    world_3d.poll_mc_shaderpacks(now_secs);
    let sim_pres = state.match_state.sim_runtime.presentation();
    let live_terrain = sim_pres.and_then(|rt| rt.view().resolved_terrain());
    // Ordinary low bridges occupy the ground layer. Only a high deck
    // permits an actor on the water layer below it.
    let over_low_deck = |x, z| live_terrain.and_then(|t| t.cell(x, z))
        .is_some_and(|c| c.has_bridge_deck && c.high_bridge_deck_level().is_none());
    let lighting_grid = state.match_state.match_presentation.lighting.grid();

    let t_3d_start = Instant::now();
    if let (Some(grid), Some(tile_atlas)) = (
        state.match_state.match_presentation.terrain_grid.as_ref(),
        state.match_state.match_presentation.tile_atlas.as_ref(),
    ) {
        world_3d.ensure_terrain_mesh(
            &state.renderer.gpu.device,
            grid,
            live_terrain,
            Some(lighting_grid),
            tile_atlas,
        );
    }
    let t_after_terrain = Instant::now();

    // Sync unit-model First-Person camera parameters BEFORE computing `cam_state.matrices(...)` so zero-jitter 1P alignment holds on frame 0.
    if state.match_state.input.camera_3d.fps_use_model_fp
        && !state.match_state.input.camera_3d.fps_third_person
        && let Some(uid) = fps_view_unit_id
        && let (Some(rt), Some(frame)) = (sim_pres, state.match_state.sim_runtime.frame())
        && let Some(ent) = frame.object(uid)
    {
        let cat = ent.category();
        let interner = rt.simulation.interner();
        let raw_t = interner.resolve(ent.type_ref());
        let upper = raw_t.to_ascii_uppercase();
        let unit_dep = cat == EntityCategory::Unit && ent.is_fully_deployed();
        let rules_ref = &rt.resources.rules;
        let cal_key_owned = if unit_dep {
            rules_ref
                .object(raw_t)
                .and_then(|o| o.unloading_class.as_deref())
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_else(|| upper.clone())
        } else if upper == "SCHP"
            && (ent.is_fully_deployed() || state.match_state.input.camera_3d.fps_unit_air_landed)
        {
            "SCHP_DEPLOYED".to_string()
        } else {
            upper.clone()
        };
        let gun_key = ifv_turret_mount(&upper, ent.current_turret_index()).map(|(k, _)| k);
        let fp_cal = gun_key.and_then(|k| world_3d.unit_fp_camera_calibration(k))
            .or_else(|| world_3d.unit_fp_camera_calibration(&cal_key_owned))
            .or_else(|| rules_ref.object(&cal_key_owned)
                .and_then(|o| world_3d.unit_fp_camera_calibration(o.image.trim()))).cloned();
        let turret_off_vxl = rules_ref
            .art()
            .get(cal_key_owned.as_str())
            .or_else(|| rules_ref.art().get(raw_t))
            .map_or(0.0_f32, |a| a.turret_offset as f32 * 0.165_728_15);

        let is_sniper_ads = state.match_state.input.camera_3d.fps_ads_held
            && state.match_state.input.camera_3d.is_sniper_unit();
        let cam = &mut state.match_state.input.camera_3d;
        cam.fixed_wing_pose = cat == EntityCategory::Aircraft;
        cam.air_camera_floor = (cat != EntityCategory::Infantry && cam.fps_unit_air_capable
            && !unit_dep && fp_cal.is_some()).then(|| {
            sample_terrain_world_y(live_terrain, cam.target_cell[0], cam.target_cell[1]) + 0.05
        });
        // Infantry keeps dedicated `viewmodels/*.glb` in 1P; vehicles & aircraft use unit-model 1P camera.
        if is_sniper_ads || cat == EntityCategory::Infantry {
            cam.fps_fp_eye_local = None;
            cam.fps_fp_ads_eye_local = None;
            cam.fps_fp_clip_head_z = None;
            cam.fps_fp_anchor_turret = false;
            cam.fps_fp_turret_offset_vxl = 0.0;
        } else if let Some(cal) = fp_cal {
            cam.fps_fp_eye_local = Some(Vec3::from_array(cal.eye));
            cam.fps_fp_ads_eye_local = cal.ads_eye.map(Vec3::from_array);
            cam.fps_fp_anchor_turret =
                matches!(cal.anchor.to_ascii_lowercase().as_str(), "turret" | "barrel");
            cam.fps_fp_turret_offset_vxl = turret_off_vxl;
            cam.fps_fp_clip_head_z = cal.clip_head_z;
            cam.fps_fp_near = cal.near.unwrap_or(0.035);
            cam.fps_fp_follow_pitch = cal.follow_pitch;
        } else {
            let obj_t = rules_ref.object(&cal_key_owned).or_else(|| rules_ref.object(raw_t));
            let voxel_id = voxel_image_id(&cal_key_owned, Some(rules_ref));
            let model_opt = state
                .match_state
                .match_presentation
                .unit_atlas
                .as_ref()
                .and_then(|atlas| atlas.model(&cal_key_owned).or_else(|| atlas.model(&voxel_id)));
            let t_idx = object_voxel_turret_index(obj_t, ent.current_turret_index());
            if let Some(m) = model_opt {
                let (t_part, b_part) = m.gun_parts(t_idx);
                if cat != EntityCategory::Aircraft
                    && let Some(tp) = t_part.or(b_part)
                    && let Some(l) = tp.vxl().limbs.first()
                {
                    let mid_y = (l.bounds[1] + l.bounds[4]) * 0.5;
                    cam.fps_fp_eye_local =
                        Some(Vec3::new(l.bounds[0] * 0.15, mid_y, l.bounds[5] + 2.8));
                    cam.fps_fp_ads_eye_local =
                        Some(Vec3::new(l.bounds[3] * 0.35, mid_y, l.bounds[5] + 1.4));
                    cam.fps_fp_anchor_turret = true;
                    cam.fps_fp_turret_offset_vxl = turret_off_vxl;
                } else if let Some(l) = m.body().and_then(|b| b.vxl().limbs.first()) {
                    let mid_x = l.bounds[0] + (l.bounds[3] - l.bounds[0]) * 0.35;
                    let mid_y = (l.bounds[1] + l.bounds[4]) * 0.5;
                    cam.fps_fp_eye_local = Some(Vec3::new(mid_x, mid_y, l.bounds[5] + 2.6));
                    cam.fps_fp_ads_eye_local = None;
                    cam.fps_fp_anchor_turret = false;
                    cam.fps_fp_turret_offset_vxl = 0.0;
                } else {
                    cam.fps_fp_eye_local = None;
                    cam.fps_fp_ads_eye_local = None;
                    cam.fps_fp_anchor_turret = false;
                }
            } else {
                cam.fps_fp_eye_local = None;
                cam.fps_fp_ads_eye_local = None;
                cam.fps_fp_anchor_turret = false;
            }
            cam.fps_fp_clip_head_z = None;
            cam.fps_fp_near = 0.04;
            cam.fps_fp_follow_pitch = false;
        }
    }

    // Build 3D camera matrices centered on target_cell's terrain height (or fixed plane when ~ locked)
    let cam_state = &state.match_state.input.camera_3d;
    let target_level = if !cam_state.fps_active && cam_state.rts_view_locked {
        cam_state.rts_locked_level
    } else {
        let target_world_y = sample_terrain_world_y(
            live_terrain,
            cam_state.target_cell[0],
            cam_state.target_cell[1],
        );
        target_world_y / ELEVATION_TO_WORLD
    };
    let aspect = (viewport_rect[2] as f32) / (viewport_rect[3].max(1) as f32);
    let (_eye, cam_right, cam_up, view_proj) = cam_state.matrices(aspect, target_level);

    let view_planes = [
        view_proj.row(3) + view_proj.row(0),
        view_proj.row(3) - view_proj.row(0),
        view_proj.row(3) + view_proj.row(1),
        view_proj.row(3) - view_proj.row(1),
        view_proj.row(2),
        view_proj.row(3) - view_proj.row(2),
    ];
    let in_view = |center: Vec3, radius: f32| {
        view_planes.iter().all(|p| {
            let n = p.truncate();
            n.dot(center) + p.w >= -radius * n.length()
        })
    };

    let fog_viewer_id = sim_pres.and_then(|rt| {
        let viewer = local_owner_name
            .as_deref()
            .and_then(|name| rt.simulation.interner().get(name))?;
        if rt.simulation.session().watcher_observes()
            || rt.simulation.session().is_observer_house(viewer)
        {
            None
        } else {
            Some(viewer)
        }
    });
    let fog_option_on = cam_state.fog_enabled;
    let fog_of_war = sim_pres.is_some_and(|rt| rt.simulation.session().game_options().fog_of_war);
    let fog_enabled = !sandbox_full_visibility && fog_option_on && fog_viewer_id.is_some();
    let bounds = sim_pres.and_then(|rt| rt.simulation.playfield_bounds());
    let inside_board = |x: u16, z: u16| bounds.is_none_or(|b| {
        live_terrain.and_then(|t| t.cell(x, z)).is_some_and(|c|
            b.contains_height_aware_packed(i32::from(x), i32::from(z), c.level as i8, c.slope_type))
    });
    let theater = match state.match_state.match_presentation.theater_name.to_ascii_uppercase().as_str() {
        "SNOW" => 1.0,
        "DESERT" => 2.0,
        "URBAN" | "NEWURBAN" => 3.0,
        "LUNAR" => 4.0,
        _ => 0.0,
    };
    let t_before_fog = Instant::now();
    let fog_info = world_3d.ensure_fog_texture(
        &state.renderer.gpu.device,
        &state.renderer.gpu.queue,
        sim_pres.map(|rt| rt.simulation.fog()),
        fog_viewer_id,
        live_terrain,
        bounds,
        fog_enabled,
        fog_of_war,
        theater,
    );
    let t_after_fog = Instant::now();

    let render_style = state.persistence.options_profile.render_style_3d;
    let (sun_dir, style_params, style_id) = match render_style {
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Ra2VplExact => {
            ([-0.54, 0.78, 0.24, 0.0], [0.89, 0.14, 0.48, 0.68], 6.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Ra2VplBright => {
            ([-0.54, 0.78, 0.24, 0.0], [0.89, 0.14, 0.52, 0.66], 7.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Ra2VplStepped => {
            ([-0.54, 0.78, 0.24, 0.0], [0.89, 0.14, 0.46, 0.70], 8.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Ra2VplDeepContrast => {
            ([-0.54, 0.78, 0.24, 0.0], [0.89, 0.14, 0.40, 0.76], 9.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Classic2D => {
            ([-0.52, 0.80, 0.22, 0.0], [0.89, 0.14, 0.48, 0.68], 0.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Standard3D => {
            ([0.46, 0.80, -0.38, 0.0], [0.89, 0.14, 0.87, 0.16], 1.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::Metallic2D => {
            ([-0.54, 0.78, 0.24, 0.0], [0.89, 0.14, 0.46, 0.72], 2.0)
        }
        crate::ui::main_menu_dialogs::options::RenderStyle3D::WarmArc2D => {
            ([-0.50, 0.82, 0.20, 0.0], [0.89, 0.14, 0.56, 0.62], 5.0)
        }
    };
    world_3d.advance_mc_env(now_secs);
    let sim_storm_raging = sim_pres
        .is_some_and(|rt| crate::sim::superweapon::lightning_storm::raging(&rt.simulation));
    let storm_sky_t = world_3d.step_storm_sky(sim_storm_raging, now_secs);
    let user_light = world_3d.user_lighting().clone();
    let mc_pack = world_3d.active_mc_shaderpack();
    let mc_env_state = world_3d.mc_env();
    let cel = mc_env_state.compute_celestial(mc_pack);
    let mut sun_dir = if mc_pack.enabled {
        cel.light_dir
    } else {
        mc_pack.apply_sun_rotation(sun_dir)
    };
    sun_dir[3] = user_light.sun_intensity * (1.0 - storm_sky_t * 0.55);
    let style_params = [
        (style_params[0] * user_light.ambient_fill).clamp(0.25, 1.60),
        (style_params[1] * user_light.sun_intensity).clamp(0.04, 0.60),
        (style_params[2] * user_light.ambient_fill).clamp(0.18, 1.35),
        (style_params[3] * user_light.sun_intensity).clamp(0.10, 1.35),
    ];
    let ambient = sim_pres.map_or(1.0, |rt| {
        (rt.simulation.session().lighting().current_ambient() as f32 / 100.0).clamp(0.0, 1.5)
    });
    let ambient = if mc_pack.enabled {
        cel.sky_ambient * (1.0 - storm_sky_t * 0.35)
    } else {
        ambient
    };
    let mut focus = Vec3::new(cam_state.target_cell[0], target_level * ELEVATION_TO_WORLD, cam_state.target_cell[1]);
    let radius = (if cam_state.fps_active || cam_state.fps_unit_id.is_some() {
        focus += cam_state.flat_forward() * 9.0;
        22.0
    } else {
        (cam_state.distance * aspect.max(1.0) * 0.65).clamp(18.0, 64.0)
    } * user_light.shadow_distance_scale.clamp(0.5, 2.0))
        .clamp(12.0, 110.0);
    let shadow_focus = (focus, radius);
    let mc_enabled_f = if mc_pack.enabled { 1.0 } else { 0.0 };
    // Active Lightning Storm superweapon drives full-sky overcast clouds in BOTH MC-shader and
    // vanilla SDR 3D modes, then clears smoothly once the storm ends.
    let weather_kind = if storm_sky_t > 0.01 {
        crate::render::mc_shaderpack::McWeatherKind::Storm
    } else {
        mc_env_state.weather
    };
    let weather_intensity = if storm_sky_t > 0.01 {
        mc_env_state.weather_intensity.max(storm_sky_t * 0.96)
    } else {
        mc_env_state.weather_intensity
    };
    let cloud_density = if storm_sky_t > 0.01 {
        mc_pack.cloud_density.max(storm_sky_t * 0.92)
    } else {
        mc_pack.cloud_density
    };
    let wetness = if mc_pack.enabled
        && matches!(
            weather_kind,
            crate::render::mc_shaderpack::McWeatherKind::Rain
                | crate::render::mc_shaderpack::McWeatherKind::Storm
        )
    {
        weather_intensity
    } else {
        0.0
    };
    let lightning_flash = if (mc_pack.enabled || storm_sky_t > 0.05)
        && weather_kind == crate::render::mc_shaderpack::McWeatherKind::Storm
        && weather_intensity > 0.1
    {
        // Periodic double-pulse thunder flash
        let cycle = (now_secs % 6.7) as f32;
        let p1 = ((cycle - 0.12).abs() / 0.10).clamp(0.0, 1.0);
        let p2 = ((cycle - 0.34).abs() / 0.14).clamp(0.0, 1.0);
        ((1.0 - p1).powi(3) + 0.75 * (1.0 - p2).powi(3)).min(1.0) * weather_intensity
    } else {
        0.0
    };
    let mc_env = [
        cloud_density,
        mc_pack.water_reflect_boost,
        mc_pack.foliage_wind,
        weather_kind.as_f32(),
    ];
    let mc_fx = [
        weather_intensity,
        wetness,
        lightning_flash,
        mc_enabled_f,
    ];
    let mc_sky = [
        mc_env_state.time_of_day_hours,
        cel.daylight,
        cel.twilight,
        mc_pack.style_id(),
    ];
    let mc_sun_pos = [
        cel.true_sun_dir[0],
        cel.true_sun_dir[1],
        cel.true_sun_dir[2],
        cel.sun_elevation,
    ];
    let mc_light_col = [
        cel.key_light_rgb[0] * (1.0 - storm_sky_t * 0.25),
        cel.key_light_rgb[1] * (1.0 - storm_sky_t * 0.18),
        cel.key_light_rgb[2],
        cel.key_light_strength * (1.0 - storm_sky_t * 0.65),
    ];
    let mc_fog = [
        mc_pack.fog_density,
        if mc_pack.cloud_density > 0.05 {
            user_light.cloud_shadow_factor.clamp(0.0, 0.60)
        } else {
            0.0
        },
        mc_env_state.puddle_strength,
        mc_pack.shadow_softness,
    ];
    let mc_wonders = [
        0.0,
        if mc_pack.has_real_galaxy_tex {
            1.0
        } else {
            0.0
        },
        0.0,
        mc_pack.terrain_relief,
    ];
    let mc_water = [
        mc_pack.water_wave_freq,
        mc_pack.water_wave_amp,
        mc_pack.water_wave_speed,
        mc_pack.water_caustics,
    ];
    let mc_atmos = [
        mc_pack.cloud_height,
        mc_pack.cloud_speed,
        mc_pack.star_brightness,
        mc_pack.night_brightness,
    ];
    let mut cam_uniform = Camera3DUniform {
        view_proj: view_proj.to_cols_array_2d(),
        inv_view_proj: view_proj.inverse().to_cols_array_2d(),
        camera_right: [cam_right.x, cam_right.y, cam_right.z, user_light.shadow_strength],
        camera_up: [cam_up.x, cam_up.y, cam_up.z, user_light.ambient_fill],
        sun_dir,
        params: style_params,
        fog_info,
        sky_params: [now_secs as f32, style_id, ambient, theater],
        combat: Default::default(),
        water: Default::default(),
        mc_env,
        mc_fx,
        mc_sky,
        mc_sun_pos,
        mc_light_col,
        mc_fog,
        mc_wonders,
        mc_water,
        mc_atmos,
        mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
        mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
        mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
        mc_pack_night: [0.05, 0.10, 0.22, 0.0],
        mc_pack_water: [0.16, 0.44, 0.58, 1.0],
        mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
        mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
        mc_pack_star: [1.0, 0.35, 0.35, 0.25],
        mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
    };
    cam_uniform.apply_pack_optics(&mc_pack);
    world_3d.set_first_person_lens(cam_state.fps_active && !cam_state.fps_third_person);
    cam_uniform.water.eye = _eye.extend(user_light.fog_of_war_lift).to_array();

    // Gather 3D VXL+HVA unit instances, textured GLB overrides, SHP parent anchors, health bars & 3D VFX
    let (_dt, emit_smoke_tick) = world_3d.vfx.begin_frame(now_secs, live_terrain);
    let cam_forward = cam_right.cross(cam_up).normalize_or_zero();
    let mut fx_solid_verts: Vec<FxVertex3D> = Vec::new();
    let mut fx_alpha_verts: Vec<FxVertex3D> = Vec::new();
    let mut fx_add_verts: Vec<FxVertex3D> = Vec::new();
    let mut hud_solid_verts: Vec<FxVertex3D> = Vec::new();
    let mut hud_add_verts: Vec<FxVertex3D> = Vec::new();
    let mut voxel_draws: Vec<(VoxelMeshKey, VoxelInstanceGpu)> = Vec::new();
    let mut mesh_draws: Vec<(String, MeshInstanceGpu)> = Vec::new();
    let mut replaced_terrain_ids = HashSet::new();
    let mut shp_anchors: Vec<ShpParentAnchor> = Vec::new();
    let mut replaced_air_infantry: Vec<[f32; 2]> = Vec::new();
    let mut fps_self_hidden_screens: Vec<[f32; 2]> = Vec::new();
    let mut fps_self_world_xz: Option<[f32; 2]> = None;
    let mut mirage_hidden_screens: Vec<[f32; 2]> = Vec::new();
    let mut mirage_hidden_world_xz: Vec<[f32; 2]> = Vec::new();
    let mut nuke_hidden_screens: Vec<[f32; 2]> = Vec::new();
    let mut storm_hidden_screens: Vec<[f32; 2]> = Vec::new();
    let mut move_flash_hidden_screens: Vec<[f32; 2]> = Vec::new();
    let mut replaced_structure_ids: HashSet<u64> = HashSet::new();
    let mut replaced_entity_ids: HashSet<u64> = HashSet::new();
    // Structures under a live Boris airstrike designation: their SHP billboards
    // are tinted crimson in `push_object_billboard` as well as their 3D models.
    let mut airstrike_tinted_ids: HashSet<u64> = HashSet::new();
    let mut hidden_3d_effect_ids: HashSet<u64> = HashSet::new();
    let mut pending_blast_shake: f32 = 0.0;
    let mut damage_fire_ids: HashSet<u64> = HashSet::new();
    let mut hang_below_effect_ids: HashSet<u64> = HashSet::new();
    let mut effect_world_positions: HashMap<u64, Vec3> = HashMap::new();
    let mut building_visual_info: HashMap<u64, ([f32; 3], [f32; 2], f32)> = HashMap::new();
    let mut replaced_building_anim_screens: Vec<[f32; 2]> = Vec::new();
    let mut replaced_parachute_iso: Vec<[f32; 2]> = Vec::new();
    let mut vm_owned: Option<(String, [f32; 3], [f32; 3], Option<String>, bool)> = None;
    let mut fps_self_rendered_3d = false;
    let mut cur_live_enemies: HashSet<u64> = HashSet::new();
    let mut rts_enemy_hit_popups: Vec<(Vec3, i32, bool)> = Vec::new();
    let mut rendered_pentagons: HashSet<(i32, i32)> = HashSet::new();
    let mut hud_anchors: Vec<(Option<usize>, super::view_3d_hud::HudEntityAnchor)> = Vec::new();
    let mut tele_rail_tips: HashMap<u64, [Vec3; 2]> = HashMap::new();
    let mut unit_turret_tips: HashMap<u64, Vec3> = HashMap::new();
    let mut moving_ships = Vec::new();
    let mut wake_sprites = HashMap::new();
    let mut unit_muzzle_tips: HashMap<u64, crate::render::world_3d_fx::MuzzleTips> = HashMap::new();
    let mut structure_beam_tips: Vec<(Vec3, Vec3, bool)> = Vec::new();
    let mut rendered_entity_bounds: Vec<(u64, [f32; 3], [f32; 3], [f32; 3], [f32; 3])> = Vec::new();
    let mut fps_cover = crate::sim::world::FpsCover::default();
    let mut passenger_ports = HashMap::new();
    let mut garrison_bounds = HashMap::new();
    let mut garrison_cover = crate::sim::world::FpsCover::default();
    let expand_aabb_xform =
        |bmin: &mut Vec3, bmax: &mut Vec3, m: Mat4, lmin: [f32; 3], lmax: [f32; 3]| {
            for &x in &[lmin[0], lmax[0]] {
                for &y in &[lmin[1], lmax[1]] {
                    for &z in &[lmin[2], lmax[2]] {
                        let p = m.transform_point3(Vec3::new(x, y, z));
                        *bmin = bmin.min(p);
                        *bmax = bmax.max(p);
                    }
                }
            }
        };
    let device = &state.renderer.gpu.device;
    let queue = &state.renderer.gpu.queue;
    let batch_renderer = &state.renderer.batch_renderer;
    let presentation = &state.match_state.match_presentation;
    let is_snow_theater = presentation.theater_name.eq_ignore_ascii_case("SNOW");
    let house_color_map = presentation.effective_house_color_map();
    let rules = sim_pres.map(|rt| &rt.resources.rules);
    let basis = vxl_to_world_basis();

    if let (Some(rt), Some(frame), Some(unit_atlas)) = (
        sim_pres,
        state.match_state.sim_runtime.frame(),
        presentation.unit_atlas.as_ref(),
    ) {
        let sim = &rt.simulation;
        let interner = sim.interner();
        let viewer_id = local_owner_name
            .as_deref()
            .and_then(|name| interner.get(name));
        let fog_of_war = sim.session().game_options().fog_of_war;

        let binary_frame = sim.session().binary_frame();
        let binary_frame_i32 = binary_frame as i32;
        let house_power_ok: HashMap<crate::sim::intern::InternedId, bool> = if let Some(r) = rules {
            sim.houses()
                .iter()
                .map(|(&hid, _)| {
                    let hname = interner.resolve(hid);
                    let (produced, drained) =
                        crate::sim::production::power_balance_for_owner(sim, r, hname);
                    (hid, produced >= drained)
                })
                .collect()
        } else {
            HashMap::new()
        };

        // A local gunner's locked missile can take several seconds to land.
        // Free-aim rounds identify their actual victim in the impact pass above.
        for round in sim.fps_bullets() {
            if Some(round.shooter_id) == fps_unit_id && !round.is_repair
                && let Some(target) = round.target_id
            {
                world_3d.vfx.mark_player_target(target, now_secs);
            }
        }
        let player_attacker = |actor: &crate::app::presentation::frame::ObjectRecord| {
            Some(actor.stable_id()) == fps_unit_id
                || (!cam_state.fps_active && actor.selection.is_selected()
                    && viewer_id == Some(actor.owner()) && !sim.is_network_hero(actor.stable_id()))
        };
        for fire in &pending_fire_events {
            if let crate::sim::combat::TargetKind::Entity(target) = fire.target
                && frame.object(fire.attacker_id).is_some_and(player_attacker)
            {
                world_3d.vfx.mark_player_target(target, now_secs);
            }
        }
        for entity in frame.objects() {
            // The map can retain a dying infantry body until its SHP sequence
            // ends. It still needs its matching voxel frame for that interval.
            let dying_pose = entity.category() == EntityCategory::Infantry
                && entity.infantry_sprite_pose().is_some_and(|(action, _)|
                    crate::render::world_3d::infantry_death_action(action));
            if entity.in_limbo() || (!entity.is_object_alive() && !dying_pose && !entity.sinking.is_active()) {
                continue;
            }
            if !nearby_hp && player_attacker(entity)
                && let Some(target) = entity.attack_target_entity()
            {
                world_3d.vfx.mark_player_target(target, now_secs);
            }
            let sinking = entity.sinking.is_active() && entity.category() == EntityCategory::Unit;
            let first_voxel = voxel_draws.len();
            let first_mesh = mesh_draws.len();
            let invuln_kind = entity
                .invulnerability
                .as_ref()
                .filter(|inv| {
                    crate::sim::superweapon::invulnerability::is_invulnerable(
                        Some(*inv),
                        binary_frame,
                    )
                })
                .map(|inv| (inv.kind(), inv.effect_tint_intensity(256, binary_frame_i32)));
            let is_fps_sniper_ads_scope =
                !cam_state.fps_third_person && cam_state.fps_ads_held && cam_state.is_sniper_unit();
            let use_model_fp_for_entity =
                cam_state.fps_use_model_fp && entity.category() != EntityCategory::Infantry;
            if Some(entity.stable_id()) == fps_view_unit_id
                && !sinking
                && !cam_state.fps_third_person
                && (!use_model_fp_for_entity || is_fps_sniper_ads_scope)
            {
                replaced_entity_ids.insert(entity.stable_id());
                fps_self_hidden_screens.push(entity.pose.screen);
                let pos = &entity.position;
                let (fw, fh) = if entity.category() == EntityCategory::Structure {
                    rules
                        .and_then(|r| r.object(interner.resolve(entity.type_ref())))
                        .map_or((1, 1), |o| o.foundation.dimensions())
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
                let gy = sample_terrain_world_y(live_terrain, cx, cz);
                let zl = pos.exact_z_leptons().unwrap_or_else(|| {
                    i32::from(pos.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                });
                let ey = ((zl as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    * ELEVATION_TO_WORLD)
                    .max(gy);
                // The local first-person body is hidden but still displaces water or stamps ground treads.
                let self_on_water = !entity.on_bridge()
                    && world_3d.water_at(pos.rx(), pos.ry())
                    && !over_low_deck(pos.rx(), pos.ry());
                if matches!(entity.category(), EntityCategory::Infantry | EntityCategory::Unit)
                    && ey <= gy + 0.10
                    && self_on_water
                {
                    let pos = Vec3::new(cx, gy, cz);
                    let motion = world_3d.pilot_wake.motion(entity.stable_id(), binary_frame, pos);
                    if entity.category() == EntityCategory::Unit && motion != Vec3::ZERO
                        && !rules.and_then(|r| r.object(interner.resolve(entity.type_ref()))).is_some_and(|o| o.underwater) {
                        moving_ships.push(pos);
                    }
                    cam_uniform.water.disturb(
                        pos, motion,
                        if entity.category() == EntityCategory::Infantry { 0.22 } else { 0.55 },
                        motion != Vec3::ZERO && !rules
                            .and_then(|r| r.object(interner.resolve(entity.type_ref())))
                            .is_some_and(|o| o.underwater),
                        (entity.stable_id() % 113) as f32 / 113.0,
                    );
                } else if entity.category() == EntityCategory::Unit
                    && !self_on_water
                    && ey <= gy + 0.36
                {
                    let step = (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                    let fwd = (basis * voxel_body_facing(step)).transform_vector3(Vec3::X);
                    let tread_col = if (theater - 1.0).abs() < 0.2 {
                        [0.42, 0.48, 0.58]
                    } else if (theater - 2.0).abs() < 0.2 {
                        [0.44, 0.34, 0.20]
                    } else if (theater - 3.0).abs() < 0.2 {
                        [0.16, 0.16, 0.17]
                    } else {
                        [0.24, 0.20, 0.14]
                    };
                    world_3d.vfx.stamp_vehicle_tread(
                        entity.stable_id(),
                        Vec3::new(cx, gy, cz),
                        [fwd.x, fwd.z],
                        tread_col,
                    );
                }
                let ix = (cx - cz) * 30.0;
                let iy = (cx + cz) * 15.0 + 30.0 - (ey / ELEVATION_TO_WORLD) * 15.0;
                fps_self_hidden_screens.push([ix, iy]);
                fps_self_world_xz = Some([cx, cz]);
                let foot_min = if fw > 0 {
                    [cx - fw as f32 * 0.5, cz - fh.max(1) as f32 * 0.5]
                } else {
                    [cx - 0.5, cz - 0.5]
                };
                let foot_max = if fw > 0 {
                    [cx + fw as f32 * 0.5, cz + fh.max(1) as f32 * 0.5]
                } else {
                    [cx + 0.5, cz + 0.5]
                };
                shp_anchors.push(ShpParentAnchor {
                    iso_screen: [ix, iy],
                    pose_screen: entity.pose.screen,
                    world_anchor: Vec3::new(cx, ey, cz),
                    half_w_px: if fw > 0 { fw.max(fh) as f32 * 45.0 } else { 52.0 },
                    half_h_up_px: if fw > 0 { 220.0 } else { 145.0 },
                    half_h_down_px: if fw > 0 { 90.0 } else { 55.0 },
                    replaced_by_vxl: true,
                    is_structure: false,
                    foot_min_xz: foot_min,
                    foot_max_xz: foot_max,
                    max_top_y: ey + if fw > 0 { 2.5 } else { 0.5 },
                    entity_id: Some(entity.stable_id()),
                    airborne_jumpjet: false,
                });
                let pilot_entity = fps_unit_id
                    .and_then(|uid| (uid != entity.stable_id()).then(|| frame.object(uid)).flatten())
                    .unwrap_or(entity);
                let raw_t = interner.resolve(pilot_entity.type_ref());
                let upper = raw_t.to_ascii_uppercase();
                let swimming = pilot_entity.stable_id() == entity.stable_id()
                    && !matches!(upper.as_str(), "YURIPR" | "YURIX")
                    && ey <= gy + 0.10
                    && pilot_entity.category() == EntityCategory::Infantry
                    && !pilot_entity.on_bridge()
                    && (pilot_entity.infantry_sprite_pose().is_some_and(|(d, _)| matches!(d, 16..=22))
                        || rules.and_then(|r| r.object(raw_t)).is_some_and(|object| {
                        matches!(
                            object.movement_zone,
                            crate::rules::locomotor_type::MovementZone::Amphibious
                                | crate::rules::locomotor_type::MovementZone::AmphibiousCrusher
                                | crate::rules::locomotor_type::MovementZone::AmphibiousDestroyer
                        ) || object.speed_type == crate::rules::locomotor_type::SpeedType::Amphibious
                    }))
                    && world_3d.water_at(pos.rx(), pos.ry()) && !over_low_deck(pos.rx(), pos.ry());
                let inf_dep = pilot_entity.category() == EntityCategory::Infantry
                    && (pilot_entity.is_fully_deployed()
                        || pilot_entity
                            .infantry_sprite_pose()
                            .is_some_and(|(d, _)| matches!(d, 28 | 29)));
                let vm_key = if swimming {
                    "INFANTRY_SWIM".to_owned()
                } else {
                    match upper.as_str() {
                        "BORIS" if sim.fps_boris_is_airstrike_mode(pilot_entity.stable_id()) => {
                            "BORIS_AIRSTRIKE".to_string()
                        }
                        "E1" if inf_dep => "E1_DEPLOYED".to_string(),
                        "GGI" if inf_dep => "GGI_DEPLOYED".to_string(),
                        "SCHP" if pilot_entity.is_fully_deployed() || cam_state.fps_unit_air_landed => {
                            "SCHP_DEPLOYED".to_string()
                        }
                        _ if pilot_entity.category() == EntityCategory::Infantry => infantry_rig(&upper).to_owned(),
                        "CMIN" => "HARV".to_string(),
                        "DREAD" | "VLAD" => "DRED".to_string(),
                        _ => upper,
                    }
                };
                let owner_n = interner.resolve(pilot_entity.owner());
                let hc_vm = house_color_map.get(owner_n).copied().unwrap_or_default();
                let team_rgb = if hc_vm == house_colors::NO_REMAP {
                    [0.36, 0.88, 1.0]
                } else if let Some(rref) = rules {
                    let [r, g, b] = house_colors::house_text_rgb(&rref.color_schemes, hc_vm);
                    [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0]
                } else {
                    [0.36, 0.88, 1.0]
                };
                let lt = lighting_grid.techno_tint_at((entity.position.rx(), entity.position.ry()));
                let vm_light = match invuln_kind {
                    Some((crate::sim::superweapon::invulnerability::InvulnKind::IronCurtain, intensity)) => {
                        let ic_curve = (intensity as f32 / 256.0).clamp(0.18, 1.0);
                        let ic_dark = (ic_curve * 0.24).clamp(0.04, 0.28);
                        [ic_dark, ic_dark, (ic_dark * 1.12).min(0.32)]
                    }
                    Some((crate::sim::superweapon::invulnerability::InvulnKind::ForceShield, _)) => {
                        [lt[0] * 0.16, lt[1] * 0.28, (lt[2] * 0.65).max(0.22)]
                    }
                    None => [
                        lt[0].clamp(0.68, 1.12),
                        lt[1].clamp(0.68, 1.12),
                        lt[2].clamp(0.68, 1.12),
                    ],
                };
                let infantry = pilot_entity.category() == EntityCategory::Infantry;
                if infantry || pilot_entity.fps_has_combat_weapon() {
                    let actor = infantry.then(|| infantry_viewmodel_actor(&raw_t.to_ascii_uppercase()).to_owned());
                    let moving = pilot_entity.place.moving_now
                        || pilot_entity.infantry_sprite_pose().is_some_and(|(d, _)| matches!(d, 3 | 6 | 17 | 24 | 37));
                    vm_owned = Some((vm_key, team_rgb, vm_light, actor, moving));
                }
                // In 1P the foreground rig owns the firing socket as well as the flash.
                continue;
            }
            let cat = entity.category();
            let raw_type = interner.resolve(entity.type_ref());
            // Large missile launcher hulls (Dreadnought / V3 launcher / Boomer)
            // must not inherit body-rocking impulses as artificial roll/pitch in
            // 1P or 3P while their ballistic rockets fire. Slope tilt stays.
            let no_rocking_hull = raw_type.eq_ignore_ascii_case("DRED")
                || raw_type.eq_ignore_ascii_case("DREAD")
                || raw_type.eq_ignore_ascii_case("VLAD")
                || raw_type.eq_ignore_ascii_case("V3")
                || raw_type.eq_ignore_ascii_case("BSUB");
            let pose_angles = if no_rocking_hull {
                [0.0_f32, 0.0_f32]
            } else {
                entity.pose.angles
            };
            let spy_mask = (cat == EntityCategory::Infantry && raw_type.eq_ignore_ascii_case("SPY"))
                .then(|| entity.disguise.as_ref()).flatten().filter(|d| d.is_disguised());
            let owner_name = interner.resolve(spy_mask.and_then(|d| d.house()).unwrap_or(entity.owner()));
            let owner_color = house_color_map.get(owner_name).copied().unwrap_or(house_colors::NO_REMAP);
            let owner_house_rgb = if owner_color == house_colors::NO_REMAP {
                [0.0; 4]
            } else if let Some(rules_ref) = rules {
                let [r, g, b] = house_colors::house_text_rgb(&rules_ref.color_schemes, owner_color);
                [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 3.0]
            } else {
                [0.0; 4]
            };

            let pos = &entity.position;
            // Match the 2D body draw, including the infantry navigation cell and class bonus.
            let light_cell = entity.place.infantry_light_cell.unwrap_or((pos.rx(), pos.ry()));
            let tint = if cat == EntityCategory::Structure {
                lighting_grid.building_body_tint_at(light_cell)
            } else {
                lighting_grid.body_tint_at(light_cell, entity.place.extra_light)
            };
            let hit_flash = world_3d.vfx.entity_hit_flash_strength(entity.stable_id(), now_secs);
            let is_warped = entity.temporal.is_warped();
            let is_mind_ctrl = entity.hud.controller().is_some();
            let is_iron_curtained = matches!(
                invuln_kind,
                Some((crate::sim::superweapon::invulnerability::InvulnKind::IronCurtain, _))
            );
            let is_force_shielded = matches!(
                invuln_kind,
                Some((crate::sim::superweapon::invulnerability::InvulnKind::ForceShield, _))
            );
            let ctrl_pulse = 0.5 + 0.5 * (now_secs as f32 * 8.5 + entity.stable_id() as f32).sin();
            // Boris's laser designation keeps a continuous crimson target lock on
            // the marked structure for the whole strike. The tint is a multiplier
            // (world_3d.wgsl), so push red above 1 and crush green/blue.
            let airstrike_locked = entity.place.airstrike_tint_active;
            if airstrike_locked {
                airstrike_tinted_ids.insert(entity.stable_id());
            }
            let airstrike_pulse =
                0.5 + 0.5 * ((now_secs as f32 * 5.5) + entity.stable_id() as f32 * 0.31).sin();
            let tint_alpha = if let Some((kind, intensity)) = invuln_kind {
                match kind {
                    crate::sim::superweapon::invulnerability::InvulnKind::IronCurtain => {
                        // Deep obsidian-black Iron Curtain shield cover matching RA2 metallic black armor.
                        let ic_curve = (intensity as f32 / 256.0).clamp(0.16, 1.0);
                        let shimmer = 0.015 * (now_secs as f32 * 6.0 + entity.stable_id() as f32).sin().abs();
                        let dark = (ic_curve * 0.22 + shimmer + hit_flash * 0.08).clamp(0.045, 0.26);
                        [dark * 0.96, dark * 0.96, (dark * 1.04).min(0.28), 1.0]
                    }
                    crate::sim::superweapon::invulnerability::InvulnKind::ForceShield => [
                        tint[0] * 0.14 + hit_flash * 0.15,
                        tint[1] * 0.24 + 0.04 + hit_flash * 0.15,
                        tint[2] * 0.58 + 0.12 + ctrl_pulse * 0.14 + hit_flash * 0.20,
                        1.0,
                    ],
                }
            } else if is_warped {
                [
                    tint[0] * 0.45 + 0.18 + ctrl_pulse * 0.25 + hit_flash * 0.6,
                    tint[1] * 0.72 + 0.48 + ctrl_pulse * 0.35 + hit_flash * 0.4,
                    tint[2] * 0.90 + 0.75 + ctrl_pulse * 0.45 + hit_flash * 0.3,
                    1.0,
                ]
            } else if is_mind_ctrl {
                [
                    tint[0] * 0.85 + 0.42 + ctrl_pulse * 0.32 + hit_flash * 0.6,
                    tint[1] * 0.55 + 0.08 + ctrl_pulse * 0.10 + hit_flash * 0.3,
                    tint[2] * 0.90 + 0.58 + ctrl_pulse * 0.40 + hit_flash * 0.3,
                    1.0,
                ]
            } else if airstrike_locked {
                [
                    (1.30 + airstrike_pulse * 0.62 + hit_flash * 0.95).min(2.5),
                    (0.10 + airstrike_pulse * 0.10 + hit_flash * 0.35).min(0.7),
                    (0.08 + airstrike_pulse * 0.08 + hit_flash * 0.25).min(0.6),
                    1.0,
                ]
            } else {
                [
                    tint[0] + hit_flash * 0.22,
                    tint[1] + hit_flash * 0.21,
                    tint[2] + hit_flash * 0.19,
                    1.0,
                ]
            };

            let object_type = rules.and_then(|r| r.object(raw_type));
            if object_type.is_some_and(|kind| crate::sim::world::fps_hidden_object(kind, cat)) {
                continue;
            }
            let is_passive = sim
                .houses()
                .get(&entity.owner())
                .is_some_and(|h| h.multiplay_passive());
            let selected = entity.selection.is_selected();
            let (fw, fh) = if cat == EntityCategory::Structure {
                object_type.map_or((1, 1), |o| o.foundation.dimensions())
            } else {
                (0, 0)
            };
            let is_allied = viewer_id.is_some_and(|viewer| {
                entity.owner() == viewer
                    || sim.house_alliances().is_allied(interner, viewer, entity.owner())
            });
            let fog_visible = !fog_enabled
                || is_allied
                || viewer_id.is_none_or(|viewer| {
                    if cat == EntityCategory::Structure && (fw > 1 || fh > 1) {
                        let w = u16::from(fw.max(1));
                        let h = u16::from(fh.max(1));
                        (0..h).any(|dy| {
                            (0..w).any(|dx| {
                                crate::app::presentation::instances::cell_shows_objects(
                                    viewer,
                                    sim.fog(),
                                    pos.rx().saturating_add(dx),
                                    pos.ry().saturating_add(dy),
                                    fog_of_war,
                                )
                            })
                        })
                    } else {
                        crate::app::presentation::instances::cell_shows_objects(
                            viewer,
                            sim.fog(),
                            pos.rx(),
                            pos.ry(),
                            fog_of_war,
                        )
                    }
                });
            // The first admitted infantry determines a civilian garrison's color.
            // Limbo records still carry the occupants' houses in the frame.
            let occupant_color = if cat == EntityCategory::Structure && fog_visible {
                entity.passenger_role.first_occupant()
                    .and_then(|id| frame.object(id))
                    .and_then(|occupant| house_color_map.get(interner.resolve(occupant.owner())))
                    .copied()
                    .filter(|&color| color != house_colors::NO_REMAP)
            } else {
                None
            };
            let civilian_garrison = object_type.is_some_and(|object| {
                cat == EntityCategory::Structure
                    && object.can_be_occupied
                    && sim.object_tech_level(object) == -1
            });
            let neutral = is_passive || (civilian_garrison
                && (!fog_visible || entity.passenger_role.occupants_count() == 0));
            let hc = structure_3d_color(owner_color, neutral, occupant_color);
            let remap_row = if hc == house_colors::NO_REMAP { 0 } else { u32::from(hc.0) + 1 };
            let neutral_building = cat == EntityCategory::Structure && hc == house_colors::NO_REMAP;
            let house_rgb = if hc == house_colors::NO_REMAP {
                [0.72, 0.76, 0.80]
            } else if let Some(rules_ref) = rules {
                let [r, g, b] = house_colors::house_text_rgb(&rules_ref.color_schemes, hc);
                [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0]
            } else {
                [0.72, 0.76, 0.80]
            };
            // The palette index remains in the low byte. Upper bits describe
            // surface response only, independent of team and damage tint.
            let material = match cat {
                EntityCategory::Infantry => 0x1000,
                EntityCategory::Structure => 0x2000,
                EntityCategory::Unit | EntityCategory::Aircraft => 0x4000,
            };
            let mut entity_house_remap = if neutral_building {
                [0.0, 0.0, 0.0, 1.0]
            } else if occupant_color.is_some() {
                [house_rgb[0], house_rgb[1], house_rgb[2], 2.0]
            } else if hc != house_colors::NO_REMAP {
                [house_rgb[0], house_rgb[1], house_rgb[2], 3.0]
            } else {
                owner_house_rgb
            };
            // GLB paint modes use 0..3. Reserve a separate range per model class.
            entity_house_remap[3] += ((material >> 12) * 4) as f32;
            let is_revealed = !fog_enabled
                || is_allied
                || viewer_id.is_none_or(|viewer| {
                    let w = u16::from(fw.max(1));
                    let h = u16::from(fh.max(1));
                    let fog = sim.fog();
                    (0..h).any(|dy| {
                        (0..w).any(|dx| {
                            let cx = pos.rx().saturating_add(dx);
                            let cy = pos.ry().saturating_add(dy);
                            fog.is_cell_revealed(viewer, cx, cy)
                                && !fog.is_cell_gap_covered(viewer, cx, cy)
                        })
                    })
                });
            let raw_entity_cx = if fw > 0 {
                pos.rx() as f32 + fw as f32 * 0.5
            } else {
                pos.rx() as f32 + pos.sub_x().to_num::<f32>() / 256.0
            };
            let raw_entity_cz = if fh > 0 {
                pos.ry() as f32 + fh as f32 * 0.5
            } else {
                pos.ry() as f32 + pos.sub_y().to_num::<f32>() / 256.0
            };
            let is_fps_self_view = Some(entity.stable_id()) == fps_view_unit_id;
            let is_fps_self_1p = is_fps_self_view && !cam_state.fps_third_person;
            let is_fps_self_air_3p = Some(entity.stable_id()) == fps_unit_id
                && cam_state.fps_third_person
                && cam_state.fps_unit_air_capable
                && !cam_state.fps_unit_air_landed;
            // Passenger fire originates in the simulation frame. Keep the
            // occupied hull on that frame even while the pilot camera eases.
            let loaded_fortress = raw_type.eq_ignore_ascii_case("BFRT")
                && entity.passenger_role.cargo_count() > 0;
            let use_fps_smoothed_pos = is_fps_self_view && !loaded_fortress
                && (cam_state.fps_use_model_fp || is_fps_self_air_3p || cat == EntityCategory::Infantry);
            let (entity_cx, entity_cz) = if use_fps_smoothed_pos {
                (cam_state.target_cell[0], cam_state.target_cell[1])
            } else {
                (raw_entity_cx, raw_entity_cz)
            };
            let ground_y_center = sample_terrain_world_y(live_terrain, entity_cx, entity_cz);
            let z_leptons_entity = pos.exact_z_leptons().unwrap_or_else(|| {
                i32::from(pos.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
            });
            let raw_entity_world_y = ((z_leptons_entity as f32
                / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                * ELEVATION_TO_WORLD)
                .max(if cat == EntityCategory::Aircraft {
                    f32::NEG_INFINITY
                } else {
                    ground_y_center
                });
            let entity_world_y = if sinking {
                // Assemble at sea level. Apply the retained depth once to all parts below.
                ground_y_center
            } else if cat == EntityCategory::Structure {
                crate::render::world_3d::golden_gate_origin(live_terrain, raw_type, pos.rx(), pos.ry())
                    .unwrap_or(raw_entity_world_y)
            } else if use_fps_smoothed_pos
                && let Some(smooth_y) = cam_state.fps_base_world_y
            {
                smooth_y
            } else {
                raw_entity_world_y
            };
            let entity_inside_board = if cat == EntityCategory::Structure && (fw > 1 || fh > 1) {
                let w = u16::from(fw.max(1));
                let h = u16::from(fh.max(1));
                (0..h).any(|dy| {
                    (0..w).any(|dx| {
                        inside_board(pos.rx().saturating_add(dx), pos.ry().saturating_add(dy))
                    })
                })
            } else {
                inside_board(pos.rx(), pos.ry())
            };
            let concealed = !entity_inside_board || if cat == EntityCategory::Structure {
                !is_revealed
            } else {
                !fog_visible
            } || (fog_enabled
                && !is_allied
                && entity.seen.visual_character == 5
                && Some(entity.stable_id()) != fps_unit_id);
            if concealed {
                replaced_entity_ids.insert(entity.stable_id());
                let levels_y = entity_world_y / ELEVATION_TO_WORLD;
                let iso_x = (entity_cx - entity_cz) * 30.0;
                let iso_y = (entity_cx + entity_cz) * 15.0 + 30.0 - levels_y * 15.0;
                shp_anchors.push(ShpParentAnchor {
                    iso_screen: [iso_x, iso_y],
                    pose_screen: entity.pose.screen,
                    world_anchor: Vec3::new(entity_cx, entity_world_y, entity_cz),
                    half_w_px: (f32::from(fw + fh).max(2.0) * 32.0).max(52.0),
                    half_h_up_px: if cat == EntityCategory::Structure {
                        (f32::from(fw + fh) * 30.0).max(185.0)
                    } else {
                        145.0
                    },
                    half_h_down_px: if cat == EntityCategory::Structure {
                        (f32::from(fw + fh) * 18.0).max(65.0)
                    } else {
                        55.0
                    },
                    replaced_by_vxl: true,
                    is_structure: cat == EntityCategory::Structure,
                    foot_min_xz: [pos.rx() as f32, pos.ry() as f32],
                    foot_max_xz: [
                        pos.rx() as f32 + f32::from(fw.max(1)),
                        pos.ry() as f32 + f32::from(fh.max(1)),
                    ],
                    max_top_y: entity_world_y,
                    entity_id: Some(entity.stable_id()),
                    airborne_jumpjet: false,
                });
                continue;
            }
            // Early 3D frustum + sun-shadow culling: skip matrix/VXL/GLB/anchor assembly for
            // entities far outside both the camera frustum and the sun shadow circle.
            let cull_r = f32::from(fw.max(fh).max(2)) * 0.75 + 6.5;
            let sdx = entity_cx - shadow_focus.0.x;
            let sdz = entity_cz - shadow_focus.0.z;
            let srad = shadow_focus.1 + cull_r;
            let near_shadow = sdx * sdx + sdz * sdz <= srad * srad;
            if !is_fps_self_view
                && Some(entity.stable_id()) != fps_unit_id
                && !near_shadow
                && !in_view(Vec3::new(entity_cx, entity_world_y + 0.6, entity_cz), cull_r)
            {
                replaced_entity_ids.insert(entity.stable_id());
                if !is_allied && !is_passive && fog_visible {
                    cur_live_enemies.insert(entity.stable_id());
                }
                continue;
            }

            let raw_upper_kind = raw_type.to_ascii_uppercase();
            let is_dog_inf = cat == EntityCategory::Infantry
                && matches!(raw_upper_kind.as_str(), "DOG" | "ADOG" | "YDOG" | "YADOG");
            let unit_on_water = !entity.on_bridge() && world_3d.water_at(pos.rx(), pos.ry()) && !over_low_deck(pos.rx(), pos.ry());
            let is_sea_stealth = cat == EntityCategory::Unit
                && unit_on_water
                && entity_world_y <= ground_y_center + 0.15
                && (object_type.is_some_and(|o| o.cloakable)
                    || matches!(raw_upper_kind.as_str(), "SUB" | "BSUB" | "SQD"));
            let (sea_lurk_submerge_frac, sea_lurk_clip) = if is_sea_stealth {
                let (cs, cd) = entity
                    .cloak
                    .as_ref()
                    .map_or((0, 0), |c| (c.state(), c.depth() as i32));
                naval_stealth_submerge_frac(
                    cs,
                    cd,
                    entity.seen.observer.cloaking_stages,
                    is_allied,
                    entity.seen.observer.detects_cloak,
                )
            } else {
                (0.0, false)
            };
            if unit_on_water && fog_visible && !sinking
                && !object_type.is_some_and(|o| o.underwater)
                && matches!(cat, EntityCategory::Infantry | EntityCategory::Unit)
                && (entity_world_y <= ground_y_center + 0.10
                    || matches!(raw_upper_kind.as_str(), "SAPC" | "LCRF" | "YHVR"))
                && (!is_sea_stealth || sea_lurk_submerge_frac < 0.50)
            {
                let step = (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                let wake_pos = Vec3::new(entity_cx, ground_y_center, entity_cz);
                let (heading, moving) = if is_fps_self_view {
                    let motion = world_3d.pilot_wake.motion(
                        entity.stable_id(), binary_frame, Vec3::new(raw_entity_cx, 0., raw_entity_cz),
                    );
                    (motion, motion != Vec3::ZERO)
                } else {
                    ((basis * voxel_body_facing(step)).transform_vector3(Vec3::X), entity.place.moving_now)
                };
                if moving && cat == EntityCategory::Unit { moving_ships.push(wake_pos); }
                cam_uniform.water.disturb(
                    wake_pos, heading,
                    if cat == EntityCategory::Infantry { 0.22 } else { 0.55 },
                    moving, (entity.stable_id() % 113) as f32 / 113.0,
                );
            } else if !unit_on_water
                && fog_visible
                && !sinking
                && cat == EntityCategory::Unit
                && entity_world_y <= ground_y_center + 0.36
            {
                let step = (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                let fwd = (basis * voxel_body_facing(step)).transform_vector3(Vec3::X);
                let unit_pos = Vec3::new(entity_cx, entity_world_y, entity_cz);
                let dist_sq = _eye.distance_squared(unit_pos);
                // Displacement-driven dual-track tread marks & sunlit dust trails: works for EVERY
                // grounded vehicle (vanilla tanks, FPS-piloted units, and user-added custom units)!
                if dist_sq < 56.0 * 56.0 {
                    let tread_col = if (theater - 1.0).abs() < 0.2 {
                        [0.42, 0.48, 0.58] // packed cool snow grooves
                    } else if (theater - 2.0).abs() < 0.2 {
                        [0.44, 0.34, 0.20] // pressed desert sand tracks
                    } else if (theater - 3.0).abs() < 0.2 {
                        [0.16, 0.16, 0.17] // dark asphalt/urban tire marks
                    } else {
                        [0.24, 0.20, 0.14] // damp mud/earth tank treads
                    };
                    let stamped = world_3d.vfx.stamp_vehicle_tread(
                        entity.stable_id(),
                        Vec3::new(entity_cx, ground_y_center, entity_cz),
                        [fwd.x, fwd.z],
                        tread_col,
                    );
                    if (stamped || entity.place.moving_now || entity.place.moving == Some(true))
                        && (binary_frame.wrapping_add(entity.stable_id() as u32)) % 8 == 0
                        && dist_sq < 38.0 * 38.0
                        && in_view(unit_pos, 2.5)
                    {
                        let rear = unit_pos - fwd * 0.32;
                        let dust_col = if (theater - 1.0).abs() < 0.2 {
                            [0.82, 0.88, 0.96]
                        } else if (theater - 2.0).abs() < 0.2 {
                            [0.84, 0.72, 0.52]
                        } else if (theater - 3.0).abs() < 0.2 {
                            [0.58, 0.57, 0.54]
                        } else {
                            [0.72, 0.66, 0.54]
                        };
                        world_3d.vfx.spawn_vehicle_dust(rear, -fwd * 0.45, dust_col);
                    }
                }
                // Tank headlights shelved for now so dynamic light slots stay focused on buildings, fires & combat!
            }
            let wants_health_bar = fog_visible && !sinking
                && matches!(
                    cat,
                    EntityCategory::Structure
                        | EntityCategory::Unit
                        | EntityCategory::Infantry
                        | EntityCategory::Aircraft
                )
                && object_type
                    .is_some_and(|obj| obj.strength > 0 && !obj.ares_firestorm_wall())
                && (!is_passive || selected || !nearby_hp);

            let mut entity_max_y = entity_world_y
                + match cat {
                    EntityCategory::Infantry => 0.45,
                    EntityCategory::Structure => 0.95,
                    _ => 0.55,
                };
            let mut entity_aabb_min = Vec3::splat(f32::INFINITY);
            let mut entity_aabb_max = Vec3::splat(f32::NEG_INFINITY);
            let mut shp_anchor_idx: Option<usize> = None;
            let mut replaced = false;
            let mut base_model_h = 0.0_f32;
            let is_fps_self_ctrl = is_fps_self_view && directly_controlled;
            let slope_type = live_terrain
                .and_then(|t| t.cell(pos.rx(), pos.ry()))
                .map_or(0, |c| if c.slope_type <= 16 { c.slope_type } else { 0 });
            let is_parachuted_air = frame.parachute_animation(entity.stable_id()).is_some()
                && entity_world_y > ground_y_center + 0.06;
            let para_t = now_secs as f32 + (entity.stable_id() as f32) * 1.13;
            let para_sway_x = (para_t * 2.05).sin() * 0.085;
            let para_sway_z = (para_t * 1.55 + 0.7).sin() * 0.115;
            let para_yaw_drift = (para_t * 0.85).cos() * 0.14;
            let (doing, stage) = entity.infantry_sprite_pose().unwrap_or((-1, 0));
            let span = |action| {
                rules
                    .and_then(|r| interner.animation_sequence_in_category(entity.type_ref(), cat.into(), r))
                    .and_then(|set| set.infantry_action(action))
                    .map_or(0, |entry| entry.frames_per_facing)
            };
            let motion_tick = ((now_secs * 30.0) as u32)
                .wrapping_add((entity.stable_id() as u32).wrapping_mul(7));
            let death_pose = if dying_pose
                && in_view(Vec3::new(entity_cx, entity_world_y + 0.5, entity_cz), 1.5)
            {
                world_3d.infantry_pose_frame_async(raw_type, doing, stage, span(doing), stage.max(0) as u32, motion_tick)
            } else {
                None
            };
            let is_dying_infantry = cat == EntityCategory::Infantry
                && death_pose.is_none() && (entity.health.current() <= 0 || dying_pose);
            if is_dying_infantry {
                effect_world_positions.insert(
                    entity.stable_id(),
                    Vec3::new(entity_cx, entity_world_y.max(ground_y_center) + 0.04, entity_cz),
                );
            }

            // Compute exact 3D coordinate & record parent anchors for non-voxel SHP entities (and SHP units like DLPH/SQD)
            let is_shp_unit_override = cat == EntityCategory::Unit && !entity.is_voxel();
            if !is_dying_infantry
                && (matches!(cat, EntityCategory::Structure | EntityCategory::Infantry)
                    || is_shp_unit_override)
            {
                let levels_y = entity_world_y / ELEVATION_TO_WORLD;
                let iso_x = (entity_cx - entity_cz) * 30.0;
                let iso_y = (entity_cx + entity_cz) * 15.0 + 30.0 - levels_y * 15.0;

                // Optional community 3D override under assets_3d/<TYPE_ID>.glb or <TYPE_ID>.vxl
                let inf_deployed_pose = cat == EntityCategory::Infantry
                    && (entity.is_fully_deployed()
                        || entity
                            .infantry_sprite_pose()
                            .is_some_and(|(doing, _)| matches!(doing, 28 | 29)));
                let mut upper_id = {
                    let base = spy_mask.and_then(|d| d.type_id()).map(|id| interner.resolve(id))
                        .unwrap_or(raw_type).to_ascii_uppercase();
                    if cat == EntityCategory::Infantry
                        && matches!(base.as_str(), "ENGINEER" | "ENGI" | "SENGINEER")
                    {
                        "YENGINEER".to_owned()
                    } else if inf_deployed_pose && base == "E1" {
                        "E1_DEPLOYED".to_string()
                    } else if inf_deployed_pose && base == "GGI" {
                        "GGI_DEPLOYED".to_string()
                    } else {
                        base
                    }
                };
                let national_flag = if cat == EntityCategory::Structure {
                    national_flag_mesh(&upper_id).filter(|_| {
                        world_3d.custom_vxl_limbs_at_frame_async(device, NATIONAL_FLAG_POLE, 0).is_some()
                    })
                } else {
                    None
                };
                if national_flag.is_some() {
                    upper_id = NATIONAL_FLAG_POLE.to_owned();
                }
                let hp_cat = object_type.map(|obj| {
                    crate::sim::combat::health_category(
                        entity.health.current(),
                        obj.strength,
                        rules.map_or(0.25, |r| r.general.condition_red),
                        rules.map_or(0.5, |r| r.general.condition_yellow),
                    )
                });
                let dmg_shade = match hp_cat {
                    Some(0) => 0.72,
                    Some(1) => 0.87,
                    _ => 1.0,
                };
                let vxl_tint_alpha = [
                    tint_alpha[0] * dmg_shade,
                    tint_alpha[1] * dmg_shade,
                    tint_alpha[2] * dmg_shade,
                    tint_alpha[3],
                ];
                let mut slice_params = [1.0_f32, 0.0, 1.0, 0.0];
                if cat == EntityCategory::Structure && entity.in_construction_bstate() {
                    let selling = entity.building_down();
                    let control = entity.building_construction_control();
                    let start = control[0];
                    let count = control[1].max(2);
                    let stage = entity.construction_stage_value();
                    let frac = ((stage - start) as f32 / (count - 1) as f32).clamp(0.05, 1.0);
                    let progress = if selling {
                        (1.0 - frac).clamp(0.04, 1.0)
                    } else {
                        frac
                    };
                    slice_params = [
                        progress,
                        entity_world_y,
                        entity_world_y + 2.0,
                        if selling { -1.0 } else { 1.0 },
                    ];
                }
                let inf_doing = if cat == EntityCategory::Infantry {
                    entity.infantry_sprite_pose().map(|(d, _)| d)
                } else {
                    None
                };
                let (inf_moving, inf_firing, inf_prone) = match inf_doing {
                    Some(doing) => (
                        matches!(doing, 3 | 6 | 17 | 24 | 37),
                        matches!(doing, 4 | 8 | 22 | 26 | 40 | 41),
                        matches!(doing, 2 | 6 | 8),
                    ),
                    None => (false, false, false),
                };
                let pilot_infantry = network && cat == EntityCategory::Infantry && sim.is_network_hero(entity.stable_id());
                let inf_moving = if pilot_infantry {
                    !inf_deployed_pose && entity.place.moving == Some(true)
                } else { inf_moving };
                let inf_firing = inf_firing || (cat == EntityCategory::Infantry && is_fps_self_ctrl
                    && cam_state.arm_fire_pose && !inf_deployed_pose && !inf_prone);
                let is_jumpjet_inf = cat == EntityCategory::Infantry
                    && (object_type.is_some_and(|o| {
                        o.jumpjet
                            || o.locomotor
                                == crate::rules::locomotor_type::LocomotorKind::Jumpjet
                    }) || matches!(upper_id.as_str(), "JJET" | "ROCK" | "JUMPJET"));
                let is_jumpjet_air = is_jumpjet_inf
                    && (entity_world_y > ground_y_center + 0.08
                        || entity
                            .infantry_sprite_pose()
                            .is_some_and(|(d, _)| matches!(d, 23 | 24)));
                let is_jumpjet_moving = is_jumpjet_air
                    && (inf_moving
                        || (Some(entity.stable_id()) == fps_unit_id
                            && cam_state.fps_was_moving_keys));
                let inf_cell = if cat == EntityCategory::Infantry {
                    live_terrain.and_then(|t| t.cell(pos.rx(), pos.ry()))
                } else {
                    None
                };
                let is_water_cell = cat == EntityCategory::Infantry && unit_on_water;
                let is_beach_cell = !entity.on_bridge() && inf_cell.is_some_and(|cell|
                    cell.land_type == crate::rules::terrain_rules::LandType::Beach as u8);
                let can_swim = cat == EntityCategory::Infantry
                    && object_type.is_some_and(|o| {
                        matches!(
                            o.movement_zone,
                            crate::rules::locomotor_type::MovementZone::AmphibiousDestroyer
                                | crate::rules::locomotor_type::MovementZone::Amphibious
                        ) || matches!(
                            o.speed_type,
                            crate::rules::locomotor_type::SpeedType::Amphibious
                        )
                    });
                let doing_swim = inf_doing.is_some_and(|d| matches!(d, 16..=22));
                let inf_in_water = cat == EntityCategory::Infantry
                    && !matches!(upper_id.as_str(), "YURIPR" | "YURIX")
                    && !is_parachuted_air
                    && !is_jumpjet_air
                    && entity_world_y <= ground_y_center + 0.08
                    && ((doing_swim && !pilot_infantry) || (can_swim && is_water_cell));
                let inf_prone = inf_prone && !inf_in_water;
                let inf_water_submerge_frac: f32 = if inf_in_water {
                    if is_beach_cell && !is_water_cell {
                        0.24
                    } else {
                        0.14
                    }
                } else {
                    0.0
                };
                let house_has_power = house_power_ok.get(&entity.owner()).copied().unwrap_or(true);
                let building_powered_active = cat == EntityCategory::Structure
                    && entity.is_object_alive()
                    && entity.building_online()
                    && entity.emp_remaining() <= 0
                    && !entity.is_warped_out()
                    && !entity.in_construction_bstate()
                    && house_has_power;
                let anim_phase = now_secs as f32 * if inf_firing { 18.0 } else if inf_moving { 11.0 } else { 2.4 }
                    + (entity.stable_id() as f32 * 0.73);
                let anim_frame = if cat == EntityCategory::Infantry {
                    let fps = if inf_firing {
                        16.0
                    } else if inf_moving {
                        12.0
                    } else {
                        6.0
                    };
                    ((now_secs * fps) as u32)
                        .wrapping_add((entity.stable_id() as u32).wrapping_mul(7))
                } else if cat == EntityCategory::Structure && !building_powered_active {
                    0
                } else {
                    ((now_secs * 16.0) as u32)
                        .wrapping_add((entity.stable_id() as u32).wrapping_mul(7))
                };
                let sea_actor = is_shp_unit_override && matches!(raw_upper_kind.as_str(), "SQD" | "DLPH");
                // Keep offscreen 3D anchors and shadows, but don't stream loops that
                // will be culled. Resume at the live clock as soon as they enter view.
                let animate_pose = is_fps_self_ctrl || ((sea_actor || cat == EntityCategory::Infantry)
                    && in_view(Vec3::new(entity_cx, entity_world_y + 0.5, entity_cz), 1.5));
                if sea_actor
                    && let Some(pose) = crate::render::world_3d::marine_pose(
                        &raw_upper_kind,
                        entity.place.moving == Some(true) || entity.place.moving_now,
                        entity.body_frame_counter.get(),
                        entity.unit_firing_counter.get(),
                        if animate_pose { (now_secs * 6.0) as u32 + (entity.stable_id() % 12) as u32 } else { 0 },
                    )
                    && world_3d.custom_vxl_limbs_at_frame_async(device, &pose, 0).is_some()
                {
                    upper_id = pose;
                }
                let mut using_inf_keypose = false;
                let mut pose_frame = anim_frame;
                if let Some((key, sample)) = death_pose {
                    upper_id = key;
                    pose_frame = sample;
                    using_inf_keypose = true;
                } else if cat == EntityCategory::Infantry
                    && (!inf_deployed_pose || matches!(upper_id.as_str(), "DESO" | "CIVAN" | "PTROOP" | "IVAN" | "YURI" | "YURIPR" | "TERROR"))
                {
                    let lookup_id = if is_jumpjet_inf && upper_id != "LUNR" {
                        "JUMPJET"
                    } else { upper_id.as_str() };
                    let selected = if matches!(doing, 27 | 31) {
                        doing
                    } else if inf_deployed_pose {
                        if doing == 29 { 29 } else { 28 }
                    } else if is_parachuted_air {
                        33
                    } else if is_jumpjet_air && !matches!(doing, 25 | 26) {
                        if inf_firing { 26 } else if is_jumpjet_moving { 24 } else { 23 }
                    } else if pilot_infantry && !is_jumpjet_air && !inf_firing
                        && !matches!(doing, 11..=15 | 20 | 21 | 25 | 34..=36 | 38 | 39)
                    {
                        pilot_ground_pose(doing, inf_moving, inf_in_water && is_water_cell)
                    } else if inf_in_water && is_water_cell && !matches!(doing, 16..=22) {
                        if inf_firing { 22 } else if inf_moving { 17 } else { 16 }
                    } else if is_fps_self_ctrl && inf_firing && !matches!(doing, 4 | 8 | 40 | 41) {
                        4
                    } else if pilot_infantry && !inf_moving && matches!(doing, 3 | 6 | 17 | 24 | 37) {
                        match doing { 6 => 2, 17 => 16, 24 => 23, _ => 0 }
                    } else if (is_fps_self_ctrl || pilot_infantry) && inf_moving && !inf_firing
                        && !matches!(doing, 3 | 6 | 37) {
                        3
                    } else {
                        doing
                    };
                    let pilot_stride = (pilot_infantry || is_fps_self_ctrl) && inf_moving
                        && matches!(selected, 3 | 6 | 17 | 24 | 37);
                    let (progress, length) = if is_fps_self_ctrl && cam_state.arm_fire_pose
                        && !matches!(doing, 4 | 8 | 22 | 26 | 27 | 29 | 31 | 40 | 41) {
                        (0,1)
                    } else if pilot_stride {
                        // Use the continuous presentation clock for pilot
                        // gait. A held/restarted SHP stage cannot freeze a stride.
                        (0, 0)
                    } else if selected == doing {
                        (stage, span(doing))
                    } else {
                        (0, 0)
                    };
                    let (pose_doing, pose_progress, pose_length) = if !animate_pose {
                        // Offscreen infantry keep their already-prewarmed IDLE/000 anchor for
                        // shadows and never trigger synchronous disk loads for offscreen combat,
                        // gait, paradrop, or death pose clips.
                        (0, 0, 0)
                    } else {
                        (selected, progress, length)
                    };
                    if let Some((key, sample)) = world_3d.infantry_pose_frame_async(
                        lookup_id, pose_doing, pose_progress, pose_length,
                        if !animate_pose || (cam_state.arm_fire_pose && is_fps_self_ctrl && selected != doing) {
                            0
                        } else if pilot_stride {
                            pilot_stride_clock(now_secs, entity.stable_id())
                        } else {
                            anim_frame
                        },
                        if animate_pose { motion_tick } else { 0 },
                    ) {
                        upper_id = key;
                        pose_frame = sample;
                        using_inf_keypose = true;
                    }
                }
                let (pose_lift_y, pose_extra_rot) = if cat == EntityCategory::Infantry {
                    if is_parachuted_air {
                        // Pendulum hang & arm-raised riser hold sway synchronized with PARACH.glb canopy.
                        let pitch_hang = -0.15 + para_sway_x * 0.55;
                        let roll_hang = para_sway_z * 0.75;
                        (
                            0.0,
                            Mat4::from_rotation_y(pitch_hang) * Mat4::from_rotation_x(roll_hang),
                        )
                    } else if is_jumpjet_air {
                        jumpjet_air_pose(
                            now_secs as f32 + entity.stable_id() as f32 * 0.67,
                            Some(entity.stable_id()) == fps_unit_id,
                        )
                    } else if inf_in_water {
                        let swim_bob = if is_water_cell {
                            (anim_phase * 1.1).sin() * 0.025
                        } else {
                            (anim_phase * 0.95).sin() * 0.020
                        };
                        let swim_pitch = if upper_id.contains("_SWIM_") || upper_id.contains("/SWIM/") { 0.0 } else if is_water_cell {
                            if inf_firing {
                                -0.78
                            } else if inf_moving {
                                -1.20
                            } else {
                                -0.96
                            }
                        } else if inf_moving {
                            -0.24
                        } else {
                            0.0
                        };
                        let swim_roll = if inf_moving {
                            (anim_phase * 1.35).sin() * if is_water_cell { 0.22 } else { 0.10 }
                        } else {
                            (anim_phase * 0.70).cos() * 0.05
                        };
                        (
                            swim_bob,
                            Mat4::from_rotation_x(swim_pitch) * Mat4::from_rotation_z(swim_roll),
                        )
                    } else if inf_deployed_pose || using_inf_keypose {
                        let kick_pitch = if inf_firing {
                            -(anim_phase.sin().abs() * 0.05)
                        } else if hit_flash > 0.0 {
                            -hit_flash * 0.08
                        } else {
                            0.0
                        };
                        (0.0, Mat4::from_rotation_x(kick_pitch))
                    } else {
                        let lift = if inf_moving {
                            anim_phase.sin().abs() * 0.055
                        } else if inf_prone {
                            -0.12
                        } else {
                            (anim_phase.sin() * 0.5 + 0.5) * 0.014
                        };
                        let sway_roll = if inf_moving { anim_phase.cos() * 0.09 } else { 0.0 };
                        let kick_pitch = if inf_firing {
                            -(anim_phase.sin().abs() * 0.14)
                        } else if hit_flash > 0.0 {
                            -hit_flash * 0.18
                        } else {
                            0.0
                        };
                        (lift, Mat4::from_rotation_x(kick_pitch) * Mat4::from_rotation_z(sway_roll))
                    }
                } else if cat == EntityCategory::Structure {
                    (0.0, Mat4::IDENTITY)
                } else {
                    let flinch = if hit_flash > 0.0 {
                        Mat4::from_rotation_x(-hit_flash * 0.06)
                    } else {
                        Mat4::IDENTITY
                    };
                    (0.0, flinch)
                };

                let pentagon_center = match (cat, upper_id.as_str()) {
                    (EntityCategory::Structure, "CAWA2D") => Some((entity_cx + 2.0, entity_cz + 2.0)),
                    (EntityCategory::Structure, "CAWA2A") => Some((entity_cx - 2.0, entity_cz + 2.0)),
                    (EntityCategory::Structure, "CAWA2C") => Some((entity_cx + 2.0, entity_cz - 2.0)),
                    (EntityCategory::Structure, "CAWA2B") => Some((entity_cx - 2.0, entity_cz - 2.0)),
                    _ => None,
                };
                if pentagon_center.is_none()
                    && !using_inf_keypose && !sea_actor
                    && let Some(img_raw) = object_type
                        .map(|o| o.image.trim())
                        .filter(|s| !s.is_empty())
                {
                    let img_upper = img_raw.to_ascii_uppercase();
                    if img_upper != upper_id
                        && world_3d
                            .custom_glb_max_y(device, queue, batch_renderer, &upper_id)
                            .is_none()
                        && (cat != EntityCategory::Structure
                            || world_3d
                                .custom_split_building_parts(device, &upper_id, anim_frame)
                                .is_none())
                        && world_3d
                            .custom_vxl_limbs_at_frame_async(device, &upper_id, anim_frame)
                            .is_none()
                    {
                        upper_id = img_upper;
                    }
                }
                // Preserve the asset ID for calibration and pose lookup. Only
                // the GPU mesh cache distinguishes close inspection from the overview.
                let close_mesh = if using_inf_keypose && animate_pose && !is_fps_self_1p
                    && upper_id.starts_with("INFANTRY_POSES/")
                    && _eye.distance_squared(Vec3::new(entity_cx, entity_world_y, entity_cz)) < 7.0 * 7.0
                {
                    world_3d.close_pose_mesh(device, &upper_id)
                } else { None };
                let render_key = close_mesh.as_deref().unwrap_or(&upper_id);
                if let Some((pent_cx, pent_cz)) = pentagon_center
                    && let Some(glb_max_y) =
                        world_3d.custom_glb_max_y(device, queue, batch_renderer, "CAPENTA")
                {
                    let key_cell = (pent_cx.round() as i32, pent_cz.round() as i32);
                    if rendered_pentagons.insert(key_cell) {
                        let model = Mat4::from_translation(Vec3::new(
                            pent_cx,
                            entity_world_y + pose_lift_y,
                            pent_cz,
                        ));
                        mesh_draws.push((
                            "CAPENTA".to_string(),
                            MeshInstanceGpu {
                                model: model.to_cols_array_2d(),
                                tint_alpha: vxl_tint_alpha,
                                house_rgb: entity_house_remap,
                            },
                        ));
                    }
                    entity_max_y = entity_max_y.max(entity_world_y + glb_max_y);
                    base_model_h = glb_max_y;
                    replaced = true;
                } else if national_flag.is_none() && !using_inf_keypose
                    && let Some(glb_max_y) =
                        world_3d.custom_glb_max_y(device, queue, batch_renderer, &upper_id)
                {
                    let rot_y = if cat == EntityCategory::Infantry {
                        let body_step =
                            (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                        let theta = std::f32::consts::PI
                            - (f32::from(body_step) / 32.0) * std::f32::consts::TAU;
                        Mat4::from_rotation_y(theta)
                    } else {
                        Mat4::IDENTITY
                    };
                    let draw_y = entity_world_y + pose_lift_y - glb_max_y * inf_water_submerge_frac;
                    let model = Mat4::from_translation(Vec3::new(
                        entity_cx,
                        draw_y,
                        entity_cz,
                    )) * rot_y * pose_extra_rot;
                    mesh_draws.push((
                        upper_id.clone(),
                        MeshInstanceGpu {
                            model: model.to_cols_array_2d(),
                            tint_alpha: vxl_tint_alpha,
                            house_rgb: entity_house_remap,
                        },
                    ));
                    if let Some((lmin, lmax)) = world_3d.custom_glb_local_bounds(&upper_id) {
                        expand_aabb_xform(&mut entity_aabb_min, &mut entity_aabb_max, model, lmin, lmax);
                    }
                    entity_max_y = entity_max_y.max(draw_y + glb_max_y);
                    base_model_h = glb_max_y;
                    replaced = true;
                } else if national_flag.is_none() && cat == EntityCategory::Structure
                    && let Some((split_parts, model_h)) =
                        world_3d.custom_split_building_parts(device, &upper_id, anim_frame)
                {
                    slice_params[2] = entity_world_y + model_h;
                    base_model_h = model_h;
                    let anchor = Mat4::from_translation(Vec3::new(
                        entity_cx,
                        entity_world_y + pose_lift_y,
                        entity_cz,
                    )) * basis;
                    let auto_paint_flag = if neutral_building {
                        VXL_NEUTRAL_BUILDING
                    } else if occupant_color.is_some() {
                        VXL_GARRISON_PAINT
                    } else if remap_row > 0
                        && !world_3d.custom_vxl_has_native_remap(&upper_id)
                        && cat != EntityCategory::Infantry
                    {
                        VXL_AUTO_PAINT
                    } else {
                        0_u32
                    };
                    let tstep =
                        (vxl_raster::voxel_facing_step_u16(entity.pose.turret) & 31) as u8;
                    let (_, rec_active) = entity.voxel_recoil();
                    let online = building_powered_active;
                    let t_anim = now_secs as f32 + (entity.stable_id() as f32) * 0.61;
                    let canonical_id = if upper_id == "AMRADR" {
                        "GAAIRC"
                    } else {
                        upper_id.as_str()
                    };
                    let struct_turret_rot = if is_fps_self_ctrl {
                        Mat4::from_rotation_z(-cam_state.fps_smooth_aim_yaw)
                    } else {
                        voxel_body_facing(tstep)
                    };
                    let mut slot1_xf = Mat4::IDENTITY;
                    for (slot, limb_idx, local, pivot_vxl) in split_parts {
                        let part_xf = if slot == 0 {
                            Mat4::IDENTITY
                        } else if canonical_id == "GTGCAN" {
                            // GTGCAN BODY ring hollow center sits at VXL (-10.0, 0), whereas
                            // PART_01 turntable base disc sits at (-12.1, 0). Spin around the
                            // turntable center and lock it directly onto the concrete ring center.
                            let src_piv = Vec3::new(-12.1, 0.0, pivot_vxl.z);
                            let dst_ring = Vec3::new(-10.0, 0.0, pivot_vxl.z);
                            let rec = if rec_active { -0.14_f32 } else { 0.0_f32 };
                            let motion = struct_turret_rot
                                * Mat4::from_translation(Vec3::new(rec, 0.0, 0.0));
                            Mat4::from_translation(dst_ring)
                                * motion
                                * Mat4::from_translation(-src_piv)
                        } else {
                            // Other turret cannons (`NAFLAK`, `NASAM`, etc.) and shipyard cranes
                            // rotate around the VXL origin (0, 0, pivot_vxl.z) rather than bounding-box center
                            // because barrels overhang asymmetrically along +X while the ring axis stays at origin.
                            let axis_piv = match canonical_id {
                                "GAAIRC" | "NARADR" | "YATECH" | "YAWEAP" => pivot_vxl,
                                _ => Vec3::new(0.0, 0.0, pivot_vxl.z),
                            };
                            let to_piv = Mat4::from_translation(axis_piv);
                            let from_piv = Mat4::from_translation(-axis_piv);
                            let motion = match canonical_id {
                                // Turret defense buildings rotate PART_01 horizontally to aim at targets
                                "NALASR" | "NAFLAK" | "NASAM" | "YAGGUN" => {
                                    let rec = if rec_active { -0.14_f32 } else { 0.0_f32 };
                                    let rec_z = if canonical_id == "NASAM" {
                                        rec * 0.7
                                    } else {
                                        0.0
                                    };
                                    struct_turret_rot
                                        * Mat4::from_translation(Vec3::new(rec, 0.0, rec_z))
                                }
                                // Radar dishes swing smoothly back and forth when online (not continuous 360 spin)
                                "GAAIRC" | "NARADR" => {
                                    let ang = if online {
                                        radar_swing_angle(t_anim)
                                    } else {
                                        0.0
                                    };
                                    Mat4::from_rotation_z(ang)
                                }
                                // Psi sensor & Yuri tech spires rotate smoothly when online
                                "NAPSIS" | "YATECH" => {
                                    let spd = if online { 2.0 } else { 0.0 };
                                    Mat4::from_rotation_z(t_anim * spd)
                                }
                                // Repair & shipyard crane arms sweep cleanly back and forth
                                "GADEPT" | "NADEPT" | "NAYARD" => {
                                    let ang = if online {
                                        (t_anim * 1.15).sin() * 0.42
                                    } else {
                                        0.0
                                    };
                                    Mat4::from_rotation_z(ang)
                                }
                                // Prism Tower (`ATESLA`): top prism crystal rotates + glowing charge core; Yuri Grinder crushes
                                "ATESLA" => {
                                    if online {
                                        let attacking = rec_active
                                            || (i64::from(sim.session().binary_frame())
                                                - entity.last_fire_frame.frame())
                                                <= 18;
                                        let spd = if attacking { 4.5 } else { 2.0 };
                                        Mat4::from_rotation_z(t_anim * spd)
                                    } else {
                                        Mat4::IDENTITY
                                    }
                                }
                                "YAGRND" => {
                                    let dz = if online {
                                        (t_anim * 4.0).sin() * 0.055
                                    } else {
                                        0.0
                                    };
                                    Mat4::from_translation(Vec3::new(0.0, 0.0, dz))
                                }
                                // Allied/Soviet/Yuri War Factory roof hatches & doors gentle mechanical cycle
                                "GAWEAP" | "NAWEAP" | "YAWEAP" => {
                                    let cyc = if online {
                                        (t_anim * 1.6).sin().max(0.0)
                                    } else {
                                        0.0
                                    };
                                    if canonical_id == "YAWEAP" && slot == 3 {
                                        if online {
                                            Mat4::from_rotation_z(t_anim * 1.4)
                                        } else {
                                            Mat4::IDENTITY
                                        }
                                    } else {
                                        Mat4::from_translation(Vec3::new(
                                            0.0,
                                            0.0,
                                            cyc * 0.10,
                                        ))
                                    }
                                }
                                _ => Mat4::IDENTITY,
                            };
                            to_piv * motion * from_piv
                        };
                        let key = VoxelMeshKey::new(&upper_id, 10 + slot, 0, limb_idx);
                        if slot == 1 {
                            slot1_xf = part_xf;
                        }
                        let part_mat = anchor * part_xf * local;
                        if let Some((lmin, lmax)) = world_3d.voxel_limb_local_bounds(&key) {
                            expand_aabb_xform(&mut entity_aabb_min, &mut entity_aabb_max, part_mat, lmin, lmax);
                        }
                        voxel_draws.push((
                            key,
                            VoxelInstanceGpu {
                                model: part_mat.to_cols_array_2d(),
                                tint_alpha: vxl_tint_alpha,
                                remap_and_pal: [remap_row, auto_paint_flag | material],
                                slice_params,
                            },
                        ));
                    }
                    entity_max_y = entity_max_y.max(entity_world_y + model_h);
                    let raw_split_upper = raw_type.to_ascii_uppercase();
                    if let Some(cal) = world_3d
                        .unit_muzzle_calibration(&raw_split_upper)
                        .or_else(|| world_3d.unit_muzzle_calibration(canonical_id))
                    {
                        let rotate_for_fps_turret = is_fps_self_ctrl
                            && matches!(canonical_id, "NALASR" | "NAFLAK" | "NASAM" | "YAGGUN");
                        let turret_xf = if cal.anchor.eq_ignore_ascii_case("body")
                            && !rotate_for_fps_turret
                        {
                            Mat4::IDENTITY
                        } else {
                            slot1_xf
                        };
                        let m_world = anchor * turret_xf;
                        let p1 = m_world.transform_point3(Vec3::from_array(cal.primary));
                        let p2 = cal.alt.map(|a| m_world.transform_point3(Vec3::from_array(a)));
                        let p3 = cal.third.map(|a| m_world.transform_point3(Vec3::from_array(a)));
                        unit_muzzle_tips.insert(entity.stable_id(), (p1, p2, p3));
                        unit_turret_tips.insert(entity.stable_id(), p1);
                        structure_beam_tips.push((
                            Vec3::new(entity_cx, entity_world_y, entity_cz),
                            p1,
                            canonical_id == "ATESLA",
                        ));
                    }
                    replaced = true;
                    // Animated 3D charge glow / arcs / beacon effects for key online structures
                    if online && fog_visible {
                        match canonical_id {
                            "ATESLA" => {
                                let apex = unit_turret_tips
                                    .get(&entity.stable_id())
                                    .copied()
                                    .unwrap_or_else(|| {
                                        Vec3::new(entity_cx, entity_world_y + model_h * 0.88, entity_cz)
                                    });
                                let attacking = rec_active
                                    || (i64::from(sim.session().binary_frame())
                                        - entity.last_fire_frame.frame())
                                        <= 18;
                                let pulse = 0.68 + 0.32 * (t_anim * if attacking { 10.0 } else { 3.5 }).sin();
                                if attacking {
                                    push_star_flare(
                                        &mut fx_add_verts,
                                        apex,
                                        0.38 * pulse,
                                        cam_right,
                                        cam_up,
                                        [0.62, 0.96, 1.0, 0.92 * pulse],
                                        t_anim * 0.9,
                                    );
                                }
                                let night_m = if mc_enabled_f > 0.5 {
                                    ((1.0 - cel.daylight) * 0.96 + cel.twilight * 0.52).clamp(0.22, 1.0)
                                } else {
                                    (1.0 - ambient).clamp(0.0, 1.0) * 0.85 + 0.18
                                };
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    apex,
                                    apex,
                                    [0.44, 0.90, 1.0],
                                    if attacking { 5.8 } else { 4.2 },
                                    if attacking { 1.05 } else { 0.46 * night_m },
                                );
                            }
                            "NAYARD" => {
                                let beacon = Vec3::new(entity_cx, entity_world_y + model_h * 0.78, entity_cz);
                                let pulse = 0.55 + 0.45 * (t_anim * 3.0).sin();
                                push_glow_disc(
                                    &mut fx_add_verts,
                                    beacon,
                                    0.18,
                                    cam_right,
                                    cam_up,
                                    [1.0, 0.42, 0.22, 0.65 * pulse],
                                );
                            }
                            "GAPILL" | "NASAM" | "NAFLAK" | "GTGCAN" | "BUNKER" | "YAGNTC" => {
                                // Defense turret directional night searchlight illuminating forward ground
                                let night_light_mul_glb = if mc_enabled_f > 0.5 {
                                    ((1.0 - cel.daylight) * 0.96 + cel.twilight * 0.52).clamp(0.22, 1.0)
                                } else {
                                    (1.0 - ambient).clamp(0.0, 1.0) * 0.85 + 0.18
                                };
                                if night_light_mul_glb > 0.42 {
                                    let tstep = (vxl_raster::voxel_facing_step_u16(entity.pose.turret) & 31) as u8;
                                    let dir = (basis * voxel_body_facing(tstep)).transform_vector3(Vec3::X);
                                    let s_from = Vec3::new(entity_cx, entity_world_y + model_h * 0.65, entity_cz) + dir * 0.45;
                                    let s_to = s_from + dir * 3.1 + Vec3::Y * -0.35;
                                    cam_uniform.combat.add(
                                        shadow_focus.0,
                                        s_from,
                                        s_to,
                                        [1.0, 0.92, 0.72],
                                        2.8,
                                        0.38 * night_light_mul_glb,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                } else if let Some((active_custom_key, mut limbs, model_h, _frame_cnt)) = {
                    // Genetic Mutator (`YAGNTC`) & Psychic Dominator (`YAPPET`/`YAPPPT`):
                    // use closed/retracted `*_IDLE` model when uncharged/offline,
                    // and extend/open into the ready model during the 1-minute countdown & ready state!
                    let idle_variant = match upper_id.as_str() {
                        "YAGNTC" => Some("YAGNTC_IDLE"),
                        "YAPPET" | "YAPPPT" => Some("YAPPET_IDLE"),
                        _ => None,
                    };
                    let sw_pre_charged = cat == EntityCategory::Structure
                        && idle_variant.is_some()
                        && building_powered_active
                        && !entity.in_construction_bstate()
                        && !entity.building_down()
                        && entity
                            .hud
                            .super_charges()
                            .iter()
                            .any(|line| line.ready_kind.is_some() || line.left <= 900);
                    if let Some(idle_key) = idle_variant
                        && !sw_pre_charged
                        && let Some((l, h, c)) =
                            world_3d.custom_vxl_limbs_at_frame_async(device, idle_key, pose_frame)
                    {
                        Some((idle_key, l, h, c))
                    } else {
                        world_3d
                            .custom_vxl_limbs_at_frame_async(device, &upper_id, pose_frame)
                            .map(|(l, h, c)| (upper_id.as_str(), l, h, c))
                    }
                } {
                    slice_params[2] = entity_world_y + model_h;
                    base_model_h = model_h;
                    let has_integrated_turret_custom = matches!(
                        upper_id.as_str(),
                        "NALASR" | "NASAM" | "YAGGUN"
                    );
                    let keep_upright = cat == EntityCategory::Infantry
                        || cat == EntityCategory::Aircraft
                        || is_jumpjet_air
                        || is_parachuted_air
                        || entity_world_y > ground_y_center + 0.08;
                    let effective_slope = if keep_upright { 0 } else { slope_type };
                    let body_rot = if cat == EntityCategory::Structure {
                        if has_integrated_turret_custom {
                            let tstep =
                                (vxl_raster::voxel_facing_step_u16(entity.pose.turret) & 31) as u8;
                            voxel_body_facing(tstep)
                        } else if upper_id == "GACNST" {
                        // Match original RA2 `GACNST.shp` isometric orientation: twin fins top-back,
                        // curved hangar bays front-right, crane left, paved tracks front-left!
                        Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2)
                    } else if upper_id == "NAMISL" && limbs.len() != 3 {
                            // Legacy 50x50x96 NAMISL needed +90 deg Z; new HD 144x144x115 NAMISL (3 limbs) is pre-aligned!
                            Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2)
                        } else if upper_id == "NATBNK" {
                            // `NATBNK.vxl` was authored with a ~3.4 deg diagonal tilt
                            // (z = -0.02998*x + 0.05075*y + 1.9029); level it dead-flat onto z = 0!
                            Mat4::from_translation(Vec3::new(0.0, 0.0, -1.90))
                                * Mat4::from_rotation_y((-0.02998_f32).atan())
                                * Mat4::from_rotation_x((-0.05075_f32).atan())
                        } else {
                            Mat4::IDENTITY
                        }
                    } else if cat == EntityCategory::Aircraft && is_fps_self_ctrl {
                        Mat4::from_rotation_z(-cam_state.fps_smooth_body_yaw)
                            * Mat4::from_rotation_y(cam_state.fps_smooth_pitch_lean)
                            * Mat4::from_rotation_x(cam_state.fps_smooth_turn_bank)
                    } else if cat == EntityCategory::Aircraft {
                        let body_step =
                            (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                        normal_fly_locomotor_matrix(
                            body_step,
                            entity.pose.angles[1],
                            entity.pose.angles[0],
                        )
                    } else if is_fps_self_ctrl {
                        compute_slope_rotation(effective_slope)
                            * Mat4::from_rotation_z(-cam_state.fps_smooth_body_yaw)
                    } else {
                        let body_step =
                            (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                        compute_slope_rotation(effective_slope) * voxel_body_facing(body_step)
                    };
                    // Morph animation for Slave Miner (`YAREFN`) deploy/undeploy construction transition
                    let deploy_morph_mat = if upper_id == "YAREFN" && entity.in_construction_bstate() {
                        let control = entity.building_construction_control();
                        let start = control[0];
                        let count = control[1].max(2);
                        let stage = entity.construction_stage_value();
                        let raw_frac = ((stage - start) as f32 / (count - 1) as f32).clamp(0.0, 1.0);
                        let prog = if entity.building_down() {
                            1.0 - raw_frac
                        } else {
                            raw_frac
                        };
                        let sxz = 0.62 + 0.38 * prog;
                        let sy = 0.72 + 0.28 * prog;
                        let heave = (prog * std::f32::consts::PI).sin() * 0.09;
                        if fog_visible && emit_smoke_tick {
                            world_3d.vfx.spawn_fps_impact(
                                Vec3::new(entity_cx, entity_world_y + 0.15, entity_cz),
                                [1.0, 0.68, 0.22],
                                false,
                                false,
                            );
                        }
                        slice_params = [1.0, 0.0, 1.0, 0.0];
                        Mat4::from_translation(Vec3::new(0.0, heave, 0.0))
                            * Mat4::from_scale(Vec3::new(sxz, sy, sxz))
                    } else if cat == EntityCategory::Infantry && inf_deployed_pose {
                        if fog_visible && emit_smoke_tick && raw_type.eq_ignore_ascii_case("DESO") {
                            super::view_3d_hud::push_terrain_ring(
                                &mut fx_add_verts,
                                live_terrain,
                                [entity_cx, entity_cz],
                                1.15,
                                20,
                                0.04,
                                [0.32, 1.0, 0.35, 0.45],
                                0.06,
                            );
                        }
                        Mat4::from_scale(Vec3::new(1.06, 0.96, 1.06))
                    } else {
                        Mat4::IDENTITY
                    };
                    let effective_submerge_frac = inf_water_submerge_frac.max(sea_lurk_submerge_frac);
                    let floating = sea_actor && unit_on_water;
                    let effective_water_clip = inf_in_water || sea_lurk_clip || floating;
                    let draw_world_y = if floating {
                        let draft = if raw_upper_kind == "SQD" { 0.082 } else { 0.136 };
                        ground_y_center - draft - 0.32 * sea_lurk_submerge_frac
                    } else if inf_in_water && is_water_cell {
                        if upper_id.contains("_SWIM_") || upper_id.contains("/SWIM/") {
                            ground_y_center + pose_lift_y * 0.5 - world_3d.swim_depth(render_key)
                        } else {
                            // Non-swim poses pivot around the torso in vxl_pose_rot.
                            entity_world_y
                        }
                    } else {
                        entity_world_y + pose_lift_y - model_h * effective_submerge_frac
                    };
                    let draw_vxl_tint_alpha = if sea_lurk_clip {
                        [
                            vxl_tint_alpha[0] * 0.78,
                            vxl_tint_alpha[1] * 0.90,
                            vxl_tint_alpha[2] * 1.05,
                            0.86,
                        ]
                    } else {
                        vxl_tint_alpha
                    };
                    if effective_water_clip
                        && !(cat == EntityCategory::Structure && entity.in_construction_bstate())
                    {
                        slice_params = [0.0, ground_y_center - 0.01, 0.0, 2.0];
                    }
                    if is_fps_self_1p {
                        fps_self_hidden_screens.push(entity.pose.screen);
                        fps_self_hidden_screens.push([iso_x, iso_y]);
                        fps_self_world_xz = Some([entity_cx, entity_cz]);
                        fps_self_rendered_3d = true;
                        if let Some(cut_z) = cam_state.fps_fp_clip_head_z {
                            slice_params = [
                                0.0,
                                entity_world_y + cut_z * VXL_TO_WORLD_SCALE,
                                0.0,
                                3.0,
                            ];
                        }
                    }
                    let anchor = Mat4::from_translation(Vec3::new(entity_cx, draw_world_y, entity_cz))
                        * deploy_morph_mat
                        * basis;
                    let auto_paint_flag = if neutral_building {
                        VXL_NEUTRAL_BUILDING
                    } else if occupant_color.is_some() {
                        VXL_GARRISON_PAINT
                    } else if remap_row > 0
                        && !world_3d.custom_vxl_has_native_remap(&upper_id)
                        && (cat != EntityCategory::Infantry || is_dog_inf)
                    {
                        VXL_AUTO_PAINT
                    } else {
                        0_u32
                    };
                    let online = building_powered_active;
                    let t_anim = now_secs as f32 + (entity.stable_id() as f32) * 0.61;
                    let night_light_mul = if mc_enabled_f > 0.5 {
                        ((1.0 - cel.daylight) * 0.96 + cel.twilight * 0.52).clamp(0.22, 1.0)
                    } else {
                        (1.0 - ambient).clamp(0.0, 1.0) * 0.85 + 0.18
                    };
                    if cat == EntityCategory::Structure && online && fog_visible {
                        let apex = Vec3::new(entity_cx, entity_world_y + model_h * 0.86, entity_cz);
                        let ent_seed = entity.stable_id();
                        match upper_id.as_str() {
                            "ATESLA" => {
                                let (_, rec_active) = entity.voxel_recoil();
                                let attacking = rec_active
                                    || (i64::from(sim.session().binary_frame())
                                        - entity.last_fire_frame.frame())
                                        <= 18;
                                let pulse = 0.68
                                    + 0.32 * (t_anim * if attacking { 10.0 } else { 3.5 }).sin();
                                if attacking {
                                    push_star_flare(
                                        &mut fx_add_verts,
                                        apex,
                                        0.42 * pulse,
                                        cam_right,
                                        cam_up,
                                        [0.62, 0.96, 1.0, 0.92 * pulse],
                                        t_anim * 0.8,
                                    );
                                }
                                let light_p = apex + Vec3::Y * 0.15;
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    light_p,
                                    light_p,
                                    [0.44, 0.90, 1.0],
                                    if attacking { 5.8 } else { 4.2 },
                                    if attacking { 1.05 } else { 0.46 * night_light_mul },
                                );
                            }
                            "TESLA" => {
                                // Soviet Tesla Coil (磁暴线圈 / 磁约束环): authentic high-voltage RA2
                                // crackling forked electric arcs leaping across all 3 copper induction rings
                                // up to the top terminal sphere (NO crude floating round glow ball!).
                                let attacking = (i64::from(sim.session().binary_frame())
                                    - entity.last_fire_frame.frame())
                                    <= 18;
                                let sphere = Vec3::new(entity_cx, entity_world_y + model_h * 0.82, entity_cz);
                                let ring_hi = Vec3::new(entity_cx, entity_world_y + model_h * 0.62, entity_cz);
                                let ring_mid = Vec3::new(entity_cx, entity_world_y + model_h * 0.44, entity_cz);
                                let ring_lo = Vec3::new(entity_cx, entity_world_y + model_h * 0.26, entity_cz);
                                let snap_rate = if attacking { 24.0 } else { 13.5 };
                                let snap = (t_anim * snap_rate) as u64;
                                let arc_r = if attacking { 0.48 } else { 0.36 };
                                let inten = if attacking { 1.0 } else { 0.86 };
                                let w_scale = if attacking { 1.25 } else { 0.95 };

                                for k in 0..3u64 {
                                    let s = snap.wrapping_mul(31).wrapping_add(ent_seed).wrapping_add(k * 97);
                                    let ang0 = ((s % 360) as f32).to_radians();
                                    let ang1 = ang0 + 1.15 + ((s / 7) % 100) as f32 * 0.012;
                                    let p_from = match k {
                                        0 => ring_lo + Vec3::new(ang0.cos() * arc_r, 0.0, ang0.sin() * arc_r),
                                        1 => ring_mid + Vec3::new(ang0.cos() * (arc_r * 0.92), 0.02, ang0.sin() * (arc_r * 0.92)),
                                        _ => ring_hi + Vec3::new(ang0.cos() * (arc_r * 0.78), 0.0, ang0.sin() * (arc_r * 0.78)),
                                    };
                                    let p_to = match k {
                                        0 => ring_hi + Vec3::new(ang1.cos() * (arc_r * 0.76), 0.0, ang1.sin() * (arc_r * 0.76)),
                                        1 => sphere + Vec3::new(ang1.cos() * 0.22, -0.06, ang1.sin() * 0.22),
                                        _ => sphere + Vec3::new(ang1.cos() * 0.16, 0.05, ang1.sin() * 0.16),
                                    };
                                    push_tesla_arc_cluster_3d(
                                        &mut fx_add_verts,
                                        p_from,
                                        p_to,
                                        cam_forward,
                                        cam_right,
                                        cam_up,
                                        s,
                                        inten,
                                        w_scale,
                                        true,
                                    );
                                }
                                let h_seed = snap.wrapping_mul(17).wrapping_add(ent_seed ^ 0x44f1);
                                let ha = ((h_seed % 360) as f32).to_radians();
                                let hp0 = ring_mid + Vec3::new(ha.cos() * arc_r, 0.0, ha.sin() * arc_r);
                                let hp1 = ring_mid + Vec3::new((ha + 2.2).cos() * arc_r, 0.04, (ha + 2.2).sin() * arc_r);
                                push_tesla_arc_cluster_3d(
                                    &mut fx_add_verts,
                                    hp0,
                                    hp1,
                                    cam_forward,
                                    cam_right,
                                    cam_up,
                                    h_seed,
                                    inten * 0.82,
                                    w_scale * 0.85,
                                    attacking,
                                );
                                // Dynamic electric-blue night/combat point light illuminating ground & nearby tanks
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    sphere,
                                    ring_mid,
                                    [0.22, 0.72, 1.0],
                                    if attacking { 6.4 } else { 4.8 },
                                    if attacking { 1.15 } else { 0.62 * night_light_mul },
                                );
                            }
                            "GAPOWR" => {
                                // Allied Power Plant: real dynamic warm-gold light illuminating turbine pit & base
                                // (no crude round glow orb pasted on top!).
                                let lp = Vec3::new(entity_cx, entity_world_y + model_h * 0.65, entity_cz);
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    lp,
                                    lp,
                                    [1.0, 0.72, 0.28],
                                    5.0,
                                    0.64 * night_light_mul,
                                );
                            }
                            "NAPOWR" => {
                                // Soviet Tesla Reactor (磁能发电厂): tightly fitted high-voltage
                                // electric arcs crackling across the central reactor orb & 3 inner prongs
                                // (compact area & radius so night light hugs the actual orb, never washing out surrounding tiles).
                                let sphere_ctr = Vec3::new(
                                    entity_cx,
                                    entity_world_y + model_h * 0.56,
                                    entity_cz,
                                );
                                let lower_ctr = Vec3::new(
                                    entity_cx,
                                    entity_world_y + model_h * 0.30,
                                    entity_cz,
                                );
                                let snap = (t_anim * 12.5) as u64;
                                for k in 0..2u64 {
                                    let s = snap.wrapping_mul(29).wrapping_add(ent_seed).wrapping_add(k * 61);
                                    let a0 = ((s % 360) as f32).to_radians();
                                    let a1 = a0 + 1.85 + ((s / 11) % 70) as f32 * 0.014;
                                    let p0 = sphere_ctr + Vec3::new(a0.cos() * 0.24, 0.04, a0.sin() * 0.24);
                                    let p1 = sphere_ctr + Vec3::new(a1.cos() * 0.22, -0.04, a1.sin() * 0.22);
                                    push_tesla_arc_cluster_3d(
                                        &mut fx_add_verts,
                                        p0,
                                        p1,
                                        cam_forward,
                                        cam_right,
                                        cam_up,
                                        s,
                                        0.76,
                                        0.58,
                                        true,
                                    );
                                }
                                {
                                    let s = snap.wrapping_mul(37).wrapping_add(ent_seed ^ 0x8b13);
                                    let a0 = ((s % 360) as f32).to_radians();
                                    let a1 = a0 + 0.85;
                                    let base_p = lower_ctr + Vec3::new(a0.cos() * 0.30, 0.0, a0.sin() * 0.30);
                                    let top_p = sphere_ctr + Vec3::new(a1.cos() * 0.20, -0.06, a1.sin() * 0.20);
                                    push_tesla_arc_cluster_3d(
                                        &mut fx_add_verts,
                                        base_p,
                                        top_p,
                                        cam_forward,
                                        cam_right,
                                        cam_up,
                                        s,
                                        0.72,
                                        0.54,
                                        true,
                                    );
                                }
                                // Compact focused electric-cyan night light centered on the reactor orb!
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    sphere_ctr,
                                    lower_ctr,
                                    [0.24, 0.76, 1.0],
                                    3.5,
                                    0.50 * night_light_mul,
                                );
                            }
                            "NANRCT" => {
                                // Soviet Nuclear / Fusion Reactor (核子/聚变发电厂):
                                // Self-emissive reactor vents in shader + backlit rising cooling-tower steam
                                // + strong Cherenkov emerald dynamic night point light (NO crude green ball!).
                                let core_p = Vec3::new(entity_cx, entity_world_y + model_h * 0.56, entity_cz);
                                let vent_p = Vec3::new(entity_cx, entity_world_y + model_h * 0.88, entity_cz);
                                if (binary_frame.wrapping_add(ent_seed as u32)) % 16 == 0
                                    && _eye.distance_squared(vent_p) < 48.0 * 48.0
                                {
                                    let steam_col = [
                                        0.72 * (1.0 - night_light_mul * 0.45) + 0.22 * night_light_mul,
                                        0.86 * (1.0 - night_light_mul * 0.18) + 0.90 * night_light_mul * 0.25,
                                        0.78 * (1.0 - night_light_mul * 0.38) + 0.48 * night_light_mul * 0.30,
                                    ];
                                    world_3d.vfx.spawn_cooling_steam(vent_p + Vec3::Y * 0.08, steam_col);
                                }
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    vent_p,
                                    core_p,
                                    [0.20, 1.0, 0.46],
                                    6.4,
                                    0.82 * night_light_mul,
                                );
                            }
                            "YAPOWR" => {
                                let core = Vec3::new(entity_cx, entity_world_y + model_h * 0.58, entity_cz);
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    core,
                                    core,
                                    [0.76, 0.30, 1.0],
                                    5.0,
                                    0.64 * night_light_mul,
                                );
                            }
                            "GAAIRC" | "AMRADR" | "NARADR" => {
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    apex,
                                    apex,
                                    [0.36, 0.86, 1.0],
                                    3.8,
                                    0.42 * night_light_mul,
                                );
                            }
                            "NAPSIS" | "YATECH" => {
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    apex,
                                    apex,
                                    [0.86, 0.32, 1.0],
                                    4.6,
                                    0.56 * night_light_mul,
                                );
                            }
                            "YAGRND" => {}
                            "YAPSYT" => {
                                for k in 0..2 {
                                    let ang = t_anim * 2.2 + k as f32 * std::f32::consts::PI;
                                    let orb = apex + Vec3::new(ang.cos() * 0.32, 0.04, ang.sin() * 0.32);
                                    push_star_flare(&mut fx_add_verts, orb, 0.14, cam_right, cam_up, [1.0, 0.55, 1.0, 0.82], t_anim + k as f32);
                                }
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    apex,
                                    apex,
                                    [0.92, 0.30, 1.0],
                                    4.8,
                                    0.58 * night_light_mul,
                                );
                            }
                            "GACSPH" | "GAWEAT" | "NAIRON" | "NAMISL" => {
                                let col = match upper_id.as_str() {
                                    "GACSPH" => [0.20, 0.94, 1.0],
                                    "GAWEAT" => [0.18, 0.96, 0.56],
                                    "NAIRON" => [1.0, 0.18, 0.10],
                                    _ => [1.0, 0.46, 0.12],
                                };
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    apex,
                                    apex,
                                    col,
                                    5.6,
                                    0.68 * night_light_mul,
                                );
                            }
                            "GAYARD" | "YAYARD" => {
                                let col = if upper_id == "YAYARD" {
                                    [0.82, 0.32, 1.0]
                                } else {
                                    [0.36, 0.88, 1.0]
                                };
                                let p = Vec3::new(entity_cx, entity_world_y + model_h * 0.72, entity_cz);
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    p,
                                    p,
                                    col,
                                    4.0,
                                    0.44 * night_light_mul,
                                );
                            }
                            "GAPILL" | "NASAM" | "NAFLAK" | "GTGCAN" | "BUNKER" | "YAGNTC" => {
                                // Defense turret directional night searchlight illuminating forward ground
                                let night_light_mul_glb = if mc_enabled_f > 0.5 {
                                    ((1.0 - cel.daylight) * 0.96 + cel.twilight * 0.52).clamp(0.22, 1.0)
                                } else {
                                    (1.0 - ambient).clamp(0.0, 1.0) * 0.85 + 0.18
                                };
                                if night_light_mul_glb > 0.42 {
                                    let tstep = (vxl_raster::voxel_facing_step_u16(entity.pose.turret) & 31) as u8;
                                    let dir = (basis * voxel_body_facing(tstep)).transform_vector3(Vec3::X);
                                    let s_from = Vec3::new(entity_cx, entity_world_y + model_h * 0.65, entity_cz) + dir * 0.45;
                                    let s_to = s_from + dir * 3.1 + Vec3::Y * -0.35;
                                    cam_uniform.combat.add(
                                        shadow_focus.0,
                                        s_from,
                                        s_to,
                                        [1.0, 0.92, 0.72],
                                        2.8,
                                        0.38 * night_light_mul_glb,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    let is_nuke_silo = upper_id == "NAMISL";
                    let nuke_open_frame = entity.turret_anim_frame.frame();
                    // Check if a live ascending Nuclear Missile (`NukeUp`) is currently launching from
                    // this silo! Keep the twin armored doors WIDE OPEN while the rocket climbs clear
                    // of the silo (`climb_y < 14.0`), suppress the static inner rocket mesh so there
                    // is no duplicate missile, and ONLY smoothly close the doors AFTER the missile clears!
                    let mut nuke_live_ascending = false;
                    let mut nuke_post_launch_open = 0.0_f32;
                    let mut nuke_suppress_static_rocket = false;
                    if is_nuke_silo {
                        let ent_id = entity.stable_id();
                        for (_proj_id, projectile) in sim.projectiles().iter() {
                            let ptype = projectile
                                .payload()
                                .projectile_type()
                                .map(|id| interner.resolve(id).to_ascii_uppercase());
                            if ptype
                                .as_deref()
                                .is_some_and(|n| n.contains("NUKE") && !n.contains("DOWN"))
                            {
                                let pw = projectile_coord_to_world(projectile.position());
                                let dx = pw.x - entity_cx;
                                let dz = pw.z - entity_cz;
                                if dx * dx + dz * dz < 3.8 * 3.8 {
                                    let climb_y = pw.y - entity_world_y;
                                    nuke_suppress_static_rocket = true;
                                    if climb_y < 14.0 {
                                        nuke_live_ascending = true;
                                        world_3d.vfx.nuke_silo_launch_open.insert(ent_id, now_secs);
                                    }
                                }
                            }
                        }
                        if nuke_live_ascending {
                            nuke_post_launch_open = 1.0;
                        } else if let Some(&last_open) = world_3d.vfx.nuke_silo_launch_open.get(&ent_id) {
                            let elapsed = (now_secs - last_open).max(0.0) as f32;
                            if elapsed < 1.65 {
                                nuke_suppress_static_rocket = true;
                                // Hold briefly (0.25s) as rocket clears sky, then smoothly close over 1.3s
                                nuke_post_launch_open = if elapsed <= 0.25 {
                                    1.0
                                } else {
                                    (1.0 - (elapsed - 0.25) / 1.30).clamp(0.0, 1.0)
                                };
                            } else {
                                world_3d.vfx.nuke_silo_launch_open.remove(&ent_id);
                            }
                        }
                    }
                    // Superweapon 1-minute countdown (`left <= 900` frames at 15 FPS) & ready stage:
                    // drives Iron Curtain red orb + white energy curtain, Weather Control cyan-green orbs
                    // + lightning, Chronosphere opening dome + core + rotating coils, and Nuclear Silo
                    // opening twin blast doors + rising missile!
                    let (sw_open_frac, sw_charge_intensity) = if cat == EntityCategory::Structure
                        && online
                        && !entity.in_construction_bstate()
                        && !entity.building_down()
                        && matches!(
                            upper_id.as_str(),
                            "NAIRON" | "GAWEAT" | "GACSPH" | "NAMISL" | "YAGNTC" | "YAPPET" | "YAPPPT"
                        )
                    {
                        let mut best_open = 0.0_f32;
                        let mut best_charge = 0.0_f32;
                        for line in entity.hud.super_charges() {
                            if line.ready_kind.is_some() || line.left <= 0 {
                                best_open = 1.0;
                                best_charge = 1.0;
                            } else if line.left <= 900 {
                                let open = ((900 - line.left) as f32 / 30.0).clamp(0.0, 1.0);
                                let charge = (0.50 + 0.50 * (1.0 - line.left as f32 / 900.0)).clamp(0.50, 1.0);
                                best_open = best_open.max(open);
                                best_charge = best_charge.max(charge);
                            }
                        }
                        if is_nuke_silo && (nuke_open_frame > 0 || nuke_post_launch_open > 0.0) {
                            let lo = nuke_post_launch_open
                                .max((nuke_open_frame as f32 / 6.0).clamp(0.0, 1.0));
                            best_open = best_open.max(lo);
                            best_charge = best_charge.max(lo);
                        }
                        (best_open, best_charge)
                    } else if is_nuke_silo && (nuke_open_frame > 0 || nuke_post_launch_open > 0.0) {
                        let lo = nuke_post_launch_open
                            .max((nuke_open_frame as f32 / 6.0).clamp(0.0, 1.0));
                        (lo, lo)
                    } else {
                        (0.0, 0.0)
                    };
                    // Emit dedicated 3D Superweapon 1-minute / ready VFX & intense dynamic combat lights!
                    if sw_charge_intensity > 0.02 && fog_visible && !limbs.is_empty() {
                        let to_world = anchor * body_rot;
                        let ent_seed = entity.stable_id();
                        match upper_id.as_str() {
                            "NAIRON" => {
                                let orb_ctr = to_world.transform_point3(Vec3::new(-0.14, -0.63, 52.38));
                                let base_ctr = to_world.transform_point3(Vec3::new(-0.14, -0.63, 10.5));
                                let orb_edge = to_world.transform_point3(Vec3::new(20.66, -0.63, 52.38));
                                let orb_r = orb_edge.distance(orb_ctr).max(0.28);
                                crate::render::world_3d_fx::push_iron_curtain_ready_fx(
                                    &mut fx_add_verts,
                                    orb_ctr,
                                    base_ctr,
                                    orb_r,
                                    cam_forward,
                                    cam_right,
                                    cam_up,
                                    t_anim,
                                    sw_charge_intensity,
                                    ent_seed,
                                );
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    orb_ctr,
                                    base_ctr,
                                    [1.0, 0.14, 0.08],
                                    6.8,
                                    (0.85 + 0.45 * night_light_mul) * sw_charge_intensity,
                                );
                            }
                            "GAWEAT" => {
                                let top_orb = to_world.transform_point3(Vec3::new(0.0, 0.0, 67.3));
                                let top_edge = to_world.transform_point3(Vec3::new(22.0, 0.0, 67.3));
                                let orb_r = top_edge.distance(top_orb).max(0.32);
                                let outer_orbs = [
                                    to_world.transform_point3(Vec3::new(0.0, 46.7, 23.8)),
                                    to_world.transform_point3(Vec3::new(0.0, -46.7, 23.8)),
                                    to_world.transform_point3(Vec3::new(46.7, 0.0, 23.8)),
                                    to_world.transform_point3(Vec3::new(-46.7, 0.0, 23.8)),
                                ];
                                crate::render::world_3d_fx::push_weather_control_ready_fx(
                                    &mut fx_add_verts,
                                    top_orb,
                                    outer_orbs,
                                    orb_r,
                                    cam_forward,
                                    cam_right,
                                    cam_up,
                                    t_anim,
                                    sw_charge_intensity,
                                    ent_seed,
                                );
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    top_orb,
                                    Vec3::new(entity_cx, entity_world_y + 0.5, entity_cz),
                                    [0.18, 0.96, 0.56],
                                    7.2,
                                    (0.88 + 0.48 * night_light_mul) * sw_charge_intensity,
                                );
                            }
                            "GACSPH" if sw_open_frac > 0.06 => {
                                let core_ctr = to_world.transform_point3(Vec3::new(43.0, 0.0, 26.0));
                                let rim_pt = to_world.transform_point3(Vec3::new(43.0 + 34.0, 0.0, 26.0));
                                let chamber_r = rim_pt.distance(core_ctr).max(0.40);
                                crate::render::world_3d_fx::push_chronosphere_ready_fx(
                                    &mut fx_add_verts,
                                    core_ctr,
                                    chamber_r,
                                    cam_forward,
                                    cam_right,
                                    cam_up,
                                    t_anim,
                                    sw_open_frac,
                                    sw_charge_intensity,
                                    ent_seed,
                                );
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    core_ctr,
                                    core_ctr,
                                    [0.16, 0.92, 1.0],
                                    6.8,
                                    (0.92 + 0.45 * night_light_mul) * sw_open_frac * sw_charge_intensity,
                                );
                            }
                            "NAMISL" if sw_open_frac > 0.06 => {
                                let pit_ctr = to_world.transform_point3(Vec3::new(0.0, 0.0, 12.0));
                                let pit_edge = to_world.transform_point3(Vec3::new(28.0, 0.0, 12.0));
                                let pit_r = pit_edge.distance(pit_ctr).max(0.32);
                                crate::render::world_3d_fx::push_nuke_silo_ready_fx(
                                    &mut fx_add_verts,
                                    pit_ctr,
                                    pit_r,
                                    cam_forward,
                                    cam_right,
                                    cam_up,
                                    t_anim,
                                    sw_open_frac,
                                    sw_charge_intensity,
                                );
                                if (binary_frame.wrapping_add(ent_seed as u32)) % 14 == 0
                                    && _eye.distance_squared(pit_ctr) < 52.0 * 52.0
                                {
                                    world_3d.vfx.spawn_cooling_steam(
                                        pit_ctr + Vec3::Y * 0.16,
                                        [0.92, 0.72, 0.56],
                                    );
                                }
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    pit_ctr + Vec3::Y * 0.45,
                                    pit_ctr,
                                    [1.0, 0.42, 0.08],
                                    6.2,
                                    (0.84 + 0.42 * night_light_mul) * sw_open_frac * sw_charge_intensity,
                                );
                            }
                            "YAGNTC" | "YAPPET" | "YAPPPT" => {
                                let is_gen = upper_id == "YAGNTC";
                                let top_z = if is_gen { 134.0 } else { 106.0 };
                                let base_z = if is_gen { 42.0 } else { 82.0 };
                                let spire_top = to_world.transform_point3(Vec3::new(0.0, 0.0, top_z));
                                let spire_base = to_world.transform_point3(Vec3::new(0.0, 0.0, base_z));
                                let rim_r = to_world
                                    .transform_point3(Vec3::new(28.0, 0.0, base_z))
                                    .distance(spire_base)
                                    .max(0.32);
                                crate::render::world_3d_fx::push_yuri_superweapon_ready_fx(
                                    &mut fx_add_verts,
                                    spire_top,
                                    spire_base,
                                    rim_r,
                                    cam_forward,
                                    cam_right,
                                    cam_up,
                                    t_anim,
                                    sw_charge_intensity,
                                    is_gen,
                                    ent_seed,
                                );
                                cam_uniform.combat.add(
                                    shadow_focus.0,
                                    spire_top,
                                    spire_base,
                                    [0.90, 0.24, 1.0],
                                    6.8,
                                    (0.86 + 0.46 * night_light_mul) * sw_charge_intensity,
                                );
                            }
                            _ => {}
                        }
                    }
                    let tstep =
                        (vxl_raster::voxel_facing_step_u16(entity.pose.turret) & 31) as u8;
                    let struct_turret_rot = if is_fps_self_ctrl {
                        Mat4::from_rotation_z(-cam_state.fps_smooth_aim_yaw)
                    } else {
                        voxel_body_facing(tstep)
                    };
                    let (_, rec_active) = entity.voxel_recoil();
                    let attacking = rec_active
                        || (i64::from(sim.session().binary_frame()) - entity.last_fire_frame.frame())
                            <= 18;
                    // Frame 2 in the stock civilian art replaces the regular
                    // facade only while occupied and above the damage threshold.
                    // Sparse additions are in the original building's model space.
                    if cat == EntityCategory::Structure && fog_visible && civilian_garrison
                        && let Some(facade) = occupied_facade(
                            &upper_id, entity.passenger_role.occupants_count(),
                            entity.health.current() <= object_type.map_or(0, |o| o.strength / 2),
                            !entity.in_construction_bstate(),
                        )
                        && let Some((pieces, _, _)) =
                            world_3d.custom_vxl_limbs_at_frame_async(device, &facade, 0)
                    {
                        for (idx, part) in pieces.into_iter().enumerate() {
                            voxel_draws.push((
                                VoxelMeshKey::new(&facade, 0, 0, idx),
                                VoxelInstanceGpu {
                                    model: (anchor * body_rot * part).to_cols_array_2d(),
                                    tint_alpha: draw_vxl_tint_alpha,
                                    remap_and_pal: [remap_row, material],
                                    slice_params,
                                },
                            ));
                        }
                    }
                    if upper_id == "DRON" {
                        world_3d.pose_drone(
                            entity.stable_id(),
                            binary_frame,
                            Vec3::new(entity_cx, -entity_cz, 0.0),
                            body_rot,
                            &mut limbs,
                        );
                    }
                    let sockets = world_3d.infantry_ports(&upper_id, &limbs);
                    let mut muzzle_pose = pose_extra_rot;
                    let first_limb = voxel_draws.len();
                    let is_hd_nuke_silo = is_nuke_silo && limbs.len() == 3;
                    let actor_mesh = VoxelMeshKey::new(
                        if active_custom_key != upper_id {
                            active_custom_key
                        } else {
                            render_key
                        },
                        0,
                        0,
                        0,
                    );
                    for (limb_idx, local) in limbs.into_iter().enumerate() {
                        if is_nuke_silo && !is_hd_nuke_silo && limb_idx == 1 && nuke_open_frame <= 0 && sw_open_frac <= 0.05 {
                            continue;
                        }
                        let missile_lift_xf = if is_hd_nuke_silo && (limb_idx == 1 || limb_idx == 2) && sw_open_frac > 0.001 {
                            // Authentic RA2 NAMISL_F: both shells stay hinged together at the rear spine
                            // `(0, +22)` and swing open ±45° to form a connected 90° right-angle V-cradle!
                            let angle = sw_open_frac * 45.0_f32.to_radians();
                            let spine = Vec3::new(0.0, 22.0, 0.0);
                            if limb_idx == 1 {
                                rotate_around_vxl_pivot(spine, -angle)
                            } else {
                                rotate_around_vxl_pivot(spine, angle)
                            }
                        } else if is_nuke_silo && !is_hd_nuke_silo && limb_idx == 1 {
                            if nuke_open_frame > 0 {
                                let dz_vxl = 8.0 + (nuke_open_frame as f32 * 4.5).clamp(0.0, 56.0);
                                Mat4::from_translation(Vec3::new(0.0, 0.0, dz_vxl))
                            } else {
                                // Smoothly elevate Nuclear Missile into armed ready posture inside the opened silo pit
                                let z_scale = 0.55 + 0.45 * sw_open_frac;
                                Mat4::from_translation(Vec3::new(0.0, 0.0, 4.0 * sw_open_frac))
                                    * Mat4::from_scale(Vec3::new(1.0, 1.0, z_scale))
                            }
                        } else if is_nuke_silo && !is_hd_nuke_silo && (limb_idx == 2 || limb_idx == 3) && sw_open_frac > 0.001 {
                            let angle = sw_open_frac * 78.0_f32.to_radians();
                            if limb_idx == 2 {
                                rotate_around_vxl_pivot(Vec3::new(-24.0, -32.0, 0.0), -angle)
                            } else {
                                rotate_around_vxl_pivot(Vec3::new(-24.0, 32.0, 0.0), angle)
                            }
                        } else if upper_id == "GACSPH" && limb_idx == 1 && sw_open_frac > 0.001 {
                            // Authentic RA2 GACSPH: front half-dome retracts backward cleanly inside fixed rear half!
                            let piv = Vec3::new(37.14, 0.0, 14.5);
                            let angle = -sw_open_frac * 86.0_f32.to_radians();
                            let tuck = 1.0 - 0.08 * sw_open_frac;
                            Mat4::from_translation(piv)
                                * Mat4::from_rotation_y(angle)
                                * Mat4::from_scale(Vec3::splat(tuck))
                                * Mat4::from_translation(-piv)
                        } else if limb_idx == 1 && upper_id == "ATESLA" && online {
                            let spd = if attacking { 4.5 } else { 2.0 };
                            Mat4::from_rotation_z(t_anim * spd)
                        } else if limb_idx == 1
                            && (upper_id == "GAAIRC" || upper_id == "AMRADR")
                            && online
                        {
                            // Swing Airforce Command HQ radar dish back and forth around its exact mast neck
                            rotate_around_vxl_pivot(
                                Vec3::new(-50.0, -0.8, 0.0),
                                radar_swing_angle(t_anim),
                            )
                        } else if limb_idx == 1 && upper_id == "NARADR" && online {
                            // Swing Soviet Radar main dish back and forth around its exact mast center
                            rotate_around_vxl_pivot(
                                Vec3::new(0.6, 0.7, 0.0),
                                radar_swing_angle(t_anim),
                            )
                        } else if limb_idx == 1 && upper_id == "NAPSIS" && online {
                            // Spin Psychic Sensor upper spire smoothly around its central mast axis
                            rotate_around_vxl_pivot(Vec3::new(0.62, -0.22, 0.0), t_anim * 2.0)
                        } else if limb_idx == 1 && upper_id == "YAPSYT" && online {
                            // Spin Psychic Tower upper 4 coiled prongs + spire around exact deck pivot
                            rotate_around_vxl_pivot(Vec3::new(-0.67, -1.59, 0.0), t_anim * 1.8)
                        } else if limb_idx == 1 && upper_id == "GASPYSAT" && online {
                            // Rotate Spy Satellite front-left tower small upper radar dish around exact mast pivot
                            rotate_around_vxl_pivot(Vec3::new(-23.4, -26.0, 0.0), t_anim * 1.8)
                        } else if limb_idx == 1 && upper_id == "YACNST" && online {
                            // Rotate Yuri Construction Yard top tower dish when powered
                            rotate_around_vxl_pivot(Vec3::new(16.25, 54.75, 0.0), t_anim * 1.6)
                        } else if limb_idx == 1 && upper_id == "YAWEAP" && online {
                            // Rotate Yuri War Factory left tower forked beacon when powered
                            rotate_around_vxl_pivot(Vec3::new(-49.0, -1.7, 0.0), t_anim * 1.4)
                        } else if limb_idx == 1 && upper_id == "YATECH" && online {
                            // Rotate Yuri Battle Lab upper psychic antenna vane around its dome center
                            rotate_around_vxl_pivot(Vec3::new(-30.3, -2.5, 0.0), t_anim * 2.0)
                        } else if upper_id == "GAROBO" && matches!(limb_idx, 1..=3) && online {
                            // Spin Robot Control Center 3 outer tower dishes around each tower's exact pivot
                            let piv = match limb_idx {
                                1 => Vec3::new(7.14, 17.25, 0.0),
                                2 => Vec3::new(-32.78, -7.18, 0.0),
                                _ => Vec3::new(11.77, -31.04, 0.0),
                            };
                            rotate_around_vxl_pivot(
                                piv,
                                t_anim * 1.8 + (limb_idx as f32) * 0.85,
                            )
                        } else if limb_idx == 1 && upper_id == "NADEPT" && online {
                            // Sweep Soviet Service Depot crane boom back and forth over the repair pad
                            rotate_around_vxl_pivot(
                                Vec3::new(-60.4, -3.0, 0.0),
                                (t_anim * 1.15).sin() * 0.42,
                            )
                        } else if limb_idx == 1 && upper_id == "NAFLAK" {
                            // Rotate only the Flak Cannon upper AA turret around its exact pedestal pivot
                            // (new HD NAFLAK resting barrel points at +81.4 deg; align cleanly to +X!)
                            let piv = Vec3::new(0.0, -2.3, 0.0);
                            let rec = if rec_active { -0.14_f32 } else { 0.0_f32 };
                            Mat4::from_translation(piv)
                                * struct_turret_rot
                                * Mat4::from_translation(Vec3::new(rec, 0.0, 0.0))
                                * Mat4::from_rotation_z(-81.4_f32.to_radians())
                                * Mat4::from_translation(-piv)
                        } else if limb_idx == 1 && upper_id == "GTGCAN" {
                            // Rotate ONLY upper Grand Cannon turret around exact turntable pivot (-7.8, -8.1)
                            // (new HD GTGCAN resting barrel points at +42.3 deg; align cleanly to +X!)
                            let piv = Vec3::new(-7.8, -8.1, 0.0);
                            let rec = if rec_active { -0.14_f32 } else { 0.0_f32 };
                            Mat4::from_translation(piv)
                                * struct_turret_rot
                                * Mat4::from_translation(Vec3::new(rec, 0.0, 0.0))
                                * Mat4::from_rotation_z(-42.3_f32.to_radians())
                                * Mat4::from_translation(-piv)
                        } else {
                            Mat4::IDENTITY
                        };
                        let key = VoxelMeshKey { limb_idx, ..actor_mesh };
                        let limb_bounds = world_3d.voxel_limb_local_bounds(&key);
                        let vxl_pose_rot = if inf_in_water && !upper_id.contains("_SWIM_") && !upper_id.contains("/SWIM/") {
                            if is_water_cell {
                                let p = if inf_firing {
                                    0.72
                                } else if inf_moving {
                                    1.26
                                } else {
                                    0.94
                                };
                                let r = if inf_moving {
                                    (anim_phase * 1.15).sin() * 0.24
                                } else {
                                    (anim_phase * 0.65).cos() * 0.05
                                };
                                let yaw_wiggle = if inf_moving {
                                    (anim_phase * 1.15).cos() * 0.07
                                } else {
                                    0.0
                                };
                                let center_vxl = limb_bounds
                                    .map(|(lmin, lmax)| {
                                        let xform = missile_lift_xf * local;
                                        let a = xform.transform_point3(Vec3::from_array(lmin));
                                        let b = xform.transform_point3(Vec3::from_array(lmax));
                                        (a + b) * 0.5
                                    })
                                    .unwrap_or(Vec3::new(0.0, 0.0, 12.0));
                                let target_z = if inf_firing {
                                    0.8 + (anim_phase * 0.8).sin() * 0.35
                                } else if inf_moving {
                                    -0.4 + (anim_phase * 1.15).sin() * 0.60
                                } else {
                                    0.2 + (anim_phase * 0.70).sin() * 0.45
                                };
                                Mat4::from_translation(Vec3::new(0.0, 0.0, target_z))
                                    * Mat4::from_rotation_z(yaw_wiggle)
                                    * Mat4::from_rotation_y(p)
                                    * Mat4::from_rotation_x(r)
                                    * Mat4::from_translation(-center_vxl)
                            } else {
                                let p = if inf_moving { 0.18 } else { 0.0 };
                                let r = if inf_moving {
                                    (anim_phase * 1.35).sin() * 0.09
                                } else {
                                    (anim_phase * 0.70).cos() * 0.04
                                };
                                Mat4::from_rotation_y(p) * Mat4::from_rotation_x(r)
                            }
                        } else {
                            pose_extra_rot
                        };
                        if limb_idx == 0 && cat == EntityCategory::Infantry {
                            muzzle_pose = vxl_pose_rot;
                        }
                        let part_mat = anchor * body_rot * vxl_pose_rot * missile_lift_xf * local;
                        if let Some((lmin, lmax)) = limb_bounds {
                            expand_aabb_xform(&mut entity_aabb_min, &mut entity_aabb_max, part_mat, lmin, lmax);
                        }
                        let limb_slice = if slice_params[3] == 0.0
                            && sw_charge_intensity > 0.02
                            && limb_idx == 1
                        {
                            if upper_id == "NAIRON" {
                                // Dedicated full-orb glowing molten crimson-red Iron Curtain sphere
                                [sw_charge_intensity, 0.0, 0.0, -20.0]
                            } else if upper_id == "GAWEAT" {
                                // Dedicated full-orb ionized yellow-green Weather Control spheres
                                [sw_charge_intensity, 0.0, 0.0, -21.0]
                            } else {
                                slice_params
                            }
                        } else {
                            slice_params
                        };
                        voxel_draws.push((
                            key,
                            VoxelInstanceGpu {
                                model: part_mat.to_cols_array_2d(),
                                tint_alpha: draw_vxl_tint_alpha,
                                remap_and_pal: [remap_row, auto_paint_flag | material],
                                slice_params: limb_slice,
                            },
                        ));
                    }
                    // For the new HD 3-limb NAMISL (SILO_BASE + SHELL_L + SHELL_R), render the standalone
                    // 3D `NAMISL_ROCKET` rising cleanly right between the two opened Hammer & Sickle shells!
                    if is_hd_nuke_silo
                        && !nuke_suppress_static_rocket
                        && (sw_open_frac > 0.05 || nuke_open_frame > 0)
                        && let Some((r_limbs, _, _)) =
                            world_3d.custom_vxl_limbs_at_frame_async(device, "NAMISL_ROCKET", 0)
                    {
                        let r_xf = if nuke_open_frame > 0 {
                            let dz_vxl = 8.0 + (nuke_open_frame as f32 * 4.5).clamp(0.0, 56.0);
                            Mat4::from_translation(Vec3::new(0.0, -3.0, dz_vxl))
                        } else {
                            let z_scale = 0.50 + 0.44 * sw_open_frac;
                            Mat4::from_translation(Vec3::new(0.0, -3.0 * sw_open_frac, 4.0 * sw_open_frac))
                                * Mat4::from_scale(Vec3::new(0.86, 0.86, z_scale))
                        };
                        for (r_idx, r_local) in r_limbs.into_iter().enumerate() {
                            let r_key = VoxelMeshKey::new("NAMISL_ROCKET", 0, 0, r_idx);
                            let r_mat = anchor * body_rot * r_xf * r_local;
                            if let Some((lmin, lmax)) = world_3d.voxel_limb_local_bounds(&r_key) {
                                expand_aabb_xform(&mut entity_aabb_min, &mut entity_aabb_max, r_mat, lmin, lmax);
                            }
                            voxel_draws.push((
                                r_key,
                                VoxelInstanceGpu {
                                    model: r_mat.to_cols_array_2d(),
                                    tint_alpha: draw_vxl_tint_alpha,
                                    remap_and_pal: [remap_row, material],
                                    slice_params,
                                },
                            ));
                        }
                    }
                    // Use the bounds of the limbs actually drawn. In
                    // particular NAMISL's stowed missile adds no height.
                    let has_custom_sw_anim = sw_charge_intensity > 0.02
                        && matches!(
                            upper_id.as_str(),
                            "NAIRON" | "GAWEAT" | "GACSPH" | "NAMISL" | "YAGNTC" | "YAPPET" | "YAPPPT"
                        );
                    if slice_params[3] == 0.0 && entity_aabb_max.y > entity_world_y {
                        if !has_custom_sw_anim
                            && let Some(palette) = super::view_3d_hud::ready_super_palette(entity, fog_visible)
                        {
                            for (_, part) in &mut voxel_draws[first_limb..] {
                                part.slice_params = [-f32::from(palette), entity_world_y, entity_aabb_max.y, 0.];
                            }
                        } else if raw_type.eq_ignore_ascii_case("NAPOWR") {
                            let h = (entity_aabb_max.y - entity_world_y).max(1.0);
                            let sp_y = entity_world_y + h * 0.56;
                            for (_, part) in &mut voxel_draws[first_limb..] {
                                part.slice_params = [entity_cx, sp_y, entity_cz, -7.0];
                            }
                        }
                    }
                    let raw_type_upper = raw_type.to_ascii_uppercase();
                    let cal_key = if cat == EntityCategory::Infantry && inf_deployed_pose {
                        if raw_type_upper == "E1" {
                            "E1_DEPLOYED"
                        } else if raw_type_upper == "GGI" {
                            "GGI_DEPLOYED"
                        } else {
                            raw_type_upper.as_str()
                        }
                    } else {
                        raw_type_upper.as_str()
                    };
                    let cal_alias = match cal_key {
                        "SEAL" => Some("GHOST"),
                        "ROCK" | "JJET" => Some("JUMPJET"),
                        "BRUT" => Some("BRUTE"),
                        _ => None,
                    };
                    if let Some((primary, alt)) = sockets {
                        // Use the exact pose drawn, including wrist, weapon and
                        // recoil transforms, rather than a standing offset.
                        let to_world = anchor * body_rot * muzzle_pose;
                        let primary = to_world.transform_point3(primary);
                        let alt = alt.map(|p| to_world.transform_point3(p));
                        unit_muzzle_tips.insert(entity.stable_id(), (primary, alt, None));
                        unit_turret_tips.insert(entity.stable_id(), primary);
                    } else if let Some(cal) = world_3d
                        .unit_muzzle_calibration(cal_key)
                        .or_else(|| cal_alias.and_then(|k| world_3d.unit_muzzle_calibration(k)))
                    {
                        let turret_xf = if cal.anchor != "body" && upper_id == "NAFLAK" {
                            let rec = if rec_active { -0.14_f32 } else { 0.0_f32 };
                            struct_turret_rot * Mat4::from_translation(Vec3::new(rec, 0.0, 0.0))
                        } else if cal.anchor != "body" && upper_id == "GTGCAN" {
                            let piv = Vec3::new(-5.5, -5.2, 0.0);
                            let rec = if rec_active { -0.14_f32 } else { 0.0_f32 };
                            Mat4::from_translation(piv)
                                * struct_turret_rot
                                * Mat4::from_translation(Vec3::new(rec, 0.0, 0.0))
                                * Mat4::from_translation(-piv)
                        } else {
                            Mat4::IDENTITY
                        };
                        let m_world = anchor * body_rot * muzzle_pose * turret_xf;
                        let [primary_delta, alt_delta] = cal.pose_offsets.get(&upper_id)
                            .copied().unwrap_or_default();
                        let p1 = m_world.transform_point3(
                            Vec3::from_array(cal.primary) + Vec3::from_array(primary_delta),
                        );
                        let p2 = cal.alt.map(|a| m_world.transform_point3(
                            Vec3::from_array(a) + Vec3::from_array(alt_delta),
                        ));
                        unit_muzzle_tips.insert(entity.stable_id(), (p1, p2, None));
                        unit_turret_tips.insert(entity.stable_id(), p1);
                        if cat == EntityCategory::Structure {
                            structure_beam_tips.push((
                                Vec3::new(entity_cx, entity_world_y, entity_cz),
                                p1,
                                upper_id == "ATESLA",
                            ));
                        }
                    }
                    if let Some(flag_mesh) = national_flag
                        && world_3d.custom_glb_max_y(device, queue, batch_renderer, flag_mesh).is_some()
                    {
                        // Shared pole coordinates in the authored French VXL, below its finial.
                        let top = (anchor * body_rot * pose_extra_rot)
                            .transform_point3(Vec3::new(0.88, 6.75, 136.0));
                        let model = Mat4::from_translation(top)
                            * Mat4::from_rotation_y(-0.48);
                        mesh_draws.push((
                            flag_mesh.to_owned(),
                            MeshInstanceGpu {
                                model: model.to_cols_array_2d(),
                                tint_alpha: draw_vxl_tint_alpha,
                                house_rgb: [0.0, 0.0, 0.0, -1.0],
                            },
                        ));
                    }
                    entity_max_y = entity_max_y.max(draw_world_y + model_h);
                    replaced = true;
                }

                shp_anchor_idx = Some(shp_anchors.len());
                if replaced {
                    replaced_entity_ids.insert(entity.stable_id());
                    if cat == EntityCategory::Structure {
                        replaced_structure_ids.insert(entity.stable_id());
                        building_visual_info.insert(
                            entity.stable_id(),
                            (
                                [entity_cx, entity_world_y, entity_cz],
                                [f32::from(fw.max(1)), f32::from(fh.max(1))],
                                base_model_h,
                            ),
                        );
                    }
                }
                if is_fps_self_1p && cat == EntityCategory::Infantry {
                    voxel_draws.truncate(first_voxel);
                    mesh_draws.truncate(first_mesh);
                    fps_self_rendered_3d = false;
                    continue;
                }
                if replaced
                    && cat == EntityCategory::Infantry
                    && entity_world_y > ground_y_center + 0.08
                {
                    replaced_air_infantry.push([iso_x, iso_y]);
                }
                shp_anchors.push(ShpParentAnchor {
                    iso_screen: [iso_x, iso_y],
                    pose_screen: entity.pose.screen,
                    world_anchor: Vec3::new(entity_cx, entity_world_y, entity_cz),
                    half_w_px: (f32::from(fw + fh).max(2.0) * 32.0).max(52.0),
                    half_h_up_px: if cat == EntityCategory::Structure {
                        (f32::from(fw + fh) * 30.0).max(185.0)
                    } else {
                        145.0
                    },
                    half_h_down_px: if cat == EntityCategory::Structure {
                        (f32::from(fw + fh) * 18.0).max(65.0)
                    } else {
                        55.0
                    },
                    replaced_by_vxl: replaced,
                    is_structure: cat == EntityCategory::Structure,
                    foot_min_xz: [pos.rx() as f32, pos.ry() as f32],
                    foot_max_xz: [
                        pos.rx() as f32 + f32::from(fw.max(1)),
                        pos.ry() as f32 + f32::from(fh.max(1)),
                    ],
                    max_top_y: entity_max_y,
                    entity_id: Some(entity.stable_id()),
                    airborne_jumpjet: cat == EntityCategory::Infantry
                        && is_jumpjet_air
                        && !replaced,
                });
            }

            let is_disguised_unit = cat == EntityCategory::Unit
                && entity.disguise.as_ref().is_some_and(|d| d.is_disguised());
            let mut mirage_disguised_3d = false;
            let mut hide_enemy_mirage_hp = false;
            if is_disguised_unit
                && let Some(disguise_ref) = entity.disguise.as_ref().and_then(|d| d.type_id())
            {
                let d_upper = interner.resolve(disguise_ref).to_ascii_uppercase();
                let snow_d_upper = is_snow_theater.then(|| format!("{d_upper}_SNO"));
                let vxl_candidates = [
                    snow_d_upper.as_deref().unwrap_or(""),
                    d_upper.as_str(),
                    if is_snow_theater { "TREE01_SNO" } else { "" },
                    "TREE01",
                ];
                let vxl_tree_key = vxl_candidates
                    .into_iter()
                    .filter(|k| !k.is_empty())
                    .find(|k| world_3d.custom_vxl_limbs_at_frame_async(device, k, 0).is_some())
                    .map(str::to_string);
                let glb_tree_key = if vxl_tree_key.is_some() {
                    None
                } else if world_3d
                    .custom_glb_max_y(device, queue, batch_renderer, &d_upper)
                    .is_some()
                {
                    Some(d_upper)
                } else if world_3d
                    .custom_glb_max_y(device, queue, batch_renderer, "TREE01")
                    .is_some()
                {
                    Some("TREE01".to_string())
                } else {
                    None
                };
                if vxl_tree_key.is_some() || glb_tree_key.is_some() {
                    let is_friendly_view = viewer_id.is_none_or(|v| {
                        entity.owner() == v
                            || sim.house_alliances().is_allied(interner, v, entity.owner())
                    });
                    let tree_alpha = if is_friendly_view { 0.72 } else { 1.0 };
                    if let Some(tkey) = vxl_tree_key {
                        if let Some((limbs, model_h, _)) =
                            world_3d.custom_vxl_limbs_at_frame_async(device, &tkey, 0)
                        {
                            entity_max_y = entity_max_y.max(entity_world_y + model_h);
                            let anchor = Mat4::from_translation(Vec3::new(
                                entity_cx,
                                entity_world_y,
                                entity_cz,
                            )) * basis;
                            for (limb_idx, local) in limbs.into_iter().enumerate() {
                                voxel_draws.push((
                                    VoxelMeshKey::new(&tkey, 0, 0, limb_idx),
                                    VoxelInstanceGpu {
                                        model: (anchor * local).to_cols_array_2d(),
                                        tint_alpha: [
                                            tint_alpha[0],
                                            tint_alpha[1],
                                            tint_alpha[2],
                                            tree_alpha,
                                        ],
                                        remap_and_pal: [0, 0],
                                        slice_params: [1.0, 0.0, 1.0, 0.0],
                                    },
                                ));
                            }
                        }
                    } else if let Some(tkey) = glb_tree_key {
                        let max_h = world_3d
                            .custom_glb_max_y(device, queue, batch_renderer, &tkey)
                            .unwrap_or(1.8);
                        entity_max_y = entity_max_y.max(entity_world_y + max_h);
                        mesh_draws.push((
                            tkey,
                            MeshInstanceGpu {
                                model: Mat4::from_translation(Vec3::new(
                                    entity_cx,
                                    entity_world_y,
                                    entity_cz,
                                ))
                                .to_cols_array_2d(),
                                tint_alpha: [
                                    tint_alpha[0],
                                    tint_alpha[1],
                                    tint_alpha[2],
                                    tree_alpha,
                                ],
                                house_rgb: [0.0; 4],
                            },
                        ));
                    }
                    if is_friendly_view && fog_visible {
                        let m_col = if hc == house_colors::NO_REMAP {
                            [0.32, 0.96, 0.56]
                        } else if let Some(rref) = rules {
                            let [r, g, b] = house_colors::house_text_rgb(&rref.color_schemes, hc);
                            [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0]
                        } else {
                            [0.32, 0.96, 0.56]
                        };
                        super::view_3d_hud::push_terrain_ring(
                            &mut fx_add_verts,
                            live_terrain,
                            [entity_cx, entity_cz],
                            0.62,
                            16,
                            0.035,
                            [m_col[0], m_col[1], m_col[2], 0.55],
                            0.04,
                        );
                    }
                    replaced = true;
                    replaced_entity_ids.insert(entity.stable_id());
                    mirage_hidden_world_xz.push([entity_cx, entity_cz]);
                    let levels_y = entity_world_y / ELEVATION_TO_WORLD;
                    mirage_hidden_screens.push(entity.pose.screen);
                    mirage_hidden_screens.push([
                        (entity_cx - entity_cz) * 30.0,
                        (entity_cx + entity_cz) * 15.0 + 30.0 - levels_y * 15.0,
                    ]);
                    mirage_disguised_3d = true;
                    hide_enemy_mirage_hp = !is_friendly_view && !selected;
                }
            }

            let custom_handles_own_turret = replaced
                && matches!(
                    raw_type.to_ascii_uppercase().as_str(),
                    "GTGCAN"
                        | "NALASR"
                        | "NAFLAK"
                        | "NASAM"
                        | "YAGGUN"
                        | "ATESLA"
                        | "GAAIRC"
                        | "AMRADR"
                        | "NARADR"
                        | "NAPSIS"
                        | "YATECH"
                        | "GAWEAP"
                        | "NAWEAP"
                        | "YAWEAP"
                        | "NAYARD"
                        | "GADEPT"
                        | "NADEPT"
                        | "YAGRND"
                        | "NAMISL"
                );
            let is_nuke_silo = raw_type.eq_ignore_ascii_case("NAMISL");
            let nuke_open_frame = entity.turret_anim_frame.frame();
            let wants_structure_turret_vxl = cat == EntityCategory::Structure
                && !custom_handles_own_turret
                && (!is_nuke_silo || nuke_open_frame > 0)
                && object_type
                    .is_some_and(|obj| obj.turret_anim_is_voxel && entity.is_object_alive());
            let docked_spawns = entity
                .spawn_manager
                .as_ref()
                .map(|m| m.count_docked_spawns());
            let total_spawns = object_type.map_or(0, |o| o.spawns_number.max(0) as usize);
            let no_spawn_alt_name = if cat == EntityCategory::Unit
                && !entity.is_fully_deployed()
                && object_type.is_some_and(|o| o.no_spawn_alt())
                && let Some(docked) = docked_spawns
                && (docked == 0 || (total_spawns > 1 && docked < total_spawns))
            {
                let alt = format!("{raw_type}WO");
                unit_atlas.model(&alt).is_some().then_some(alt)
            } else {
                None
            };
            let drawn_vxl_type: std::borrow::Cow<'_, str> =
                if cat == EntityCategory::Unit && entity.is_fully_deployed() {
                    object_type
                        .and_then(|o| o.unloading_class.as_deref())
                        .map_or(std::borrow::Cow::Borrowed(raw_type), std::borrow::Cow::Borrowed)
                } else if let Some(alt) = no_spawn_alt_name.as_ref() {
                    std::borrow::Cow::Borrowed(alt.as_str())
                } else {
                    std::borrow::Cow::Borrowed(raw_type)
                };
            let drawn_object_type = rules
                .and_then(|r| r.object(drawn_vxl_type.as_ref()))
                .or(object_type);
            if !mirage_disguised_3d
                && (entity.is_voxel()
                    || matches!(cat, EntityCategory::Unit | EntityCategory::Aircraft)
                    || wants_structure_turret_vxl)
            {
                let voxel_id = voxel_image_id(drawn_vxl_type.as_ref(), rules);
                let (part_model_id, matched_model) =
                    if let Some(m) = unit_atlas.model(drawn_vxl_type.as_ref()) {
                        (drawn_vxl_type.as_ref(), Some(m))
                    } else {
                        (voxel_id.as_str(), unit_atlas.model(&voxel_id))
                    };
                if let Some(model) = matched_model {
                    let drawn_upper = drawn_vxl_type.to_ascii_uppercase();
                    let body_step = if loaded_fortress {
                        crate::util::direction_tables::step32_from_facing16(entity.body_facing_current(binary_frame))
                    } else {
                        (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8
                    };
                    let turret_step =
                        (vxl_raster::voxel_facing_step_u16(entity.pose.turret) & 31) as u8;
                    let half_sizes = model
                        .body()
                        .and_then(|b| {
                            crate::rules::voxel_asset_catalog::voxel_tilt_half_sizes(b.vxl())
                        })
                        .unwrap_or([0.0, 0.0]);
                    let vxl_slope = if cat == EntityCategory::Infantry
                        || cat == EntityCategory::Aircraft
                        || entity_world_y > ground_y_center + 0.15
                    {
                        0
                    } else {
                        slope_type
                    };
                    let base_body_rot = if cat == EntityCategory::Aircraft {
                        if is_fps_self_ctrl && is_fps_self_1p {
                            cam_state.flight_body_rotation()
                        } else if is_fps_self_ctrl {
                            Mat4::from_rotation_z(-cam_state.fps_smooth_body_yaw)
                                * Mat4::from_rotation_y(cam_state.fps_smooth_pitch_lean)
                                * Mat4::from_rotation_x(cam_state.fps_smooth_turn_bank)
                        } else if entity.locomotor.as_ref().is_some_and(|l| l.rocket().is_some()) {
                            rocket_locomotor_matrix(body_step, entity.pose.rocket_pitch)
                        } else {
                            normal_fly_locomotor_matrix(
                                body_step,
                                entity.pose.angles[1],
                                entity.pose.angles[0],
                            )
                        }
                    } else if cat == EntityCategory::Structure {
                        Mat4::IDENTITY
                    } else if is_fps_self_ctrl && !loaded_fortress {
                        compute_slope_rotation(vxl_slope)
                            * Mat4::from_rotation_z(-cam_state.fps_smooth_body_yaw)
                    } else {
                        compute_slope_rotation(vxl_slope) * voxel_body_facing(body_step)
                    };
                    let body_rot = if cat == EntityCategory::Aircraft || cat == EntityCategory::Structure {
                        base_body_rot
                    } else if is_fps_self_ctrl && !loaded_fortress {
                        if crate::map::voxel_pose::voxel_tilt_applies(pose_angles) {
                            let (lift, tilt) = crate::map::voxel_pose::voxel_tilt_frame(
                                pose_angles,
                                half_sizes,
                            );
                            lift * base_body_rot * tilt
                        } else {
                            base_body_rot
                        }
                    } else {
                        ground_locomotor_matrix(
                            vxl_slope,
                            None,
                            body_step,
                            pose_angles,
                            half_sizes,
                        )
                    };
                    // Hover locomotion supplies the same vertical motion at rest and under way.
                    let body_rot = if drawn_upper == "AMCV" {
                        body_rot * Mat4::from_rotation_z(3.0_f32.to_radians())
                    } else {
                        body_rot
                    };
                    if cat == EntityCategory::Unit
                        && fog_visible
                        && emit_smoke_tick
                        && entity.pose.angles[1].abs() > 0.03
                    {
                        world_3d.vfx.spawn_fps_impact(
                            Vec3::new(entity_cx, entity_world_y + 0.08, entity_cz),
                            [0.72, 0.62, 0.45],
                            false,
                            false,
                        );
                    }

                    let std_model_h = model.body().map_or(0.8_f32, |b| {
                        let mut hz = 0.5_f32;
                        for l in &b.vxl().limbs {
                            hz = hz.max(l.bounds[5] - l.bounds[2]);
                        }
                        (hz * VXL_TO_WORLD_SCALE).max(0.5)
                    });
                    let std_draw_y = if cat != EntityCategory::Structure {
                        entity_world_y - std_model_h * sea_lurk_submerge_frac
                    } else {
                        entity_world_y
                    };
                    let sea_slice_params = if sea_lurk_clip && cat != EntityCategory::Structure {
                        [0.0, ground_y_center - 0.01, 0.0, 2.0]
                    } else {
                        [1.0, 0.0, 1.0, 0.0]
                    };
                    let sea_tint_alpha = if sea_lurk_clip && cat != EntityCategory::Structure {
                        [
                            tint_alpha[0] * 0.78,
                            tint_alpha[1] * 0.90,
                            tint_alpha[2] * 1.05,
                            0.86,
                        ]
                    } else {
                        tint_alpha
                    };
                    let body_anchor = Mat4::from_translation(Vec3::new(
                        entity_cx,
                        std_draw_y,
                        entity_cz,
                    )) * basis;
                    let turret_anchor = if cat == EntityCategory::Structure {
                        if raw_type.eq_ignore_ascii_case("YAREFN") {
                            // Seat SMINTUR (whose own VXL bounds start at z≈23.67) flush atop
                            // YAREFN.vxl's cab roof cupola (VXL x≈-23.2, y≈-11.4, z≈26.6..27.1)
                            // without screen-space cam_right drift or smokestack over-lift.
                            let local_cupola = basis.transform_vector3(Vec3::new(-23.2, -11.4, 2.9));
                            let tpos = Vec3::new(entity_cx, entity_world_y, entity_cz) + local_cupola;
                            Mat4::from_translation(tpos) * basis
                        } else if raw_type.eq_ignore_ascii_case("CAOUTP") {
                            // Seat OUTP missile turret flush atop CAOUTP.vxl's flat octagonal tower
                            // pedestal (VXL x≈-57.1, y≈-9.9, z≈75.6). Note: OUTP is stored in the
                            // barrel slot (`("CAOUTP", None, Some("OUTP"))`), so check both slots
                            // — otherwise turret_min_z falls back to 0.0 and OUTP floats +59.73 VXL!
                            let turret_index = object_voxel_turret_index(
                                drawn_object_type,
                                entity.current_turret_index(),
                            );
                            let (turret_part, barrel_part) = model.gun_parts(turret_index);
                            let gun_part = turret_part.or(barrel_part);
                            let part_frame = entity.turret_anim_frame.frame().max(0) as u32;
                            let turret_min_z = gun_part
                                .and_then(|t| {
                                    t.vxl()
                                        .limbs
                                        .iter()
                                        .enumerate()
                                        .map(|(li, _)| {
                                            world_voxel_limb_pose(t, li, part_frame, None)
                                                .transform_point3(Vec3::ZERO)
                                                .z
                                        })
                                        .reduce(f32::min)
                                })
                                .unwrap_or(0.0);
                            let local_mount = basis.transform_vector3(Vec3::new(
                                -57.1,
                                -9.9,
                                75.6 - turret_min_z,
                            ));
                            let tpos = Vec3::new(entity_cx, entity_world_y, entity_cz) + local_mount;
                            Mat4::from_translation(tpos) * basis
                        } else if raw_type.eq_ignore_ascii_case("CAEAST02") {
                            // Seat CAHEAD cleanly atop CAEAST02.vxl's top red collar ring (z≈79.9)
                            // so it doesn't sink down into the chest louvers (legacy ty=-45 -> z≈52).
                            let turret_index = object_voxel_turret_index(
                                drawn_object_type,
                                entity.current_turret_index(),
                            );
                            let (turret_part, barrel_part) = model.gun_parts(turret_index);
                            let gun_part = turret_part.or(barrel_part);
                            let part_frame = entity.turret_anim_frame.frame().max(0) as u32;
                            let turret_min_z = gun_part
                                .and_then(|t| {
                                    t.vxl()
                                        .limbs
                                        .iter()
                                        .enumerate()
                                        .map(|(li, _)| {
                                            world_voxel_limb_pose(t, li, part_frame, None)
                                                .transform_point3(Vec3::ZERO)
                                                .z
                                        })
                                        .reduce(f32::min)
                                })
                                .unwrap_or(0.0);
                            let local_mount = basis.transform_vector3(Vec3::new(
                                -2.9,
                                1.4,
                                75.5 - turret_min_z,
                            ));
                            let tpos = Vec3::new(entity_cx, entity_world_y, entity_cz) + local_mount;
                            Mat4::from_translation(tpos) * basis * Mat4::from_scale(Vec3::splat(0.78))
                        } else {
                            let tx = drawn_object_type.map_or(0, |o| o.turret_anim_x) as f32;
                            let ty = drawn_object_type.map_or(0, |o| o.turret_anim_y) as f32;
                            let px_lift = (-ty) * (VXL_TO_WORLD_SCALE / 0.866_025_4);
                            let lift = if is_nuke_silo {
                                // Keep nuke missile recessed inside silo pit; rise smoothly only while opening/launching.
                                ((nuke_open_frame as f32 - 1.0).max(0.0) * 0.05).clamp(-0.20, 1.0)
                            } else if base_model_h > 0.01 {
                                px_lift.max(base_model_h * 0.56)
                            } else {
                                px_lift
                            };
                            let tpos = Vec3::new(entity_cx, entity_world_y + lift, entity_cz)
                                + cam_right * (tx * VXL_TO_WORLD_SCALE);
                            Mat4::from_translation(tpos) * basis
                        }
                    } else {
                        body_anchor
                    };

                    let eid_cur = entity.stable_id();
                    let raw_upper_vxl = raw_type.to_ascii_uppercase();
                    let vxl_draw_slice_params = if is_fps_self_1p
                        && let Some(cut_z) = cam_state.fps_fp_clip_head_z
                    {
                        [0.0, entity_world_y + cut_z * VXL_TO_WORLD_SCALE, 0.0, 3.0]
                    } else {
                        sea_slice_params
                    };
                    if is_fps_self_1p {
                        let levels_y = entity_world_y / ELEVATION_TO_WORLD;
                        let ix = (entity_cx - entity_cz) * 30.0;
                        let iy = (entity_cx + entity_cz) * 15.0 + 30.0 - levels_y * 15.0;
                        fps_self_hidden_screens.push(entity.pose.screen);
                        fps_self_hidden_screens.push([ix, iy]);
                        fps_self_world_xz = Some([entity_cx, entity_cz]);
                        fps_self_rendered_3d = true;
                    }
                    let is_rotor_unit = cat == EntityCategory::Aircraft
                        || drawn_object_type.is_some_and(|o| {
                            o.turret_spins
                                || o.locomotor
                                    == crate::rules::locomotor_type::LocomotorKind::Jumpjet
                        })
                        || matches!(drawn_upper.as_str(), "DISK" | "SCHP" | "SHAD" | "ZEP");
                    let rotor_active = is_rotor_unit && !entity.is_fully_deployed();
                    let siege_chopper_rotor_phase = (drawn_upper == "SCHP" && rotor_active)
                        .then(|| (now_secs as f32 * 22.0) + eid_cur as f32);
                    let barrel_tip = if is_fps_self_1p && is_fps_self_ctrl && cat == EntityCategory::Unit {
                        world_3d.unit_muzzle_calibration(&drawn_upper)
                            .or_else(|| world_3d.unit_muzzle_calibration(&raw_upper_vxl))
                            .filter(|c| c.anchor.eq_ignore_ascii_case("barrel"))
                            .map(|c| Vec3::from_array(c.primary))
                    } else { None };
                    let mut push_part = |part: &VoxelPart,
                                         part_tag: u8,
                                         turret_index: i32,
                                         part_anchor: Mat4,
                                         pose_mat: Mat4,
                                         anim_frame: u32| {
                        let rotor_phase = if part_tag == 0 {
                            siege_chopper_rotor_phase
                        } else {
                            None
                        };
                        for (limb_idx, limb) in part.vxl().limbs.iter().enumerate() {
                            let key = VoxelMeshKey::new(
                                part_model_id,
                                part_tag,
                                turret_index,
                                limb_idx,
                            );
                            if !world_3d.ensure_voxel_limb_mesh(device, key, limb) {
                                continue;
                            }
                            let local = world_voxel_limb_pose(part, limb_idx, anim_frame, rotor_phase);
                            let final_mat = part_anchor * pose_mat * local;
                            if let Some((lmin, lmax)) = world_3d.voxel_limb_local_bounds(&key) {
                                expand_aabb_xform(
                                    &mut entity_aabb_min,
                                    &mut entity_aabb_max,
                                    final_mat,
                                    lmin,
                                    lmax,
                                );
                            }
                            entity_max_y =
                                entity_max_y.max(voxel_limb_local_bounds_max_y(final_mat, limb));
                            if part_tag == 2
                                || (part_tag == 1 && !unit_turret_tips.contains_key(&eid_cur))
                            {
                                let dx = (limb.bounds[3] - limb.bounds[0]).max(0.0);
                                let dy = (limb.bounds[4] - limb.bounds[1]).max(0.0);
                                let dz = (limb.bounds[5] - limb.bounds[2]).max(0.0);
                                let tip = final_mat.transform_point3(Vec3::new(
                                    dx * 0.96,
                                    dy * 0.50,
                                    dz * 0.58,
                                ));
                                unit_turret_tips.insert(eid_cur, tip);
                                if raw_upper_vxl == "TELE" {
                                    if let Some([local_l, local_r]) = world_3d.voxel_limb_twin_rail_tips(&key) {
                                        let rl = final_mat.transform_point3(local_l);
                                        let rr = final_mat.transform_point3(local_r);
                                        unit_turret_tips.insert(eid_cur, (rl + rr) * 0.5);
                                        if part_tag == 1 || !tele_rail_tips.contains_key(&eid_cur) {
                                            tele_rail_tips.insert(eid_cur, [rl, rr]);
                                        }
                                    } else if part_tag == 1 && !tele_rail_tips.contains_key(&eid_cur) {
                                        let rl = final_mat.transform_point3(Vec3::new(
                                            dx * 0.94,
                                            dy * 0.24,
                                            dz * 0.56,
                                        ));
                                        let rr = final_mat.transform_point3(Vec3::new(
                                            dx * 0.94,
                                            dy * 0.76,
                                            dz * 0.56,
                                        ));
                                        unit_turret_tips.insert(eid_cur, (rl + rr) * 0.5);
                                        tele_rail_tips.insert(eid_cur, [rl, rr]);
                                    }
                                }
                            }
                            voxel_draws.push((
                                key,
                                VoxelInstanceGpu {
                                    model: final_mat.to_cols_array_2d(),
                                    tint_alpha: sea_tint_alpha,
                                    remap_and_pal: [remap_row, material],
                                    slice_params: vxl_draw_slice_params,
                                },
                            ));
                        }
                    };

                    let is_gattling_unit = drawn_object_type.is_some_and(|o| o.is_gattling);
                    let (gat_stage, gat_val) = (
                        usize::from(entity.gattling_stage()),
                        entity.gattling_value(),
                    );
                    let gat_recent_fire = (i64::from(binary_frame_i32) - entity.last_fire_frame.frame()) <= 10;
                    let gat_firing = is_gattling_unit
                        && (gat_val > 0
                            || entity.voxel_recoil().1
                            || gat_recent_fire);
                    let rotor_hva_frame = if rotor_active {
                        ((now_secs * 24.0) as u32).wrapping_add(entity.stable_id() as u32)
                    } else if gat_firing {
                        let fps = match gat_stage {
                            0 => 14.0,
                            1 => 26.0,
                            _ => 42.0,
                        };
                        ((now_secs * fps) as u32).wrapping_add(entity.stable_id() as u32)
                    } else {
                        0
                    };
                    let body_mat = body_anchor * body_rot;
                    if raw_upper_vxl == "BFRT" {
                        for (index, passenger) in entity.passenger_role.cargo_passengers().iter().enumerate() {
                            if let Some(port) = crate::sim::world::fps_specials_b::battle_fortress_port_vxl(index) {
                                let point = body_mat.transform_point3(Vec3::from_array(port));
                                passenger_ports.insert(*passenger, point);
                                unit_muzzle_tips.insert(*passenger, (point, None, None));
                            }
                        }
                    }
                    let mut turret_mat: Option<Mat4> = None;
                    let mut barrel_mat: Option<Mat4> = None;
                    if !replaced && let Some(body) = model.body() {
                        push_part(body, 0, 0, body_anchor, body_rot, rotor_hva_frame);
                    }

                    if (!replaced
                        && (cat == EntityCategory::Structure
                            || object_draws_turret_parts(
                                drawn_object_type,
                                entity.current_turret_index(),
                            )))
                        || wants_structure_turret_vxl
                    {
                        let turret_index = object_voxel_turret_index(
                            drawn_object_type,
                            entity.current_turret_index(),
                        );
                        let (turret_part, barrel_part) = model.gun_parts(turret_index);
                        let turret_offset_leptons = rules
                            .and_then(|r| r.art().get(drawn_vxl_type.as_ref()))
                            .map_or(0, |a| a.turret_offset);
                        let spin_turret_now = rotor_active
                            && (drawn_object_type.is_some_and(|o| o.turret_spins)
                                || matches!(drawn_upper.as_str(), "DISK" | "SCHP" | "SHAD"));
                        let chassis_rock = if cat == EntityCategory::Unit
                            && !is_rotor_unit
                            && crate::map::voxel_pose::voxel_tilt_applies(entity.pose.angles)
                        {
                            body_rot * base_body_rot.inverse()
                        } else {
                            Mat4::IDENTITY
                        };
                        let turret_rot = if cat == EntityCategory::Structure {
                            if is_fps_self_ctrl {
                                Mat4::from_rotation_z(-cam_state.fps_smooth_aim_yaw)
                            } else {
                                voxel_body_facing(turret_step)
                            }
                        } else if spin_turret_now {
                            body_rot
                                * Mat4::from_rotation_z(
                                    (now_secs as f32 * 18.0) + entity.stable_id() as f32,
                                )
                        } else if is_fps_self_ctrl {
                            chassis_rock
                                * compute_slope_rotation(vxl_slope)
                                * Mat4::from_rotation_z(-cam_state.fps_smooth_aim_yaw)
                        } else {
                            chassis_rock
                                * compute_slope_rotation(vxl_slope)
                                * voxel_body_facing(turret_step)
                        };
                        let disp_rot = if cat == EntityCategory::Structure {
                            turret_rot
                        } else {
                            body_rot
                        };
                        // Native RA2 `TURRET_OFFSET_UNITS_PER_LEPTON` (~0.16572815, vxl_raster.rs:445)
                        let turret_disp = disp_rot.transform_vector3(Vec3::new(
                            turret_offset_leptons as f32 * 0.165_728_15,
                            0.0,
                            0.0,
                        ));
                        let turret_pose = Mat4::from_translation(turret_disp) * turret_rot;
                        let part_frame = if cat == EntityCategory::Structure {
                            entity.turret_anim_frame.frame().max(0) as u32
                        } else {
                            rotor_hva_frame
                        };
                        let v3_reloading = drawn_upper == "V3"
                            && (entity.voxel_recoil().1
                                || (is_fps_self_ctrl
                                    && (0.0..1.5)
                                        .contains(&(now_secs - cam_state.fps_last_shot_secs))));
                        if let Some(t) = turret_part
                            && !v3_reloading
                        {
                            turret_mat = Some(turret_anchor * turret_pose);
                            push_part(t, 1, turret_index, turret_anchor, turret_pose, part_frame);
                        }
                        if let Some(b) = barrel_part {
                            let turret_pose = if let Some(tip) = barrel_tip {
                                turret_pose * first_person_barrel(
                                    turret_anchor * turret_pose, view_proj.row(3).truncate(), tip,
                                )
                            } else { turret_pose };
                            let (rec_xy, rec_active) = entity.voxel_recoil();
                            let barrel_spin = if gat_firing {
                                let spin_spd = match gat_stage {
                                    0 => 14.0_f32,
                                    1 => 26.0_f32,
                                    _ => 42.0_f32,
                                };
                                Mat4::from_rotation_x(
                                    (now_secs as f32) * spin_spd + (entity.stable_id() as f32) * 0.9,
                                )
                            } else {
                                Mat4::IDENTITY
                            };
                            let barrel_pose = if rec_active {
                                let kick_back =
                                    -(rec_xy[0].abs() + rec_xy[1].abs()).clamp(0.04, 0.10);
                                turret_pose
                                    * Mat4::from_translation(Vec3::new(kick_back, 0.0, 0.0))
                                    * barrel_spin
                            } else {
                                turret_pose * barrel_spin
                            };
                            barrel_mat = Some(turret_anchor * barrel_pose);
                            push_part(b, 2, turret_index, turret_anchor, barrel_pose, part_frame);
                        }
                    }
                    // An occupied IFV swaps its complete gun model. Its empty
                    // missile pod has two ports that do not exist on TUR1..3.
                    let ifv_mount = ifv_turret_mount(&raw_upper_vxl, entity.current_turret_index());
                    let calibration = match ifv_mount {
                        Some((k, _)) => world_3d.unit_muzzle_calibration(k),
                        None => world_3d.unit_muzzle_calibration(&drawn_upper)
                            .or_else(|| world_3d.unit_muzzle_calibration(&raw_upper_vxl)),
                    };
                    if let Some(cal) = calibration {
                        let m_world = match cal.anchor.to_ascii_lowercase().as_str() {
                            "barrel" => barrel_mat.or(turret_mat).unwrap_or(body_mat),
                            "turret" => turret_mat.unwrap_or(body_mat),
                            _ => body_mat,
                        };
                        let p1 = m_world.transform_point3(Vec3::from_array(cal.primary));
                        let p2 = cal.alt.map(|a| m_world.transform_point3(Vec3::from_array(a)));
                        let p3 = cal.third.map(|a| m_world.transform_point3(Vec3::from_array(a)));
                        unit_muzzle_tips.insert(eid_cur, (p1, p2, p3));
                        unit_turret_tips.insert(eid_cur, p1);
                    } else if let (Some((_, local)), Some(turret)) = (ifv_mount, turret_mat) {
                        unit_turret_tips.insert(eid_cur, turret.transform_point3(Vec3::from_array(local)));
                    }
                    if let Some(&tip) = unit_turret_tips.get(&eid_cur) {
                        unit_muzzle_tips.entry(eid_cur).or_insert((tip, None, None));
                    }
                    if gat_firing
                        && fog_visible
                        && let Some(&tip) = unit_turret_tips.get(&eid_cur)
                    {
                        let just_fired = entity.voxel_recoil().1
                            || (i64::from(binary_frame_i32) - entity.last_fire_frame.frame()) <= 4;
                        if just_fired {
                            let (flash_r, flash_col) = match gat_stage {
                                0 => (0.12, [1.0, 0.86, 0.38, 0.56]),
                                1 => (0.16, [1.0, 0.66, 0.20, 0.64]),
                                _ => (0.20, [1.0, 0.48, 0.14, 0.70]),
                            };
                            let roll = (now_secs as f32) * 31.0 + (eid_cur as f32) * 1.7;
                            push_muzzle_star(
                                &mut fx_add_verts,
                                tip,
                                flash_r,
                                cam_right,
                                cam_up,
                                flash_col,
                                roll,
                                6.0,
                            );
                        }
                        if gat_stage >= 2 || gat_val >= 350 {
                            let heat_pulse = 0.72 + 0.28 * ((now_secs as f32) * 22.0).sin();
                            push_glow_disc(
                                &mut fx_add_verts,
                                tip,
                                0.068 * heat_pulse,
                                cam_right,
                                cam_up,
                                [1.0, 0.34, 0.08, 0.34 * heat_pulse],
                            );
                        }
                    }
                    // Render docked warheads directly on Dreadnought `DREDWO` lying flat
                    // (0 pitch) so remaining missiles match the deck until launch animation;
                    // Carrier Hornets emerge from the center hangar (no deck roof lineup)
                    // and Destroyer already includes its aft ASW chopper in DEST.VXL.
                    if !replaced
                        && cat == EntityCategory::Unit
                        && let Some(docked) = docked_spawns
                        && docked > 0
                        && let Some(host_body) = model.body()
                        && let Some(host_limb0) = host_body.vxl().limbs.first()
                    {
                        let hb = host_limb0.bounds;
                        let hdx = (hb[3] - hb[0]).max(1.0);
                        let hdy = (hb[4] - hb[1]).max(1.0);
                        let hdz = (hb[5] - hb[2]).max(1.0);
                        let (child_id, offsets_and_pitch): (&str, Vec<([f32; 3], f32)>) =
                            if no_spawn_alt_name.is_some()
                                && matches!(raw_upper_vxl.as_str(), "DRED" | "DREAD" | "VLAD")
                            {
                                (
                                    "DMISL",
                                    entity
                                        .spawn_manager
                                        .as_ref()
                                        .map(|m| {
                                            let ready_mask = m.ready_mask();
                                            (0..m.total().min(2))
                                                .filter(|&idx| (ready_mask & (1_u8 << idx)) != 0)
                                                .map(|idx| {
                                                    let side = if idx == 0 { -0.18 } else { 0.18 };
                                                    (
                                                        [
                                                            hb[0] + hdx * 0.45,
                                                            hb[1] + hdy * (0.5 + side),
                                                            hb[2] + hdz * 0.34,
                                                        ],
                                                        0.0_f32,
                                                    )
                                                })
                                                .collect()
                                        })
                                        .unwrap_or_default(),
                                )
                            } else {
                                ("", Vec::new())
                            };
                        if !child_id.is_empty()
                            && let Some(child_model) = unit_atlas.model(child_id)
                            && let Some(child_body) = child_model.body()
                        {
                            for (off, pitch_y) in offsets_and_pitch {
                                let mount_pose = body_rot
                                    * Mat4::from_translation(Vec3::from_array(off))
                                    * Mat4::from_rotation_y(pitch_y);
                                for (cl_idx, c_limb) in child_body.vxl().limbs.iter().enumerate() {
                                    let ckey = VoxelMeshKey::new(child_id, 0, 0, cl_idx);
                                    if !world_3d.ensure_voxel_limb_mesh(device, ckey, c_limb) {
                                        continue;
                                    }
                                    let clocal = world_voxel_limb_pose(child_body, cl_idx, 0, None);
                                    let cmat = body_anchor * mount_pose * clocal;
                                    voxel_draws.push((
                                        ckey,
                                        VoxelInstanceGpu {
                                            model: cmat.to_cols_array_2d(),
                                            tint_alpha,
                                            remap_and_pal: [remap_row, 0],
                                            slice_params: [1.0, 0.0, 1.0, 0.0],
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    if let Some(idx) = shp_anchor_idx {
                        shp_anchors[idx].max_top_y = shp_anchors[idx].max_top_y.max(entity_max_y);
                    }
                }
            }

            // Boris airstrike designation: a pulsing crimson laser-spot halo and
            // roof/base target-lock ring so the marked structure reads clearly in
            // both 1P and 3P for the entire designation window.
            if airstrike_locked && fog_visible {
                let rad = match cat {
                    EntityCategory::Structure => {
                        (f32::from(fw.max(fh).max(1)) * 0.56).max(0.85)
                    }
                    EntityCategory::Infantry => 0.48,
                    _ => 0.72,
                };
                let top_h = if cat == EntityCategory::Structure {
                    building_visual_info
                        .get(&entity.stable_id())
                        .map_or(1.65, |&(_, _, h)| h.max(0.9))
                } else {
                    1.15
                };
                let lock_pulse = 0.35 + 0.65 * airstrike_pulse;
                let base = Vec3::new(entity_cx, entity_world_y + 0.05, entity_cz);
                let roof = Vec3::new(entity_cx, entity_world_y + top_h * 0.92, entity_cz);
                let ring_r = rad * (0.94 + 0.10 * lock_pulse);
                let segs = 22usize;
                for k in 0..segs {
                    let a0 = (k as f32 / segs as f32) * std::f32::consts::TAU
                        + now_secs as f32 * 0.9;
                    let a1 = ((k + 1) as f32 / segs as f32) * std::f32::consts::TAU
                        + now_secs as f32 * 0.9;
                    let base_col = [1.0, 0.13, 0.07, 0.42 + 0.38 * lock_pulse];
                    // Base lock ring hugging the foundation.
                    push_beam_segment(
                        &mut fx_add_verts,
                        base + Vec3::new(a0.cos() * ring_r, 0.0, a0.sin() * ring_r),
                        base + Vec3::new(a1.cos() * ring_r, 0.0, a1.sin() * ring_r),
                        cam_forward,
                        0.045,
                        base_col,
                    );
                    // Roof lock ring, phase-offset for a sweeping target reticle.
                    let roof_r = ring_r * 0.72;
                    let b0 = a0 * -1.7;
                    let b1 = a1 * -1.7;
                    push_beam_segment(
                        &mut fx_add_verts,
                        roof + Vec3::new(b0.cos() * roof_r, 0.0, b0.sin() * roof_r),
                        roof + Vec3::new(b1.cos() * roof_r, 0.0, b1.sin() * roof_r),
                        cam_forward,
                        0.036,
                        [1.0, 0.20, 0.10, 0.34 + 0.34 * lock_pulse],
                    );
                }
                // Soft volume lock halo over the structure mass.
                push_glow_disc(
                    &mut fx_add_verts,
                    Vec3::new(
                        entity_cx,
                        entity_world_y + top_h * 0.55,
                        entity_cz,
                    ),
                    rad * 1.05,
                    cam_right,
                    cam_up,
                    [1.0, 0.10, 0.05, 0.20 + 0.28 * lock_pulse],
                );
                // Hot laser spot itself, flickering slightly.
                let spot_flicker = 0.9 + 0.1 * ((now_secs as f32 * 23.0).sin());
                push_glow_disc(
                    &mut fx_add_verts,
                    roof + Vec3::Y * 0.10,
                    (0.15 + 0.07 * lock_pulse) * spot_flicker,
                    cam_right,
                    cam_up,
                    [1.0, 0.34, 0.16, 0.72 + 0.22 * lock_pulse],
                );
            }

            if entity.temporal.is_warped() {
                let ft = now_secs as f32 + (entity.stable_id() as f32) * 0.37;
                let pulse = 0.65 + 0.35 * (ft * 8.0).sin();
                let rad = match cat {
                    EntityCategory::Structure => (f32::from(fw.max(fh).max(1)) * 0.56).max(0.95),
                    EntityCategory::Infantry => 0.58,
                    _ => 0.92,
                };
                let top_h = match cat {
                    EntityCategory::Structure => 1.85,
                    EntityCategory::Infantry => 1.18,
                    _ => 1.38,
                };
                let c_mid = Vec3::new(entity_cx, entity_world_y + top_h * 0.52, entity_cz);
                push_glow_disc(
                    &mut fx_add_verts,
                    c_mid,
                    rad * 1.15,
                    cam_right,
                    cam_up,
                    [0.24, 0.90, 1.0, 0.72 * pulse],
                );
                push_glow_disc(
                    &mut fx_add_verts,
                    Vec3::new(entity_cx, entity_world_y + top_h + 0.22, entity_cz),
                    rad * 0.52,
                    cam_right,
                    cam_up,
                    [0.65, 0.98, 1.0, 0.85 * pulse],
                );
                let cage_segs = 18_usize;
                for k in 0..cage_segs {
                    let a0 = ft * 2.8 + (k as f32 / cage_segs as f32) * std::f32::consts::TAU;
                    let a1 = ft * 2.8 + ((k + 1) as f32 / cage_segs as f32) * std::f32::consts::TAU;
                    // Base & crown chrono-stasis energy rings
                    for (ry_off, r_scale, col) in [
                        (0.10, 1.0, [0.18, 0.86, 1.0, 0.88 * pulse]),
                        (top_h * 0.52, 1.08 + 0.08 * pulse, [0.45, 0.95, 1.0, 0.92]),
                        (top_h, 0.85, [0.22, 0.88, 1.0, 0.84 * pulse]),
                    ] {
                        let p0 = Vec3::new(
                            entity_cx + a0.cos() * rad * r_scale,
                            entity_world_y + ry_off,
                            entity_cz + a0.sin() * rad * r_scale,
                        );
                        let p1 = Vec3::new(
                            entity_cx + a1.cos() * rad * r_scale,
                            entity_world_y + ry_off,
                            entity_cz + a1.sin() * rad * r_scale,
                        );
                        push_beam_segment(&mut fx_add_verts, p0, p1, cam_forward, 0.07, col);
                    }
                }
                // 4 rotating vertical chrono-stasis pillars enclosing the frozen unit
                for corner in 0..4 {
                    let ca = -ft * 1.9 + (corner as f32) * std::f32::consts::FRAC_PI_2;
                    let px = entity_cx + ca.cos() * rad * 0.96;
                    let pz = entity_cz + ca.sin() * rad * 0.96;
                    push_beam_segment(
                        &mut fx_add_verts,
                        Vec3::new(px, entity_world_y + 0.05, pz),
                        Vec3::new(px, entity_world_y + top_h + 0.15, pz),
                        cam_forward,
                        0.085,
                        [0.36, 0.96, 1.0, 0.78 * pulse],
                    );
                }
                // Core central stasis shaft
                push_beam_segment(
                    &mut fx_add_verts,
                    Vec3::new(entity_cx, entity_world_y + 0.04, entity_cz),
                    Vec3::new(entity_cx, entity_world_y + top_h + 0.35, entity_cz),
                    cam_forward,
                    rad * 0.38,
                    [0.35, 0.94, 1.0, 0.45 * pulse],
                );
            }

            if is_iron_curtained && fog_visible {
                let rad = match cat {
                    EntityCategory::Structure => (f32::from(fw.max(fh).max(1)) * 0.56).max(0.95),
                    EntityCategory::Infantry => 0.40,
                    _ => 0.78,
                };
                super::view_3d_hud::push_terrain_ring(
                    &mut fx_solid_verts,
                    live_terrain,
                    [entity_cx, entity_cz],
                    rad,
                    20,
                    0.06,
                    [0.03, 0.03, 0.04, 0.78],
                    0.028,
                );
            } else if is_force_shielded && fog_visible {
                let rad = match cat {
                    EntityCategory::Structure => (f32::from(fw.max(fh).max(1)) * 0.56).max(0.95),
                    EntityCategory::Infantry => 0.40,
                    _ => 0.78,
                };
                super::view_3d_hud::push_terrain_ring(
                    &mut fx_add_verts,
                    live_terrain,
                    [entity_cx, entity_cz],
                    rad,
                    20,
                    0.05,
                    [0.24, 0.48, 0.96, 0.65],
                    0.028,
                );
            }

            if entity.hud.controller().is_some()
                && fog_visible
            {
                let ft = now_secs as f32 + (entity.stable_id() as f32) * 0.51;
                let pulse = 0.65 + 0.35 * (ft * 7.2).sin();
                let rad = match cat {
                    EntityCategory::Structure => 1.05,
                    EntityCategory::Infantry => 0.48,
                    _ => 0.84,
                };
                let halo_y = entity_world_y
                    + match cat {
                        EntityCategory::Structure => 1.65,
                        EntityCategory::Infantry => 1.15,
                        _ => 1.28,
                    };
                push_glow_disc(
                    &mut fx_add_verts,
                    Vec3::new(entity_cx, halo_y, entity_cz),
                    rad * 0.62,
                    cam_right,
                    cam_up,
                    [0.86, 0.28, 1.0, 0.75 * pulse],
                );
                let segs = 16_usize;
                for k in 0..segs {
                    let a0 = ft * 3.4 + (k as f32 / segs as f32) * std::f32::consts::TAU;
                    let a1 = ft * 3.4 + ((k + 1) as f32 / segs as f32) * std::f32::consts::TAU;
                    let p0 = Vec3::new(
                        entity_cx + a0.cos() * rad,
                        halo_y + (a0 * 2.0 + ft * 4.0).sin() * 0.08,
                        entity_cz + a0.sin() * rad,
                    );
                    let p1 = Vec3::new(
                        entity_cx + a1.cos() * rad,
                        halo_y + (a1 * 2.0 + ft * 4.0).sin() * 0.08,
                        entity_cz + a1.sin() * rad,
                    );
                    push_beam_segment(
                        &mut fx_add_verts,
                        p0,
                        p1,
                        cam_forward,
                        0.075,
                        [0.90, 0.36, 1.0, 0.88 * pulse],
                    );
                }
            }

            // Attach 3D voxel parachute canopy + harness (`assets_3d/PARACH.glb`) to descending troops/units
            if is_parachuted_air
                && in_view(Vec3::new(entity_cx, entity_world_y + 1.2, entity_cz), 3.0)
                && let Some(para_h) =
                    world_3d.custom_glb_max_y(device, queue, batch_renderer, "PARACH")
            {
                let para_scale = if cat == EntityCategory::Infantry { 1.0 } else { 1.45 };
                let harness_attach_y = entity_world_y
                    + if cat == EntityCategory::Infantry {
                        base_model_h.max(0.45) * 0.76
                    } else {
                        base_model_h.max(0.55) * 0.72
                    };
                let body_step = (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                let base_yaw = std::f32::consts::PI
                    - (f32::from(body_step) / 32.0) * std::f32::consts::TAU;
                let para_model = Mat4::from_translation(Vec3::new(
                    entity_cx,
                    harness_attach_y,
                    entity_cz,
                )) * Mat4::from_rotation_y(base_yaw + para_yaw_drift)
                    * Mat4::from_rotation_z(para_sway_z)
                    * Mat4::from_rotation_x(para_sway_x)
                    * Mat4::from_scale(Vec3::splat(para_scale));
                mesh_draws.push((
                    "PARACH".to_string(),
                    MeshInstanceGpu {
                        model: para_model.to_cols_array_2d(),
                        tint_alpha,
                        house_rgb: entity_house_remap,
                    },
                ));
                entity_max_y = entity_max_y.max(harness_attach_y + para_h * para_scale);
                let levels_y = entity_world_y / ELEVATION_TO_WORLD;
                let px = (entity_cx - entity_cz) * 30.0;
                let py = (entity_cx + entity_cz) * 15.0 + 30.0 - levels_y * 15.0;
                replaced_parachute_iso.push([px, py]);
            }

            if selected && fog_visible && entity.is_object_alive() {
                let (hx, hz, leg) = match cat {
                    EntityCategory::Structure => {
                        let hw = (f32::from(fw.max(1)) * 0.48).max(0.42);
                        let hh = (f32::from(fh.max(1)) * 0.48).max(0.42);
                        (hw, hh, (hw.min(hh) * 0.36).clamp(0.18, 0.48))
                    }
                    EntityCategory::Infantry => (0.28, 0.28, 0.12),
                    _ => (0.50, 0.50, 0.19),
                };
                let stroke = if cat == EntityCategory::Structure {
                    0.055_f32
                } else {
                    0.036_f32
                };
                let brk_col = [0.28_f32, 1.0, 0.42, 0.92];
                let norm = [0.0_f32, 1.0, 0.0];
                let uv = [0.0_f32, 0.0];
                let mut emit_ground_seg = |x0: f32, z0: f32, x1: f32, z1: f32| {
                    let y0 = sample_terrain_world_y(live_terrain, x0, z0) + 0.055;
                    let y1 = sample_terrain_world_y(live_terrain, x1, z1) + 0.055;
                    let d = Vec3::new(x1 - x0, 0.0, z1 - z0);
                    let len = d.length();
                    if len < 1e-4 {
                        return;
                    }
                    let side = Vec3::new(-d.z / len, 0.0, d.x / len) * (stroke * 0.5);
                    let p00 = Vec3::new(x0, y0, z0) - side;
                    let p01 = Vec3::new(x0, y0, z0) + side;
                    let p11 = Vec3::new(x1, y1, z1) + side;
                    let p10 = Vec3::new(x1, y1, z1) - side;
                    let v00 = FxVertex3D { pos: p00.to_array(), normal: norm, uv, color: brk_col };
                    let v01 = FxVertex3D { pos: p01.to_array(), normal: norm, uv, color: brk_col };
                    let v11 = FxVertex3D { pos: p11.to_array(), normal: norm, uv, color: brk_col };
                    let v10 = FxVertex3D { pos: p10.to_array(), normal: norm, uv, color: brk_col };
                    fx_add_verts.extend_from_slice(&[v00, v01, v11, v00, v11, v10]);
                };
                for (sx_sign, sz_sign) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let cx_c = entity_cx + sx_sign * hx;
                    let cz_c = entity_cz + sz_sign * hz;
                    emit_ground_seg(cx_c, cz_c, cx_c - sx_sign * leg, cz_c);
                    emit_ground_seg(cx_c, cz_c, cx_c, cz_c - sz_sign * leg);
                }
            }

            if sinking {
                let pivot = Vec3::new(entity_cx, ground_y_center, entity_cz);
                let step = (vxl_raster::voxel_facing_step_u16(entity.pose.body) & 31) as u8;
                let forward = (basis * voxel_body_facing(step)).transform_vector3(Vec3::X);
                let transform = crate::render::world_3d::sinking_transform(
                    pivot, forward, z_leptons_entity, entity_aabb_max.y,
                );
                for (_, part) in &mut voxel_draws[first_voxel..] {
                    part.model = (transform * Mat4::from_cols_array_2d(&part.model)).to_cols_array_2d();
                    part.slice_params = [0.0, ground_y_center - 0.004, 0.0, 2.0];
                }
                for (_, part) in &mut mesh_draws[first_mesh..] {
                    part.model = (transform * Mat4::from_cols_array_2d(&part.model)).to_cols_array_2d();
                }
                // A wreck has no world-space HUD, turret markers or cargo pips.
                continue;
            }

            if matches!(
                cat,
                EntityCategory::Structure
                    | EntityCategory::Unit
                    | EntityCategory::Infantry
                    | EntityCategory::Aircraft
            ) {
                let hp_bar = if wants_health_bar
                    && !hide_enemy_mirage_hp
                    && let (Some(rules_ref), Some(obj)) = (rules, object_type)
                {
                    let hp_cat = crate::sim::combat::health_category(
                        entity.health.current(),
                        obj.strength,
                        rules_ref.general.condition_red,
                        rules_ref.general.condition_yellow,
                    );
                    let hp_color = match hp_cat {
                        0 => [0.96, 0.20, 0.18],
                        1 => [0.98, 0.85, 0.14],
                        _ => [0.18, 0.94, 0.30],
                    };
                    let ratio = (entity.health.current() as f32 / obj.strength.max(1) as f32)
                        .clamp(0.0, 1.0);
                    Some((ratio, hp_color))
                } else {
                    None
                };
                let is_friendly = viewer_id.is_none_or(|v| {
                    entity.owner() == v
                        || sim.house_alliances().is_allied(interner, v, entity.owner())
                });
                if !is_friendly && !is_passive && fog_visible {
                    let sid = entity.stable_id();
                    cur_live_enemies.insert(sid);
                    let hp_loss = world_3d.vfx.track_enemy_hp_damage(sid, entity.health.current());
                    if hp_loss > 0 {
                        world_3d.vfx.mark_entity_hit(sid, now_secs + 0.24);
                        world_3d.vfx.mark_entity_attacked(sid, now_secs + 4.5);
                        let hit_p = Vec3::new(entity_cx, entity_max_y + 0.15, entity_cz);
                        if !fps_hit_this_frame.contains(&sid) {
                            rts_enemy_hit_popups.push((hit_p, hp_loss, entity.health.current() <= 0));
                        }
                    }
                }
                let attacked_recently = world_3d
                    .vfx
                    .was_entity_attacked_recently(entity.stable_id(), now_secs);
                let focus_xz = state.match_state.input.camera_3d.target_cell;
                let dist_to_focus = (entity_cx - focus_xz[0]).hypot(entity_cz - focus_xz[1]);
                if entity_aabb_min.x.is_finite() && entity_aabb_max.x.is_finite() {
                    let min_half = match cat {
                        EntityCategory::Infantry => 0.22_f32,
                        EntityCategory::Structure => 0.32_f32,
                        _ => 0.28_f32,
                    };
                    let mid = (entity_aabb_min + entity_aabb_max) * 0.5;
                    let half = ((entity_aabb_max - entity_aabb_min) * 0.5)
                        .max(Vec3::new(min_half, 0.22, min_half));
                    let wmin = mid - half;
                    let wmax = mid + half;
                    let anchor_p = Vec3::new(entity_cx, entity_world_y, entity_cz);
                    // Keep the same transformed body, turret and rotating
                    // attachments for the reticle and the actual round.
                    if !network && cam_state.fps_active && !is_fps_self_view
                        && matches!(cat, EntityCategory::Structure | EntityCategory::Unit | EntityCategory::Aircraft)
                        && first_voxel < voxel_draws.len() && first_mesh == mesh_draws.len()
                        && let Some(parts) = voxel_draws[first_voxel..].iter()
                            .map(|(key, instance)| world_3d.cover_part(key, Mat4::from_cols_array_2d(&instance.model)))
                            .collect::<Option<Vec<_>>>()
                    {
                        fps_cover.insert(entity.stable_id(), anchor_p, parts);
                    }
                    rendered_entity_bounds.push((
                        entity.stable_id(),
                        wmin.to_array(),
                        wmax.to_array(),
                        (wmin - anchor_p).to_array(),
                        (wmax - anchor_p).to_array(),
                    ));
                }
                // Only grounded world models cast this short-range contact layer.
                if fog_visible && !unit_on_water && !entity.on_bridge() && !is_parachuted_air
                    && !hide_enemy_mirage_hp && (entity_world_y - ground_y_center).abs() < 0.16
                    && matches!(cat, EntityCategory::Structure | EntityCategory::Unit)
                    && entity_aabb_min.is_finite() && entity_aabb_max.is_finite()
                    && dist_to_focus < 38.0 && tint_alpha[3] > 0.65
                {
                    let mid = (entity_aabb_min + entity_aabb_max) * 0.5;
                    let half = (entity_aabb_max - entity_aabb_min) * 0.5;
                    let building = cat == EntityCategory::Structure;
                    let radii = if building {
                        [
                            half.x.min(fw.max(1) as f32 * 0.55) + 0.16,
                            half.z.min(fh.max(1) as f32 * 0.55) + 0.16,
                        ]
                    } else {
                        [(half.x * 0.93).clamp(0.22,1.25), (half.z * 0.93).clamp(0.22,1.25)]
                    };
                    let fade = ((38.0 - dist_to_focus) / 12.0).min(1.0);
                    crate::render::world_3d_fx::push_contact_shadow(
                        &mut fx_alpha_verts, live_terrain,
                        Vec3::new(mid.x, ground_y_center, mid.z), radii, building,
                        fade * tint_alpha[3] * if building { 0.36 } else { 0.46 },
                    );
                }
                let garrison: Option<(u16, u16)> = if cat == EntityCategory::Structure {
                    let occ = entity.passenger_role.occupants_count();
                    if let Some(max_occ) = object_type
                        .filter(|o| o.can_be_occupied && o.max_number_occupants > 0)
                        .map(|o| o.max_number_occupants.min(u32::from(u16::MAX)) as u16)
                    {
                        Some((occ, max_occ))
                    } else if object_type.is_some_and(|o| o.bunker) {
                        Some((u16::from(entity.passenger_role.bunker_occupied()), 1))
                    } else if occ > 0 {
                        Some((occ, occ))
                    } else {
                        None
                    }
                } else if cat == EntityCategory::Unit
                    && let Some(max_pass) = object_type
                        .filter(|o| o.passengers > 0)
                        .map(|o| o.passengers.max(0).min(i32::from(u16::MAX)) as u16)
                {
                    Some((entity.passenger_role.cargo_count(), max_pass))
                } else {
                    None
                };
                if fog_visible
                    && (cat == EntityCategory::Unit
                        || (cat == EntityCategory::Structure && !entity.in_construction_bstate()))
                    && let Some((occ_cur, _)) = garrison
                    && occ_cur > 0
                {
                    let (gmin, gmax) = if entity_aabb_min.x.is_finite() && entity_aabb_max.x.is_finite() {
                        (entity_aabb_min, entity_aabb_max)
                    } else {
                        let hw = f32::from(fw.max(1)) * 0.45;
                        let hh = f32::from(fh.max(1)) * 0.45;
                        (
                            Vec3::new(entity_cx - hw, ground_y_center, entity_cz - hh),
                            Vec3::new(entity_cx + hw, entity_max_y.max(ground_y_center + 0.5), entity_cz + hh),
                        )
                    };
                    if cat == EntityCategory::Structure {
                        if entity.passenger_role.occupants_count() > 0 {
                            garrison_bounds.insert(entity.stable_id(), (gmin, gmax));
                            if first_voxel < voxel_draws.len() && first_mesh == mesh_draws.len()
                                && let Some(parts) = voxel_draws[first_voxel..].iter()
                                    .map(|(key, instance)| world_3d.cover_part(key, Mat4::from_cols_array_2d(&instance.model)))
                                    .collect::<Option<Vec<_>>>()
                            {
                                garrison_cover.insert(entity.stable_id(), gmin, parts);
                            }
                        }
                        crate::render::world_3d_fx::push_occupied_marker(
                            &mut fx_solid_verts, gmin, gmax, ground_y_center, house_rgb, now_secs as f32,
                        );
                    } else if selected {
                        push_transport_cargo_3d(
                            &mut fx_solid_verts, &mut fx_add_verts, gmin, gmax, ground_y_center,
                            house_rgb, occ_cur,
                        );
                    }
                }
                hud_anchors.push((
                    shp_anchor_idx,
                    super::view_3d_hud::HudEntityAnchor {
                        stable_id: entity.stable_id(),
                        cx: entity_cx,
                        cz: entity_cz,
                        ground_y: ground_y_center,
                        max_y: entity_max_y,
                        fw,
                        fh,
                        house_rgb,
                        fog_visible,
                        selected,
                        hp_bar,
                        garrison,
                        is_friendly,
                        attacked_recently,
                        dist_to_focus,
                    },
                ));
            }
        }

        world_3d.vfx.prune_enemy_hp(&cur_live_enemies);

        // Keep the map's species, including low shrubs. Match prewarm order.
        let tree_in_frustum = |rx: u16, ry: u16| -> bool {
            let cx = f32::from(rx) + 0.5;
            let cz = f32::from(ry) + 0.5;
            let cy = live_terrain
                .and_then(|t| t.cell(rx, ry))
                .map_or(0.0, |c| f32::from(c.level as i8) * ELEVATION_TO_WORLD)
                + 1.5;
            in_view(Vec3::new(cx, cy, cz), 4.5)
        };
        // All trees of a species share this frame's HVA pose. Resolve snow
        // variants, mesh keys and local transforms only once per species.
        enum TerrainModel {
            Voxels(Vec<(VoxelMeshKey, Mat4)>),
            Glb(String),
            Boulder(String),
        }
        let mut species = std::collections::HashMap::new();
        let frame_idx = (now_secs * 10.0) as u32;
        for obj in sim.terrain_objects().objects().values() {
            if !obj.is_live() {
                continue;
            }
            let (rx, ry) = obj.cell();
            if !inside_board(rx, ry) || !tree_in_frustum(rx, ry) {
                continue;
            }
            let model = species.entry(obj.type_ref()).or_insert_with(|| {
                let id = interner.resolve(obj.type_ref()).to_ascii_uppercase();
                let snow = is_snow_theater.then(|| format!("{id}_SNO"));
                for name in [snow.as_deref(), Some(id.as_str())].into_iter().flatten() {
                    if let Some((limbs, _, _)) = world_3d.custom_vxl_limbs_at_frame_async(device, name, frame_idx) {
                        let basis = crate::render::world_3d::tree_basis(name);
                        let mesh = VoxelMeshKey::new(name, 0, 0, 0);
                        return Some(TerrainModel::Voxels(limbs.into_iter().enumerate()
                            .map(|(limb_idx, local)| (VoxelMeshKey { limb_idx, ..mesh }, basis * local))
                            .collect()));
                    }
                }
                if world_3d.custom_glb_max_y(device, queue, batch_renderer, &id).is_some() {
                    return Some(TerrainModel::Glb(id));
                }
                // Collision-blocking `[Terrain]` rock objects (`ROCK01..`, `BOULDER*`, `CRAG*`)
                if id.starts_with("ROCK") || id.contains("BOULDER") || id.contains("CRAG") {
                    let v = (id.bytes().fold(0u8, |a, b| a.wrapping_add(b))) % 4;
                    let key = world_3d.procedural_boulder_mesh(
                        device,
                        queue,
                        batch_renderer,
                        v,
                        &presentation.theater_name,
                    );
                    return Some(TerrainModel::Boulder(key));
                }
                None
            });
            let Some(model) = model.as_ref() else { continue };
            let x = f32::from(rx) + 0.5;
            let z = f32::from(ry) + 0.5;
            let y = sample_terrain_world_y(live_terrain, x, z);
            let anchor = Mat4::from_translation(Vec3::new(x, y, z));
            let tint = lighting_grid.techno_tint_at((rx, ry));
            let tint_alpha = [tint[0], tint[1], tint[2], 1.0];
            match model {
                TerrainModel::Voxels(limbs) => {
                    for &(key, local) in limbs {
                        voxel_draws.push((key, VoxelInstanceGpu {
                            model: (anchor * local).to_cols_array_2d(),
                            tint_alpha,
                            remap_and_pal: [0, 0x8000], // VXL_FOLIAGE_SWAY
                            slice_params: [1.0, 0.0, 1.0, 0.0],
                        }));
                    }
                }
                TerrainModel::Glb(id) => mesh_draws.push((id.clone(), MeshInstanceGpu {
                    model: anchor.to_cols_array_2d(),
                    tint_alpha,
                    house_rgb: [0.0, 0.0, 0.0, -2.0], // GLB tree wind sway
                })),
                TerrainModel::Boulder(id) => {
                    let h = (rx as u32).wrapping_mul(73).wrapping_add((ry as u32).wrapping_mul(137));
                    let yaw = (h % 360) as f32 * (std::f32::consts::TAU / 360.0);
                    let sx = 0.86 + ((h >> 3) % 28) as f32 * 0.01;
                    let sy = 0.84 + ((h >> 7) % 34) as f32 * 0.01;
                    let sz = 0.86 + ((h >> 11) % 28) as f32 * 0.01;
                    let bm = anchor * Mat4::from_rotation_y(yaw) * Mat4::from_scale(Vec3::new(sx, sy, sz));
                    mesh_draws.push((id.clone(), MeshInstanceGpu {
                        model: bm.to_cols_array_2d(),
                        tint_alpha,
                        house_rgb: [0.0; 4], // solid rock — zero wind sway
                    }));
                }
            }
            replaced_terrain_ids.insert(obj.stable_id());
        }

        // 1. Damage smoke & embers on burning / heavily damaged buildings & units
        if emit_smoke_tick {
            for entity in frame.objects() {
                if !entity.is_object_alive() || entity.in_limbo() || entity.in_construction_bstate() {
                    continue;
                }
                let cat = entity.category();
                if !matches!(cat, EntityCategory::Structure | EntityCategory::Unit | EntityCategory::Aircraft) {
                    continue;
                }
                let raw_type = interner.resolve(entity.type_ref());
                let Some(obj) = rules.and_then(|r| r.object(raw_type)) else {
                    continue;
                };
                let hp_cat = crate::sim::combat::health_category(
                    entity.health.current(),
                    obj.strength,
                    rules.map_or(0.25, |r| r.general.condition_red),
                    rules.map_or(0.5, |r| r.general.condition_yellow),
                );
                if hp_cat >= 2 {
                    continue;
                }
                let pos = &entity.position;
                let fog_vis = !fog_enabled
                    || viewer_id.is_none_or(|viewer| {
                        crate::app::presentation::instances::cell_shows_objects(
                            viewer,
                            sim.fog(),
                            pos.rx(),
                            pos.ry(),
                            fog_of_war,
                        )
                    });
                if !fog_vis {
                    continue;
                }
                let (fw, fh) = if cat == EntityCategory::Structure {
                    obj.foundation.dimensions()
                } else {
                    (0, 0)
                };
                let sx = if fw > 0 {
                    pos.rx() as f32 + fw as f32 * 0.5
                } else {
                    pos.rx() as f32 + pos.sub_x().to_num::<f32>() / 256.0
                };
                let sz = if fh > 0 {
                    pos.ry() as f32 + fh as f32 * 0.5
                } else {
                    pos.ry() as f32 + pos.sub_y().to_num::<f32>() / 256.0
                };
                let ground_y = sample_terrain_world_y(live_terrain, sx, sz);
                let dmg_pos = Vec3::new(sx, ground_y + 0.5, sz);
                if !in_view(dmg_pos, 4.5) || _eye.distance_squared(dmg_pos) > 68.0 * 68.0 {
                    continue;
                }
                if cat == EntityCategory::Structure {
                    let (b_center, b_half_ext, roof_h) = if let Some(&([bx, by, bz], [bfw, bfh], bh)) =
                        building_visual_info.get(&entity.stable_id())
                    {
                        (
                            Vec3::new(bx, by, bz),
                            Vec3::new(bfw * 0.5, 0.0, bfh * 0.5),
                            bh.max(0.9),
                        )
                    } else {
                        (
                            Vec3::new(sx, ground_y, sz),
                            Vec3::new(
                                f32::from(fw.max(1)) * 0.5,
                                0.0,
                                f32::from(fh.max(1)) * 0.5,
                            ),
                            1.6,
                        )
                    };
                    world_3d.vfx.spawn_damage_fire(
                        b_center,
                        b_half_ext,
                        roof_h,
                        cam_forward,
                        hp_cat == 0,
                    );
                } else {
                    world_3d.vfx.spawn_damage_smoke(
                        Vec3::new(sx, ground_y + 0.25, sz),
                        hp_cat == 0,
                        0.72,
                    );
                }
            }
        }

        let pos_fog_visible = |world_p: Vec3| -> bool {
            if !fog_enabled {
                return true;
            }
            viewer_id.is_none_or(|viewer| {
                let rx = world_p.x.floor().max(0.0) as u16;
                let ry = world_p.z.floor().max(0.0) as u16;
                crate::app::presentation::instances::cell_shows_objects(
                    viewer,
                    sim.fog(),
                    rx,
                    ry,
                    fog_of_war,
                )
            })
        };

        // 2. Track newly spawned explosion / impact anims -> 3D fireballs, shockwave rings & debris
        //    plus continuous 3D Lightning Storm clouds & bolts aloft.
        //    Iterate `sim.all_anims()` (runtime + presentation/local anims) so picture-only combat
        //    explosions like `NUKEANIM`, `TWLT*`, `EXPL*`, `H2O_EXP*`, `PIFF*`, `S_CLSN*` are never
        //    missed by 3D VFX replacement or leaked as 2D SHP billboards.
        let mut live_anim_ids = HashSet::new();
        for (&anim_id, anim) in sim.all_anims() {
            live_anim_ids.insert(anim_id);
            let coord = frame
                .anim_coord(anim_id)
                .unwrap_or_else(|| anim.world_coord());
            let type_name = interner.resolve(anim.type_id()).to_ascii_uppercase();
            // Hide ALL legacy 2D SHP water splash sprites (both rules.combat_damage.splash_list
            // and known water-splash names) and replace them cleanly with 3D volumetric water sprays.
            let is_water_splash = rules.is_some_and(|r| {
                r.combat_damage
                    .splash_list
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&type_name))
            }) || matches!(
                type_name.as_str(),
                "H2O_EXP1" | "H2O_EXP2" | "H2O_EXP3" | "WTRSPLSH" | "WATREXPL"
            ) || type_name.starts_with("H2O_EXP")
                || type_name.starts_with("WATRSP")
                || type_name.starts_with("WATERSPL")
                || type_name.starts_with("WATEREXP")
                || type_name.starts_with("WTRSPL")
                || type_name.starts_with("SPLASH");
            if is_water_splash {
                hidden_3d_effect_ids.insert(anim_id);
                let wpos = anim_coord_to_world(coord);
                if pos_fog_visible(wpos) && !world_3d.vfx.has_seen_anim(anim_id) {
                    world_3d.vfx.mark_anim_seen(anim_id);
                    if in_view(wpos, 5.5) && _eye.distance_squared(wpos) <= 78.0 * 78.0 {
                        let splash_p = if type_name.ends_with('3') || type_name == "WATREXPL" {
                            1.35
                        } else if type_name.ends_with('2') {
                            1.00
                        } else {
                            0.78
                        };
                        let surf_y = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                        world_3d.vfx.spawn_surface_impact_vfx(
                            Vec3::new(wpos.x, surf_y, wpos.z),
                            crate::render::world_3d_fx::SurfaceImpactKind::Water,
                            splash_p,
                            live_terrain,
                        );
                    }
                }
                continue;
            }
            if weapon_anim_replaced(&type_name) {
                hidden_3d_effect_ids.insert(anim_id);
                continue;
            }
            if rules.is_some_and(|r| type_name.eq_ignore_ascii_case(&r.general.wake.name)) {
                // Keep the stock animated SHP only near travelling hulls, never the sinking loop.
                let pos = anim_coord_to_world(coord);
                if !moving_ships.iter().any(|ship| {
                    let delta = *ship - pos;
                    delta.x * delta.x + delta.z * delta.z < 9.0
                }) {
                    hidden_3d_effect_ids.insert(anim_id);
                } else if pos_fog_visible(pos) && !anim.hidden_for(viewer_id) {
                    let water = sample_terrain_world_y(live_terrain, pos.x, pos.z);
                    wake_sprites.insert(anim_id, Vec3::new(pos.x, water + 0.028, pos.z));
                } else {
                    hidden_3d_effect_ids.insert(anim_id);
                }
                continue;
            }
            if let Some((key, opacity)) = crate::render::world_3d::infantry_effect_pose(
                &type_name, anim.runtime().current_frame,
            ) {
                let pos = anim_coord_to_world(coord);
                if opacity <= 0.0 || !pos_fog_visible(pos) || anim.hidden_for(viewer_id)
                    || anim.draw_runtime().special_hidden || anim.runtime().inactive
                    || !in_view(pos, 2.5)
                {
                    hidden_3d_effect_ids.insert(anim_id);
                    continue;
                }
                if !world_3d.is_custom_vxl_resident(&key) {
                    world_3d.request_overview_pose_async(&key);
                    continue;
                }
                if let Some((limbs, _, _)) = world_3d.custom_vxl_limbs_at_frame(device, &key, 0) {
                    let rx = pos.x.floor().max(0.0) as u16;
                    let ry = pos.z.floor().max(0.0) as u16;
                    let y = sample_terrain_world_y(live_terrain, pos.x, pos.z).max(pos.y);
                    let anchor = Mat4::from_translation(Vec3::new(pos.x, y + 0.012, pos.z)) * basis;
                    let tint = lighting_grid.techno_tint_at((rx, ry));
                    let row = crate::render::sprite_atlas::anim_remap_color_with(anim, |house| {
                        house_color_map.get(interner.resolve(house)).copied()
                            .unwrap_or(house_colors::NO_REMAP)
                    }).filter(|&hc| hc != house_colors::NO_REMAP).map_or(0, |hc| u32::from(hc.0) + 1);
                    for (limb_idx, part) in limbs.into_iter().enumerate() {
                        voxel_draws.push((
                            VoxelMeshKey::new(&key, 0, 0, limb_idx),
                            VoxelInstanceGpu {
                                model: (anchor * part).to_cols_array_2d(),
                                tint_alpha: [tint[0], tint[1], tint[2], opacity],
                                remap_and_pal: [row, 0x1000],
                                slice_params: [1.0, 0.0, 1.0, 0.0],
                            },
                        ));
                    }
                    hidden_3d_effect_ids.insert(anim_id);
                }
                // Keep the original art if this installation lacks the pack.
                // NUKEDIE is a unit effect, never a map-scale nuclear flash.
                continue;
            }
            if type_name.contains("PARACH")
                || rules.is_some_and(|r| {
                    r.general
                        .parachute_shp
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&type_name))
                })
            {
                hidden_3d_effect_ids.insert(anim_id);
                let (sx, sy) =
                    crate::util::lepton::absolute_leptons_to_screen(coord.x, coord.y, coord.z);
                replaced_parachute_iso.push([sx, sy]);
                if coord.z != 0 {
                    let (gx, gy_iso) =
                        crate::util::lepton::absolute_leptons_to_screen(coord.x, coord.y, 0);
                    replaced_parachute_iso.push([gx, gy_iso]);
                }
                continue;
            }
            if let Some((building_id, fire_slot)) = anim.damage_fire_slot() {
                if replaced_entity_ids.contains(&building_id) {
                    hidden_3d_effect_ids.insert(anim_id);
                    // Replaced buildings already render 3D damage fire & smoke; keep only flickering firelight.
                    let wpos = anim_coord_to_world(coord);
                    if pos_fog_visible(wpos) {
                        let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                        let flicker = 0.76 + 0.24 * (now_secs as f32 * 12.0 + (anim_id % 97) as f32).sin();
                        let lp = Vec3::new(wpos.x, wpos.y.max(gy + 0.45), wpos.z);
                        cam_uniform.combat.add(shadow_focus.0, lp, lp, [1.0, 0.46, 0.12], 4.8, 0.64 * flicker);
                    }
                    continue;
                }
                damage_fire_ids.insert(anim_id);
                let wpos = anim_coord_to_world(coord);
                let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                if let Some(&([bx, by, bz], [bfw, bfh], bh)) = building_visual_info.get(&building_id)
                {
                    let fx = wpos.x.clamp(bx - bfw * 0.42, bx + bfw * 0.42);
                    let fz = wpos.z.clamp(bz - bfh * 0.42, bz + bfh * 0.42);
                    let iso_up = ((bx - wpos.x) + (bz - wpos.z)).max(0.0);
                    let slot_bias = ((fire_slot % 3) as f32) * 0.14;
                    let fire_y =
                        by + (iso_up * 0.42 + slot_bias + 0.30).clamp(0.32, (bh * 0.88).max(0.65));
                    let pull = (bfw.min(bfh) * 0.36 + 0.46).min(1.60);
                    let fire_pos = Vec3::new(fx, fire_y.max(gy + 0.28), fz) - cam_forward * pull;
                    effect_world_positions.insert(anim_id, fire_pos);
                    // Burning building casts flickering warm orange firelight!
                    if pos_fog_visible(wpos) {
                        let flicker = 0.76 + 0.24 * (now_secs as f32 * 12.0 + (anim_id % 97) as f32).sin();
                        let lp = Vec3::new(fx, fire_y.max(gy + 0.45), fz);
                        cam_uniform.combat.add(shadow_focus.0, lp, lp, [1.0, 0.46, 0.12], 4.8, 0.64 * flicker);
                    }
                } else if pos_fog_visible(wpos) {
                    let fp = Vec3::new(wpos.x, wpos.y.max(gy + 0.08), wpos.z);
                    effect_world_positions.insert(anim_id, fp);
                    let flicker = 0.74
                        + 0.20 * (now_secs as f32 * 13.0 + (anim_id % 97) as f32).sin()
                        + 0.10 * (now_secs as f32 * 23.0 + (anim_id % 41) as f32).cos();
                    let lp = fp + Vec3::Y * 0.40;
                    cam_uniform.combat.add(shadow_focus.0, lp, lp, [1.0, 0.46, 0.10], 5.4, 0.96 * flicker);
                } else {
                    hidden_3d_effect_ids.insert(anim_id);
                }
                continue;
            }
            // Burning soldiers (`FLAMGUY`, `BURN*`), burning trees, shrubs & ground/explosion fire anims cast vivid warm firelight!
            if type_name.contains("FIRE")
                || type_name.contains("BURN")
                || type_name.contains("FLAME")
                || type_name.contains("FLAM")
                || type_name.contains("NAPALM")
            {
                let wpos = anim_coord_to_world(coord);
                if pos_fog_visible(wpos) {
                    let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                    let flicker = 0.72
                        + 0.20 * (now_secs as f32 * 14.5 + (anim_id % 73) as f32).sin()
                        + 0.12 * (now_secs as f32 * 25.0 + (anim_id % 31) as f32).cos();
                    let lp = Vec3::new(wpos.x, wpos.y.max(gy + 0.42), wpos.z);
                    cam_uniform.combat.add(shadow_focus.0, lp, lp, [1.0, 0.44, 0.09], 5.2, 0.94 * flicker);
                }
            }
            let is_building_slot = anim.building_slot().is_some();
            let attached_owner = anim
                .owner_entity()
                .or_else(|| anim.building_slot().map(|(owner, _)| owner));
            let is_replaced_attached_vfx = type_name.contains("NUKEANIM")
                || type_name.contains("NUKEBALL")
                || type_name.contains("ATOMB")
                || type_name.contains("MININUKE")
                || type_name.contains("V3EXP")
                || type_name.contains("DEMTEXP")
                || type_name.contains("DEMOB")
                || type_name.contains("APOCEXP")
                || type_name.contains("VTEXPLOD")
                || type_name.contains("SMKPUFF")
                || type_name.contains("HTRKPUFF")
                || type_name.contains("TSTIMPCT")
                || type_name.contains("IRONFX")
                || type_name.contains("CDGAS")
                || type_name.contains("TXGASG")
                || type_name.contains("VIRUSCLOUD")
                || type_name.contains("LGRYSMK")
                || type_name.contains("YURICNTL")
                || type_name.contains("PIFF")
                || type_name.contains("S_CLSN")
                || type_name.contains("VEH-HIT")
                || type_name.contains("S_BANG")
                || type_name.contains("S_BRNL")
                || type_name.contains("S_TUMU")
                || type_name.contains("EXPL")
                || type_name.contains("TWLT")
                || type_name.contains("NAPALM")
                || type_name.contains("FLAK")
                || type_name.contains("ARTY")
                || type_name.contains("XGRY")
                || type_name.contains("KTSTL")
                || explosion_fx_scale(&type_name).is_some();
            if let Some(owner_id) = attached_owner
                && !is_replaced_attached_vfx
            {
                if is_building_slot && replaced_structure_ids.contains(&owner_id) {
                    hidden_3d_effect_ids.insert(anim_id);
                    let (sx, sy) = crate::util::lepton::absolute_leptons_to_screen(
                        coord.x, coord.y, coord.z,
                    );
                    replaced_building_anim_screens.push([sx, sy]);
                } else {
                    let is_drain_ray = type_name == "DISKRAY"
                        || rules.is_some_and(|r| {
                            r.combat_damage
                                .drain_animation_type
                                .as_deref()
                                .is_some_and(|d| d.eq_ignore_ascii_case(&type_name))
                        });
                    if is_drain_ray {
                        hang_below_effect_ids.insert(anim_id);
                    }
                    let wpos = anim_coord_to_world(coord);
                    if pos_fog_visible(wpos) {
                        let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                        effect_world_positions
                            .insert(anim_id, Vec3::new(wpos.x, wpos.y.max(gy + 0.08), wpos.z));
                    }
                }
                continue;
            }
            let is_move_flash = type_name.contains("MOVEFLSH")
                || type_name == "RING"
                || type_name == "RING1"
                || rules.is_some_and(|r| {
                    !r.general.move_flash.name.is_empty()
                        && r.general.move_flash.name.eq_ignore_ascii_case(&type_name)
                });
            if is_move_flash {
                hidden_3d_effect_ids.insert(anim_id);
                let (sx, sy) = crate::util::lepton::absolute_leptons_to_screen(
                    coord.x, coord.y, coord.z,
                );
                move_flash_hidden_screens.push([sx, sy]);
                let wpos = anim_coord_to_world(coord);
                let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                world_3d
                    .vfx
                    .register_move_marker_if_new(anim_id, Vec3::new(wpos.x, gy, wpos.z));
                continue;
            }
            let is_storm_cloud = rules.is_some_and(|r| {
                r.general
                    .weather_con_clouds
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&type_name))
            }) || type_name.starts_with("WCCLOUD")
                || type_name.starts_with("WCULD");
            let is_storm_bolt = rules.is_some_and(|r| {
                r.general
                    .weather_con_bolts
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(&type_name))
            }) || type_name.starts_with("WCLBOLT")
                || type_name.starts_with("WBOLT");
            let is_storm_explosion = rules.is_some_and(|r| {
                r.general
                    .weather_con_bolt_explosion
                    .eq_ignore_ascii_case(&type_name)
            });
            if is_storm_cloud || is_storm_bolt || is_storm_explosion {
                hidden_3d_effect_ids.insert(anim_id);
                let (sx, sy) = crate::util::lepton::absolute_leptons_to_screen(
                    coord.x, coord.y, coord.z,
                );
                storm_hidden_screens.push([sx, sy]);
                if coord.z != 0 {
                    let (gx, gy_iso) = crate::util::lepton::absolute_leptons_to_screen(
                        coord.x, coord.y, 0,
                    );
                    storm_hidden_screens.push([gx, gy_iso]);
                }
            }
            let wpos = anim_coord_to_world(coord);
            // Map every retail animation we have a faithful 3D replacement for,
            // HIDE its redundant 2D SHP billboard (`hidden_3d_effect_ids.insert(anim_id)`),
            // and spawn the single matching 3D volumetric effect (NO 2D+3D double-stacking!).
            let mapped_vfx: Option<(crate::render::world_3d_fx::WarheadVfxKind, crate::render::world_3d_fx::WarheadBlastProfile, bool)> = {
                use crate::render::world_3d_fx::{WarheadBlastProfile, WarheadVfxKind};
                if type_name.contains("NUKEBALL") {
                    // Retail artmd.ini: NUKEBALL is Report=NukeIntro (buildup flash BEFORE detonation — NO mushroom yet!)
                    Some((WarheadVfxKind::NukeIntroFlash, WarheadBlastProfile::from_warhead(400, 3.0), true))
                } else if type_name.contains("NUKEANIM") || type_name.contains("ATOMB") {
                    Some((WarheadVfxKind::NukeMushroom, WarheadBlastProfile::from_warhead(600, 6.0), true))
                } else if type_name.contains("MININUKE") || type_name.contains("V3EXP") {
                    Some((WarheadVfxKind::MiniMushroom, WarheadBlastProfile::from_warhead(200, 2.4), true))
                } else if type_name.contains("DEMTEXP") || type_name.contains("DEMOB") {
                    Some((WarheadVfxKind::DemoTruckBlast, WarheadBlastProfile::from_warhead(300, 3.0), true))
                } else if type_name.contains("APOCEXP") {
                    Some((WarheadVfxKind::ApocHit, WarheadBlastProfile::from_warhead(130, 0.9), false))
                } else if type_name.contains("VTEXPLOD") {
                    Some((WarheadVfxKind::EliteCannonBlast, WarheadBlastProfile::from_warhead(120, 1.0), false))
                } else if type_name.contains("SMKPUFF") || type_name.contains("HTRKPUFF") || type_name.contains("FLAK") {
                    Some((WarheadVfxKind::FlakBurst, WarheadBlastProfile::from_warhead(60, 1.0), false))
                } else if type_name.contains("TSTIMPCT") {
                    Some((WarheadVfxKind::TeslaImpact, WarheadBlastProfile::from_warhead(100, 0.6), false))
                } else if type_name.contains("IRONFX") {
                    Some((WarheadVfxKind::IronCurtainPulse, WarheadBlastProfile::from_warhead(120, 1.5), false))
                } else if type_name.contains("CDGAS") {
                    Some((WarheadVfxKind::ChaosGas, WarheadBlastProfile::from_warhead(80, 1.5), false))
                } else if type_name.contains("TXGASG") || type_name.contains("VIRUSCLOUD") || type_name.contains("LGRYSMK") {
                    Some((WarheadVfxKind::VirusGasCloud, WarheadBlastProfile::from_warhead(100, 1.4), false))
                } else if type_name.contains("YURICNTL") {
                    Some((WarheadVfxKind::MindControlRing, WarheadBlastProfile::from_warhead(80, 1.2), false))
                } else if type_name.contains("PIFF") {
                    Some((WarheadVfxKind::SmallArmsHit, WarheadBlastProfile::from_warhead(35, 0.4), false))
                } else if type_name.contains("S_CLSN") || type_name.contains("VEH-HIT") {
                    Some((WarheadVfxKind::TankHit, WarheadBlastProfile::from_warhead(120, 0.8), false))
                } else if type_name.contains("TWLT100") || type_name.contains("TWLT070") || type_name.contains("EXPLOLRG") || type_name.contains("KTSTL") || type_name.contains("ARTY") {
                    Some((WarheadVfxKind::GroundExplosion, WarheadBlastProfile::from_warhead(220, 2.0), true))
                } else if type_name.contains("EXPLOMED") || type_name.contains("EXPLOSML") || type_name.contains("TWLT") || type_name.contains("S_BANG") || type_name.contains("S_BRNL") || type_name.contains("S_TUMU") || type_name.contains("NAPALM") || type_name.contains("XGRY") || type_name.contains("EXPL") {
                    Some((WarheadVfxKind::GroundExplosion, WarheadBlastProfile::from_warhead(120, 1.2), false))
                } else {
                    None
                }
            };
            let is_global_nuke_vfx = matches!(
                mapped_vfx,
                Some((
                    crate::render::world_3d_fx::WarheadVfxKind::NukeIntroFlash
                        | crate::render::world_3d_fx::WarheadVfxKind::NukeMushroom
                        | crate::render::world_3d_fx::WarheadVfxKind::ReactorMeltdown,
                    _,
                    _
                ))
            );
            let is_landmark_mushroom = is_global_nuke_vfx
                || matches!(
                    mapped_vfx,
                    Some((crate::render::world_3d_fx::WarheadVfxKind::MiniMushroom, _, _))
                );
            if !pos_fog_visible(wpos) && !(is_storm_cloud || is_storm_bolt || is_global_nuke_vfx) {
                if mapped_vfx.is_some() || explosion_fx_scale(&type_name).is_some() {
                    hidden_3d_effect_ids.insert(anim_id);
                }
                continue;
            }
            if !(is_storm_cloud || is_storm_bolt || is_storm_explosion) {
                let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                effect_world_positions
                    .insert(anim_id, Vec3::new(wpos.x, wpos.y.max(gy + 0.05), wpos.z));
            }

            if is_storm_cloud {
                let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                let cloud_pos = Vec3::new(wpos.x, wpos.y.max(gy + 5.2), wpos.z);
                push_storm_cloud_3d(
                    &mut fx_alpha_verts,
                    &mut fx_add_verts,
                    cam_forward,
                    cam_right,
                    cam_up,
                    cloud_pos,
                    anim_id,
                    now_secs as f32,
                );
            }

            if is_storm_bolt {
                let gy = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                let strike = Vec3::new(wpos.x, gy.max(wpos.y), wpos.z);
                let sway_x = (now_secs * 13.0 + anim_id as f64).sin() as f32 * 0.45;
                let sway_z = (now_secs * 17.0 + anim_id as f64 * 0.7).cos() as f32 * 0.45;
                let sky_top = Vec3::new(strike.x + sway_x, strike.y + 5.2, strike.z + sway_z);
                let phase = (now_secs * 28.0) as i32 + (anim_id as i32);
                push_electric_bolt_3d(
                    &mut fx_add_verts,
                    sky_top,
                    strike,
                    cam_forward,
                    phase,
                    0xFFFF,
                    [0.48, 0.74, 1.0],
                    [0.98, 0.99, 1.0],
                );
                let fork_mid = sky_top.lerp(strike, 0.45);
                let fork_end = strike + Vec3::new(-sway_x * 1.8, 0.55, sway_z * 1.8);
                push_electric_bolt_3d(
                    &mut fx_add_verts,
                    fork_mid,
                    fork_end,
                    cam_forward,
                    phase.wrapping_add(5),
                    0xB000,
                    [0.58, 0.62, 1.0],
                    [0.92, 0.96, 1.0],
                );
                push_glow_disc(
                    &mut fx_add_verts,
                    strike + Vec3::Y * 0.25,
                    1.15,
                    cam_right,
                    cam_up,
                    [0.72, 0.88, 1.0, 0.85],
                );
            }

            if let Some((vfx_kind, vfx_profile, heavy)) = mapped_vfx {
                let is_fresh = !world_3d.vfx.has_seen_anim(anim_id);
                // Always hide the redundant 2D SHP billboard so only the crisp 3D effect renders!
                hidden_3d_effect_ids.insert(anim_id);
                effect_world_positions.remove(&anim_id);
                if is_fresh {
                    world_3d.vfx.mark_anim_seen(anim_id);
                    let cull_rad = if heavy { 18.0 } else { 6.0 };
                    let max_dist_sq = if heavy { 135.0 * 135.0 } else { 82.0 * 82.0 };
                    // Never frustum- or distance-cull landmark mushroom clouds / nuke flashes so
                    // zoomed-out overview cameras or late camera pans always see the rising cloud.
                    if is_landmark_mushroom
                        || (in_view(wpos, cull_rad) && _eye.distance_squared(wpos) <= max_dist_sq)
                    {
                        let surf = classify_surface_impact(live_terrain, &presentation.theater_name, wpos);
                        let surf_y = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                        let open_water_shell = !heavy
                            && surf == crate::render::world_3d_fx::SurfaceImpactKind::Water
                            && (wpos.y - surf_y).abs() <= 1.15
                            && !frame.objects().any(|e| {
                                let ex = f32::from(e.position.rx()) + 0.5;
                                let ez = f32::from(e.position.ry()) + 0.5;
                                let dx = ex - wpos.x;
                                let dz = ez - wpos.z;
                                dx * dx + dz * dz < 1.55 * 1.55
                            });
                        let spawn_pos = Vec3::new(wpos.x, wpos.y.max(surf_y + 0.05), wpos.z);
                        let final_kind = if open_water_shell {
                            crate::render::world_3d_fx::WarheadVfxKind::WaterSplash
                        } else {
                            vfx_kind
                        };
                        world_3d.vfx.spawn_warhead_vfx(final_kind, spawn_pos, Vec3::Y, vfx_profile, live_terrain);
                    }
                }
                if is_fresh && (cam_state.fps_active || cam_state.fps_unit_id.is_some()) {
                    let dist = _eye.distance(wpos);
                    let max_r = if heavy { 15.0 } else { 9.5 };
                    if dist < max_r {
                        let falloff = (1.0 - dist / max_r).powi(2);
                        let amp = falloff * if heavy { 0.85 } else { 0.42 } * vfx_profile.power.clamp(0.5, 1.8);
                        pending_blast_shake = pending_blast_shake.max(amp);
                    }
                }
            } else if let Some((scale, heavy)) = explosion_fx_scale(&type_name) {
                let is_fresh = !world_3d.vfx.has_seen_anim(anim_id);
                // Hide redundant 2D SHP billboard whenever our 3D effect handles the explosion!
                hidden_3d_effect_ids.insert(anim_id);
                effect_world_positions.remove(&anim_id);
                let cull_rad = if heavy { 18.0 } else { 6.0 };
                let max_dist_sq = if heavy { 135.0 * 135.0 } else { 82.0 * 82.0 };
                if is_fresh {
                    if !in_view(wpos, cull_rad) || _eye.distance_squared(wpos) > max_dist_sq {
                        world_3d.vfx.mark_anim_seen(anim_id);
                    } else {
                        let surf = classify_surface_impact(live_terrain, &presentation.theater_name, wpos);
                        let surf_y = sample_terrain_world_y(live_terrain, wpos.x, wpos.z);
                        let open_water_shell = !heavy
                            && surf == crate::render::world_3d_fx::SurfaceImpactKind::Water
                            && (wpos.y - surf_y).abs() <= 1.15
                            && !frame.objects().any(|e| {
                                let ex = f32::from(e.position.rx()) + 0.5;
                                let ez = f32::from(e.position.ry()) + 0.5;
                                let dx = ex - wpos.x;
                                let dz = ez - wpos.z;
                                dx * dx + dz * dz < 1.55 * 1.55
                            });
                        if open_water_shell {
                            world_3d.vfx.mark_anim_seen(anim_id);
                            let surf_pos = Vec3::new(wpos.x, surf_y, wpos.z);
                            let power = (scale * 0.90).clamp(0.55, 1.8);
                            world_3d.vfx.spawn_surface_impact_vfx(surf_pos, surf, power, live_terrain);
                        } else {
                            world_3d.vfx.register_explosion_if_new(anim_id, wpos, scale, heavy);
                            if (heavy || scale >= 0.60) && (wpos.y - surf_y).abs() <= 1.35 {
                                let surf_pos = Vec3::new(wpos.x, surf_y, wpos.z);
                                let power = (scale * if heavy { 1.25 } else { 0.85 }).clamp(0.48, 2.2);
                                world_3d.vfx.spawn_surface_impact_vfx(surf_pos, surf, power, live_terrain);
                            }
                        }
                    }
                }
                if is_fresh && (cam_state.fps_active || cam_state.fps_unit_id.is_some()) {
                    let dist = _eye.distance(wpos);
                    let max_r = if heavy { 15.0 } else { 9.5 };
                    if dist < max_r {
                        let falloff = (1.0 - dist / max_r).powi(2);
                        let amp = falloff * if heavy { 0.85 } else { 0.42 } * scale.clamp(0.6, 1.8);
                        pending_blast_shake = pending_blast_shake.max(amp);
                    }
                }
            }
        }
        world_3d.vfx.sync_seen_anims(&live_anim_ids);

        // Register exact 3D world positions for live gas/chem/fire/smoke particles so they render
        // cleanly at their true height & never get dropped by nearby 3D entity bounding boxes.
        for (_, system) in sim.particle_systems().iter() {
            for particle in system.particles() {
                let pc = particle.coords();
                let pw = Vec3::new(
                    pc.x as f32 / 256.0,
                    (pc.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                        * ELEVATION_TO_WORLD,
                    pc.y as f32 / 256.0,
                );
                if pos_fog_visible(pw) {
                    let gy = sample_terrain_world_y(live_terrain, pw.x, pw.z);
                    effect_world_positions.insert(
                        particle.stable_id(),
                        Vec3::new(pw.x, pw.y.max(gy + 0.08), pw.z),
                    );
                }
            }
        }

        // 3. Live projectiles: bright 3D directional tracers, muzzle flash & glowing rocket streaks,
        //    plus 3D `NAMISL` model + roaring reentry thruster plume on Nuclear missiles.
        let mut live_proj_ids = HashSet::new();
        let mut visible_launches = HashSet::new();
        for (&proj_id, projectile) in sim.projectiles().iter() {
            live_proj_ids.insert(proj_id);
            // The same display plan feeds the 2D inset. Suppress only its
            // projectile pieces in this 3D pass, never their source unit.
            hidden_3d_effect_ids.insert(proj_id);
            let p_world = projectile_coord_to_world(projectile.position());
            let (dir, is_new) = world_3d.vfx.track_projectile_direction(proj_id, p_world);
            if !pos_fog_visible(p_world) {
                continue;
            }
            if is_new {
                visible_launches.insert((projectile.source_id(), projectile.payload().projectile_type()));
            }
            let proj_type = projectile
                .payload()
                .projectile_type()
                .map(|id| interner.resolve(id).to_ascii_uppercase());
            // Electric shrapnel has its own bolt from the struck unit.
            // Do not shift these invisible projectiles to the firer's muzzle.
            if matches!(proj_type.as_deref(), Some("ELECTRICBOUNCE" | "SMALLTESLAP" | "PSYCHIC")) {
                continue;
            }
            if proj_type.as_deref().is_some_and(|n| n.contains("NUKE")) {
                let raw_p = projectile.position();
                let (sx_iso, sy_iso) = crate::util::lepton::absolute_leptons_to_screen(
                    raw_p.x, raw_p.y, raw_p.z,
                );
                nuke_hidden_screens.push([sx_iso, sy_iso]);
                let is_down = proj_type.as_deref().is_some_and(|n| n.contains("DOWN"));
                let missile_dir = if !is_new && dir.y.abs() > 0.25 {
                    dir.normalize()
                } else if is_down {
                    Vec3::NEG_Y
                } else {
                    Vec3::Y
                };
                let nuke_rocket = world_3d
                    .custom_vxl_limbs_at_frame_async(device, "NAMISL_ROCKET", 0)
                    .map(|(l, mh, _)| ("NAMISL_ROCKET", l, mh, false))
                    .or_else(|| {
                        world_3d
                            .custom_vxl_limbs_at_frame_async(device, "NAMISL", 0)
                            .map(|(l, mh, _)| {
                                let warhead_only = l.len() >= 2;
                                ("NAMISL", l, mh, warhead_only)
                            })
                    });
                if let Some((rocket_key, limbs, model_h, warhead_only)) = nuke_rocket {
                    let rx = (p_world.x.floor().max(0.0) as u16)
                        .min(live_terrain.map_or(u16::MAX, |t| t.width().saturating_sub(1)));
                    let ry = (p_world.z.floor().max(0.0) as u16)
                        .min(live_terrain.map_or(u16::MAX, |t| t.height().saturating_sub(1)));
                    let tint = lighting_grid.techno_tint_at((rx, ry));
                    let tilt = if missile_dir.y < -0.999 {
                        glam::Quat::from_rotation_x(std::f32::consts::PI)
                    } else {
                        glam::Quat::from_rotation_arc(Vec3::Y, missile_dir)
                    };
                    let spin = glam::Quat::from_axis_angle(Vec3::Y, now_secs as f32 * 2.4);
                    let center_shift = if warhead_only || rocket_key == "NAMISL_ROCKET" {
                        Mat4::from_translation(Vec3::new(0.0, -0.26 * model_h, 0.0))
                    } else {
                        Mat4::IDENTITY
                    };
                    let anchor = Mat4::from_translation(p_world)
                        * Mat4::from_quat(tilt * spin)
                        * center_shift
                        * basis;
                    for (limb_idx, local) in limbs.into_iter().enumerate() {
                        if warhead_only && limb_idx != 1 {
                            continue;
                        }
                        voxel_draws.push((
                            VoxelMeshKey::new(rocket_key, 0, 0, limb_idx),
                            VoxelInstanceGpu {
                                model: (anchor * local).to_cols_array_2d(),
                                tint_alpha: [tint[0], tint[1], tint[2], 1.0],
                                remap_and_pal: [0, 0],
                                slice_params: [1.0, 0.0, 1.0, 0.0],
                            },
                        ));
                    }
                }
                push_nuke_thruster_3d(
                    &mut fx_add_verts,
                    cam_forward,
                    cam_right,
                    cam_up,
                    p_world,
                    missile_dir,
                    now_secs as f32,
                );
                continue;
            }
            let raw_origin = projectile_coord_to_world(projectile.launch_origin());
            let mut visual_origin = raw_origin;
            if is_new && let Some(&bounds) = garrison_bounds.get(&projectile.source_id()) {
                visual_origin = garrison_muzzle(&garrison_cover, projectile.source_id(), bounds,
                    raw_origin, projectile_coord_to_world(projectile.launch_target()));
                world_3d.vfx.register_garrison_launch(proj_id, visual_origin - raw_origin);
            } else if is_new && let Some(&tips) = unit_muzzle_tips.get(&projectile.source_id()) {
                let muz = world_3d.vfx.next_muzzle(projectile.source_id(), tips);
                visual_origin = muz;
                world_3d
                    .vfx
                    .register_projectile_muzzle_shift(proj_id, muz - raw_origin);
            }
            let p_world = p_world + world_3d.vfx.projectile_visual_offset(proj_id);
            // Classify the live bullet so missiles/bombs/flak never fall back to
            // a flat straight tracer. Velocity-derived heading (not the previous
            // frame's position delta) keeps newly spawned rounds aligned, and
            // ballistic gravity keeps the mesh pitched along its real arc.
            let ptype = proj_type
                .as_deref()
                .and_then(|n| rules.and_then(|r| r.projectile(n)));
            let shooter_upper = frame
                .object(projectile.source_id())
                .map(|e| interner.resolve(e.type_ref()).to_ascii_uppercase());
            let vis_kind = classify_projectile_visual(
                proj_type.as_deref().unwrap_or_default(),
                ptype,
                shooter_upper.as_deref(),
            );
            if shooter_upper.as_deref().is_some_and(crate::sim::world::fps_specials_a::contact_only) {
                continue;
            }
            if matches!(shooter_upper.as_deref(), Some("DLPH" | "CAOS" | "MIND" | "YURI" | "YURIPR" | "PTROOP"
                | "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI"
                | "V3" | "DRED" | "DREAD" | "VLAD"))
                || (shooter_upper.as_deref() == Some("BSUB") && vis_kind != ProjectileVisKind::Torpedo)
                || proj_type.as_deref() == Some("PSYCHICCONTROL") {
                continue;
            }
            let native_vel = projectile.velocity().native();
            let vel_world = Vec3::new(
                f64::from_bits(native_vel[0].bits()) as f32 / 256.0,
                (f64::from_bits(native_vel[2].bits()) as f32
                    / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    * ELEVATION_TO_WORLD,
                f64::from_bits(native_vel[1].bits()) as f32 / 256.0,
            );
            let flight_dir = if vel_world.length_squared() > 1e-6 {
                vel_world.normalize()
            } else {
                dir
            };
            if is_new && vis_kind != ProjectileVisKind::Bomb {
                let (muzzle_kind, muzzle_col, muzzle_scale) = match vis_kind {
                    ProjectileVisKind::Missile => (WeaponVfxKind::Rocket, [1.0, 0.72, 0.24], 1.05),
                    ProjectileVisKind::Flak => (WeaponVfxKind::Flak, [1.0, 0.70, 0.22], 0.95),
                    ProjectileVisKind::Torpedo => (WeaponVfxKind::Torpedo, [0.72, 0.94, 1.0], 0.90),
                    ProjectileVisKind::Bomb => (WeaponVfxKind::SmallArms, [1.0, 0.72, 0.24], 0.55),
                    ProjectileVisKind::Shell => {
                        let heavy_gun = matches!(
                            shooter_upper.as_deref(),
                            Some(
                                "HTNK" | "MTNK" | "APOC" | "LTNK" | "TNKD" | "DEST" | "CDEST"
                                    | "GTGCAN" | "SCHD" | "XCOMET" | "UTNK"
                            )
                        );
                        if heavy_gun {
                            let s = if matches!(shooter_upper.as_deref(), Some("APOC" | "GTGCAN" | "DEST")) {
                                1.25
                            } else {
                                1.0
                            };
                            (WeaponVfxKind::TankCannon, [1.0, 0.76, 0.26], s)
                        } else {
                            (WeaponVfxKind::SmallArms, [1.0, 0.86, 0.42], 0.85)
                        }
                    }
                };
                world_3d.vfx.spawn_weapon_muzzle_vfx(
                    visual_origin,
                    flight_dir,
                    muzzle_kind,
                    muzzle_col,
                    muzzle_scale,
                );
            }
            match vis_kind {
                ProjectileVisKind::Missile => {
                    push_missile_dart_3d(&mut fx_solid_verts, cam_right, cam_up,
                        p_world, flight_dir, now_secs as f32, 1.0, [0.72, 0.76, 0.78]);
                    // Blazing HDR missile exhaust flame plume + dynamic flying rocket tail light (Parallax Incursion 00:20/00:24!)
                    let is_heavy_msl = matches!(
                        shooter_upper.as_deref(),
                        Some("V3" | "DRED" | "DREAD" | "VLAD" | "BSUB" | "ORCA" | "BEAG" | "HORNET" | "NASAM" | "GAPAT")
                    );
                    let m_len = if is_heavy_msl { 1.12 } else { 0.64 };
                    let m_wid = if is_heavy_msl { 0.092 } else { 0.064 };
                    let flick = 0.80 + 0.20 * ((now_secs as f32 * 44.0) + (proj_id as f32 * 1.7)).sin();
                    let nozzle = p_world - flight_dir * 0.11;
                    let flame_tail = nozzle - flight_dir * (m_len * flick);
                    push_tapered_streak(
                        &mut fx_add_verts,
                        flame_tail,
                        nozzle,
                        cam_forward,
                        m_wid * flick,
                        [1.0, 0.54, 0.10, 0.94],
                    );
                    push_tapered_streak(
                        &mut fx_add_verts,
                        nozzle - flight_dir * (m_len * 0.42 * flick),
                        nozzle,
                        cam_forward,
                        m_wid * 0.48 * flick,
                        [1.0, 0.96, 0.78, 0.98],
                    );
                    cam_uniform.combat.add(
                        shadow_focus.0,
                        nozzle,
                        nozzle,
                        [1.0, 0.56, 0.14],
                        if is_heavy_msl { 6.0 } else { 4.8 },
                        if is_heavy_msl { 1.24 } else { 0.95 } * flick,
                    );
                    if small_missile_trail(proj_type.as_deref().unwrap_or_default(),
                        ptype.and_then(|p| p.image.as_deref()), ptype.is_some_and(|p| p.use_line_trail))
                    {
                        let id = MissileTrailId::Projectile(proj_id);
                        world_3d.vfx.track_missile_trail(id, p_world - flight_dir * 0.07, binary_frame);
                    }
                }
                ProjectileVisKind::Bomb => {
                    let heading = if shooter_upper.as_deref() == Some("ZEP") {
                        frame.object(projectile.source_id()).map(|e| {
                            let step = (vxl_raster::voxel_facing_step_u16(e.pose.body) & 31) as u8;
                            (basis * voxel_body_facing(step)).transform_vector3(Vec3::X).normalize_or(Vec3::X)
                        }).unwrap_or(Vec3::X)
                    } else { flight_dir };
                    push_falling_bomb_3d(&mut fx_solid_verts, p_world, heading, 0.95);
                }
                ProjectileVisKind::Flak => {
                    let aa = shooter_upper.as_deref() == Some("HTK")
                        && (ptype.is_some_and(|p| p.aa) || flight_dir.y > 0.08);
                    push_flak_streak(
                        &mut fx_add_verts, raw_origin + world_3d.vfx.projectile_visual_offset(proj_id),
                        p_world, flight_dir, aa, [cam_forward, cam_right, cam_up],
                    );
                }
                ProjectileVisKind::Torpedo => {
                    let tail = p_world - flight_dir * 0.85;
                    let tip = p_world + flight_dir * 0.18;
                    push_tapered_streak(
                        &mut fx_add_verts,
                        tail,
                        tip,
                        cam_forward,
                        0.13,
                        [0.46, 0.94, 1.0, 0.84],
                    );
                    if emit_smoke_tick {
                        world_3d.vfx.spawn_projectile_trail_styled(
                            p_world,
                            vel_world,
                            [0.76, 0.95, 1.0],
                            false,
                            SmokeStyle::WaterSplash,
                        );
                    }
                }
                ProjectileVisKind::Shell => {
                    let bright = projectile.payload().bright();
                    let tail = p_world - flight_dir * p_world.distance(raw_origin).min(0.52);
                    let tip = p_world + flight_dir * 0.10;
                    let col = if bright {
                        [1.0, 0.93, 0.62, 0.96]
                    } else {
                        [1.0, 0.72, 0.26, 0.94]
                    };
                    push_tapered_streak(&mut fx_add_verts, tail, tip, cam_forward, 0.026, col);
                    if _eye.distance_squared(p_world) > 2.25 {
                        push_glow_disc(
                            &mut fx_add_verts,
                            p_world,
                            0.044,
                            cam_right,
                            cam_up,
                            [1.0, 0.92, 0.55, 0.48],
                        );
                    }
                    if emit_smoke_tick && !bright {
                        world_3d.vfx.spawn_projectile_trail_styled(
                            p_world,
                            vel_world,
                            [0.72, 0.72, 0.74],
                            false,
                            SmokeStyle::Smoke,
                        );
                    }
                }
            }
        }
        world_3d.vfx.prune_projectiles(&live_proj_ids);

        // 3a. World / AI FireEvents (instant/hitscan bullets, MGs, fast shells, Tesla/Prism/AA)
        for ev in &pending_fire_events {
            // A gunner pulse has no FPS tracer. Its single native FireAt
            // event drives the rings even for the local 1P/3P owner.
            let event_weapon = rules.and_then(|r| r.weapon(interner.resolve(ev.weapon_id)));
            if let Some(wh) = event_weapon.filter(|weapon| weapon.area_fire)
                .and_then(|weapon| rules.and_then(|r| r.weapon_warhead(weapon)))
                .filter(|wh| wh.psychic_damage)
                && frame.object(ev.attacker_id).is_some_and(|actor|
                    rules.and_then(|r| r.object(interner.resolve(actor.type_ref()))).is_some_and(|obj| obj.gunner))
            {
                // AreaFire stores the cell at emission. Muzzle FLH can be
                // ahead of the hull and the vehicle may since have moved.
                let crate::sim::combat::TargetKind::Cell(rx, ry) = ev.target else { continue };
                let x = f32::from(rx) + 0.5;
                let z = f32::from(ry) + 0.5;
                let ground = sample_terrain_world_y(live_terrain, x, z);
                let y = frame.object(ev.attacker_id).filter(|actor| actor.on_bridge())
                    .and_then(|actor| actor.position.exact_z_leptons())
                    .map_or(ground, |h| (h as f32 * ELEVATION_TO_WORLD
                        / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32).max(ground));
                let p = Vec3::new(x, y, z);
                if pos_fog_visible(p) {
                    world_3d.vfx.spawn_psi_pulse(p, wh.cell_spread_f64 as f32);
                }
                continue;
            }
            if Some(ev.attacker_id) == fps_unit_id && directly_controlled {
                continue;
            }
            // A live projectile owns the travel and hit. Don't also draw an instant line.
            if let Some(w) = rules.and_then(|r| r.weapon(interner.resolve(ev.weapon_id)))
                && let Some(kind) = w.projectile.as_deref().and_then(|p| interner.get(p))
                && !w.is_sonic && !interner.resolve(ev.weapon_id).to_ascii_uppercase().contains("CHAOS")
                && visible_launches.contains(&(ev.attacker_id, Some(kind)))
            {
                continue;
            }
            let shooter = frame.object(ev.attacker_id).map(|a|
                interner.resolve(a.type_ref()).to_ascii_uppercase()).unwrap_or_default();
            if crate::sim::world::fps_specials_a::contact_only(&shooter)
                || matches!(shooter.as_str(), "SPY" | "MIND" | "DRED" | "DREAD" | "VLAD" | "V3" | "CARRIER")
                || (shooter == "BSUB" && interner.resolve(ev.weapon_id).to_ascii_uppercase().contains("CRUISE"))
            {
                continue;
            }
            // A guided shot may still be in the spawner queue, or already hit
            // between redraws. Never synthesize a second straight tracer for it.
            if rules.and_then(|r| r.weapon(interner.resolve(ev.weapon_id)))
                .and_then(|w| w.projectile.as_deref())
                .and_then(|name| rules.and_then(|r| r.projectile(name)))
                .is_some_and(|p| p.rot > 0 && !p.inviso)
                && shooter != "DLPH"
            {
                continue;
            }
            if let Some(wh) = event_weapon.and_then(|w| rules.and_then(|r| r.weapon_warhead(w))) {
                if wh.mind_control || wh.bomb_disarm { continue; }
                let pulse = interner.resolve(ev.weapon_id);
                let psi = pulse.eq_ignore_ascii_case("PsiWave") || pulse.eq_ignore_ascii_case("SuperPsiWave");
                if psi || shooter == "CAOS" {
                    let p = effect_world_positions.get(&ev.attacker_id).copied()
                        .unwrap_or_else(|| projectile_coord_to_world(ev.fire_coord));
                    if pos_fog_visible(p) {
                        if psi { world_3d.vfx.spawn_psi_pulse(p, wh.cell_spread_f64 as f32); }
                        else { world_3d.vfx.spawn_chaos_cloud(p); }
                    }
                    continue;
                }
            }
            let to = match ev.target {
                crate::sim::combat::TargetKind::Entity(tid) => {
                    // Use the entity's actual 3D rendered model bounds center (so flying aircraft
                    // & rocketeers get hit RIGHT IN THEIR FUSELAGE CENTER, never halfway to the ground!)
                    if let Some(&(_, wmin, wmax, _, _)) =
                        rendered_entity_bounds.iter().find(|&&(id, ..)| id == tid)
                    {
                        Vec3::new(
                            (wmin[0] + wmax[0]) * 0.5,
                            wmin[1] + (wmax[1] - wmin[1]) * 0.52,
                            (wmin[2] + wmax[2]) * 0.5,
                        )
                    } else if let Some(ent) = frame.object(tid) {
                        let tx = ent.position.rx() as f32 + ent.position.sub_x().to_num::<f32>() / 256.0;
                        let tz = ent.position.ry() as f32 + ent.position.sub_y().to_num::<f32>() / 256.0;
                        let gy = sample_terrain_world_y(live_terrain, tx, tz);
                        let wy = ent
                            .position
                            .exact_z_leptons()
                            .map_or(gy, |z| {
                                (z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                                    * ELEVATION_TO_WORLD
                            })
                            .max(gy);
                        let y_off = if ent.category() == EntityCategory::Aircraft { 0.22 } else { 0.38 };
                        Vec3::new(tx, wy + y_off, tz)
                    } else if let Some((_, a)) = hud_anchors.iter().find(|(_, a)| a.stable_id == tid) {
                        Vec3::new(a.cx, a.ground_y + (a.max_y - a.ground_y).max(0.45) * 0.52, a.cz)
                    } else {
                        continue;
                    }
                }
                crate::sim::combat::TargetKind::Cell(cell_x, cell_y) => {
                    let tx = cell_x as f32 + 0.5;
                    let tz = cell_y as f32 + 0.5;
                    let ty = sample_terrain_world_y(live_terrain, tx, tz) + 0.14;
                    Vec3::new(tx, ty, tz)
                }
            };
            let mut from = if let Some(&bounds) = garrison_bounds.get(&ev.attacker_id) {
                garrison_muzzle(&garrison_cover, ev.attacker_id, bounds,
                    projectile_coord_to_world(ev.fire_coord), to)
            } else if let Some(&tips) = unit_muzzle_tips.get(&ev.attacker_id) {
                world_3d.vfx.next_muzzle(ev.attacker_id, tips)
            } else {
                let mut f = projectile_coord_to_world(ev.fire_coord);
                let min_fy = sample_terrain_world_y(live_terrain, f.x, f.z) + 0.14;
                if f.y < min_fy {
                    f.y = min_fy;
                }
                f
            };
            let min_fy_cal = sample_terrain_world_y(live_terrain, from.x, from.z) + 0.06;
            if from.y < min_fy_cal {
                from.y = min_fy_cal;
            }
            let wname = interner.resolve(ev.weapon_id);
            let wname_up = wname.to_ascii_uppercase();
            let wpn = rules.and_then(|r| r.weapon(wname));
            let is_mirage_ray = wname.eq_ignore_ascii_case("MirageGun")
                || wpn.is_some_and(|w| w.warhead.as_deref().is_some_and(|wh| wh.eq_ignore_ascii_case("MirageWH")));
            let is_electric = wpn.is_some_and(|w| w.is_electric_bolt);
            let sniper = matches!(shooter.as_str(), "SNIPE" | "VIRUS") || wname_up.starts_with("AWP");
            let is_flak_wpn = wname_up.contains("FLAK");
            let is_gat_wpn = wname_up.contains("GATTLING");
            let is_chaos_wpn = wname_up.contains("CHAOS");
            let is_chrono_wpn = wname_up.contains("NEUTRON") || wname_up.contains("CHRONO");
            // An RTS IFV also uses the weapon recorded at FireAt, not the
            // occupant at redraw time. A high-damage MP5 is still a rifle.
            let gunner = if shooter == "FV" {
                wpn.zip(rules).map(|(w, r)| crate::sim::world::GunnerShot::for_weapon(w, r))
            } else {
                None
            };
            let is_infantry_shooter = frame
                .object(ev.attacker_id)
                .is_some_and(|e| e.category() == EntityCategory::Infantry);
            let is_small_arms_name = wname_up.contains("AKM")
                || wname_up.contains("PISTOL")
                || wname_up.contains("MP5")
                || wname_up.contains("M60")
                || wname_up.contains("PARA")
                || wname_up.contains("RIFLE")
                || wname_up.contains("MAVERICK")
                || wname_up.contains("SUBMACHINE");
            let wvfx = if let Some(shot) = gunner {
                gunner_fx(shot)
            } else if is_electric {
                WeaponVfxKind::Tesla
            } else if is_mirage_ray {
                WeaponVfxKind::Mirage
            } else if is_chaos_wpn {
                WeaponVfxKind::Chaos
            } else if is_chrono_wpn {
                WeaponVfxKind::Chrono
            } else if wpn.is_some_and(|w| w.is_rad_beam || w.rad_level > 0) || wname_up.contains("VIRUS") {
                WeaponVfxKind::Radiation
            } else if wpn.is_some_and(|w| w.is_sonic) {
                WeaponVfxKind::Sonic
            } else if wpn.is_some_and(|w| w.is_laser || w.is_big_laser || w.is_railgun)
                || wname_up.contains("COMET")
                || wname_up.contains("PRISM")
            {
                WeaponVfxKind::Prism
            } else if is_flak_wpn {
                WeaponVfxKind::Flak
            } else if is_gat_wpn {
                WeaponVfxKind::Gattling
            } else if sniper || is_small_arms_name {
                WeaponVfxKind::SmallArms
            } else if (!is_infantry_shooter && wpn.is_some_and(|w| w.damage >= 45))
                || wname_up.contains("120MM")
                || wname_up.contains("105MM")
                || wname_up.contains("155MM")
                || wname_up.contains("SABOT")
                || wname_up.contains("ATGUN")
                || wname_up.contains("CANNON")
            {
                WeaponVfxKind::TankCannon
            } else {
                WeaponVfxKind::SmallArms
            };
            let color = if let Some(shot) = gunner {
                shot.tracer().0
            } else if is_mirage_ray {
                [1.0, 0.44, 0.14]
            } else if is_chaos_wpn {
                [0.86, 0.34, 0.96]
            } else if is_chrono_wpn {
                [0.62, 0.92, 1.0]
            } else if let Some(w) = wpn {
                if w.is_electric_bolt {
                    [0.42, 0.86, 1.0]
                } else if w.is_mag_beam
                    || w.warhead
                        .as_deref()
                        .is_some_and(|wh| wh.eq_ignore_ascii_case("MagneWH"))
                {
                    [0.82, 0.32, 1.0]
                } else if w.is_rad_beam || w.rad_level > 0 || wname_up.contains("VIRUS") {
                    [0.35, 1.0, 0.35]
                } else if w.is_sonic {
                    [0.55, 0.92, 1.0]
                } else if w.is_laser || w.is_big_laser {
                    [
                        (f32::from(w.laser_inner_color[0]) / 255.0).max(0.25),
                        (f32::from(w.laser_inner_color[1]) / 255.0).max(0.25),
                        (f32::from(w.laser_inner_color[2]) / 255.0).max(0.25),
                    ]
                } else if wname.eq_ignore_ascii_case("AGGattling3")
                    || wname.eq_ignore_ascii_case("AGGattling3E")
                    || wname.eq_ignore_ascii_case("AAGattling3")
                    || wname.eq_ignore_ascii_case("AAGattling3E")
                {
                    [1.0, 0.48, 0.14]
                } else if wname.eq_ignore_ascii_case("AGGattling2")
                    || wname.eq_ignore_ascii_case("AGGattling2E")
                    || wname.eq_ignore_ascii_case("AAGattling2")
                    || wname.eq_ignore_ascii_case("AAGattling2E")
                {
                    [1.0, 0.68, 0.24]
                } else if !sniper && w.damage >= 45 {
                    [1.0, 0.64, 0.18]
                } else {
                    [1.0, 0.88, 0.40]
                }
            } else {
                [1.0, 0.84, 0.36]
            };
            let is_magnet_shot = wpn.is_some_and(|w| {
                w.is_mag_beam
                    || w.warhead
                        .as_deref()
                        .is_some_and(|wh| wh.eq_ignore_ascii_case("MagneWH"))
            });
            let from_vis = pos_fog_visible(from);
            let to_vis = pos_fog_visible(to);
            if !is_magnet_shot && (from_vis || to_vis) {
                // Native beam systems below own their geometry and lifetime.
                if wpn.is_some_and(|w| w.is_electric_bolt || w.is_laser || w.is_big_laser || w.is_rad_beam) {
                    world_3d.vfx.remember_beam_tip(ev.fire_coord, from);
                    if to_vis {
                        world_3d.vfx.spawn_weapon_impact_vfx(to, wvfx, color, false);
                    }
                    continue;
                }
                world_3d
                    .vfx
                    .spawn_weapon_shot_vfx(from, to, wvfx, color);
            }
        }
    }

    // 4. 3D Volumetric Lasers, Tesla Lightning Bolts, Magnetron Waves, Radiation Beams & Missile Trails
    if let Some(rt) = state.match_state.sim_runtime.presentation() {
        let frame_opt = state.match_state.sim_runtime.frame();
        let entity_3d_point = |eid: u64, height_frac: f32, is_turret_origin: bool| -> Option<Vec3> {
            if is_turret_origin && let Some(&tip) = unit_turret_tips.get(&eid) {
                return Some(tip);
            }
            let bounds_pt = rendered_entity_bounds
                .iter()
                .find(|&&(id, ..)| id == eid)
                .map(|&(_, wmin, wmax, _, _)| {
                    Vec3::new(
                        (wmin[0] + wmax[0]) * 0.5,
                        wmin[1] + (wmax[1] - wmin[1]) * height_frac,
                        (wmin[2] + wmax[2]) * 0.5,
                    )
                });
            let mut p = if let Some(pt) = bounds_pt {
                pt
            } else if let Some(ent) = frame_opt.as_ref().and_then(|f| f.object(eid)) {
                let pos = &ent.position;
                let wx = pos.rx() as f32 + pos.sub_x().to_num::<f32>() / 256.0;
                let wz = pos.ry() as f32 + pos.sub_y().to_num::<f32>() / 256.0;
                let gy = sample_terrain_world_y(live_terrain, wx, wz);
                let wy = pos
                    .exact_z_leptons()
                    .map_or(gy, |z| {
                        (z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                            * ELEVATION_TO_WORLD
                    })
                    .max(gy);
                let y_off = if is_turret_origin {
                    0.56
                } else if ent.category() == EntityCategory::Aircraft {
                    0.22
                } else {
                    0.36
                };
                Vec3::new(wx, wy + y_off, wz)
            } else if let Some((_, a)) = hud_anchors.iter().find(|(_, a)| a.stable_id == eid) {
                let h = (a.max_y - a.ground_y).max(0.45);
                Vec3::new(a.cx, a.ground_y + h * height_frac, a.cz)
            } else {
                return None;
            };
            if is_turret_origin
                && let Some(ent) = frame_opt.as_ref().and_then(|f| f.object(eid))
            {
                let step = (vxl_raster::voxel_facing_step_u16(ent.pose.turret) & 31) as u8;
                let fwd_v = basis * voxel_body_facing(step) * glam::Vec4::X;
                let fwd = Vec3::new(fwd_v.x, 0.0, fwd_v.z).normalize_or_zero();
                p += fwd * 0.42;
            }
            Some(p)
        };
        for (_, wave) in rt.simulation.waves().iter() {
            if wave.wave_type() == 3 {
                // In 1st-person FPS Magnetron, skip world ribbons only for legacy GLB viewmodel.
                if wave.owner_id().is_some()
                    && wave.owner_id() == fps_unit_id
                    && !cam_state.fps_third_person
                    && !cam_state.fps_use_model_fp
                {
                    continue;
                }
                let from = wave
                    .owner_id()
                    .and_then(|oid| entity_3d_point(oid, 0.68, true))
                    .unwrap_or_else(|| projectile_coord_to_world(wave.source()));
                let to = match wave.target_ref() {
                    Some(crate::sim::combat::TargetKind::Entity(tid)) => {
                        entity_3d_point(tid, 0.48, false)
                            .unwrap_or_else(|| projectile_coord_to_world(wave.target()))
                    }
                    _ => {
                        let w_src = projectile_coord_to_world(wave.source());
                        let w_tgt = projectile_coord_to_world(wave.target());
                        if w_tgt.distance_squared(from) >= w_src.distance_squared(from) {
                            w_tgt
                        } else {
                            w_src
                        }
                    }
                };
                let alpha = if wave.decaying() { 0.58 } else { 0.92 };
                if let Some(&[rl, rr]) = wave.owner_id().and_then(|oid| tele_rail_tips.get(&oid)) {
                    let mid_rails = (rl + rr) * 0.5;
                    let beam_dir = (to - mid_rails).normalize_or(cam_forward);
                    let focus = mid_rails + beam_dir * 0.08;
                    for rail_pt in [rl, rr] {
                        push_glow_disc(
                            &mut fx_add_verts,
                            rail_pt,
                            0.10,
                            cam_right,
                            cam_up,
                            [0.72, 0.24, 1.0, alpha * 0.72],
                        );
                        push_beam_segment(
                            &mut fx_add_verts,
                            rail_pt,
                            focus,
                            cam_forward,
                            0.065,
                            [0.72, 0.28, 1.0, alpha * 0.78],
                        );
                    }
                    push_magnetron_ribbon_3d_ex(
                        &mut fx_add_verts,
                        cam_right,
                        cam_up,
                        mid_rails,
                        to,
                        now_secs as f32 * 24.0,
                        alpha,
                        true,
                    );
                } else {
                    push_magnetron_ribbon_3d_ex(
                        &mut fx_add_verts,
                        cam_right,
                        cam_up,
                        from,
                        to,
                        now_secs as f32 * 24.0,
                        alpha,
                        true,
                    );
                }
            }
        }
    }
    let beam_fog_visible = |world_p: Vec3| -> bool {
        if !fog_enabled {
            return true;
        }
        let Some(rt) = sim_pres else {
            return true;
        };
        fog_viewer_id.is_none_or(|viewer| {
            let rx = world_p.x.floor().max(0.0) as u16;
            let ry = world_p.z.floor().max(0.0) as u16;
            crate::app::presentation::instances::cell_shows_objects(
                viewer,
                rt.simulation.fog(),
                rx,
                ry,
                rt.simulation.session().game_options().fog_of_war,
            )
        })
    };
    let vm_input = if state.match_state.input.camera_3d.fps_active
        && !state.match_state.input.camera_3d.fps_third_person
        && (!state.match_state.input.camera_3d.fps_use_model_fp || !fps_self_rendered_3d)
        && !(state.match_state.input.camera_3d.fps_ads_held
            && state.match_state.input.camera_3d.is_sniper_unit())
    {
        vm_owned.as_ref().map(|(vm_key, team_rgb, light_tint, actor, moving)| {
            let sprinting = state
                .match_state
                .input
                .keys_held
                .contains(&winit::keyboard::KeyCode::ShiftLeft)
                || state
                    .match_state
                    .input
                    .keys_held
                    .contains(&winit::keyboard::KeyCode::ShiftRight);
            let cam_3d = &state.match_state.input.camera_3d;
            let fire_age = (now_secs - cam_3d.fps_last_shot_secs) as f32;
            let firing_age_secs = if (0.0..2.0).contains(&fire_age) {
                fire_age
            } else {
                -1.0
            };
            let sun_world = Vec3::new(sun_dir[0], sun_dir[1], sun_dir[2]).normalize();
            let sun_dir_view = Vec3::new(
                sun_world.dot(cam_right),
                sun_world.dot(cam_up),
                sun_world.dot(cam_forward),
            )
            .normalize_or(Vec3::new(0.35, 0.85, 0.38));
            let gat_rotor_speed = cam_3d
                .fps_unit_id
                .and_then(|uid| {
                    let rt = state.match_state.sim_runtime.presentation()?;
                    let ent = state.match_state.sim_runtime.frame()?.object(uid)?;
                    let obj = rt
                        .resources
                        .rules
                        .object(rt.simulation.interner().resolve(ent.type_ref()))?;
                    if !obj.is_gattling {
                        return None;
                    }
                    let st = ent.gattling_stage();
                    let elite = ent.veterancy.rank_kind()
                        == crate::sim::combat::veterancy::VeterancyRank::Elite;
                    let cap = obj.gattling_stages.threshold(2, elite).max(1) as f32;
                    let heat = (ent.gattling_value() as f32 / cap).clamp(0.0, 1.25);
                    let active_boost =
                        if (0.0..0.32).contains(&fire_age) || cam_3d.fps_firing_held {
                            1.0 + heat * 4.5 + (f32::from(st)) * 1.1
                        } else {
                            0.45 + heat * 2.5
                        };
                    Some(active_boost)
                })
                .unwrap_or(1.0);
            let payload_ready_mask = if matches!(
                vm_key.as_str(),
                "V3" | "DRED" | "DREAD" | "VLAD" | "BSUB"
            ) {
                cam_3d.fps_unit_id.and_then(|uid| {
                    let ent = state.match_state.sim_runtime.frame()?.object(uid)?;
                    let sm = ent.spawn_manager.as_ref()?;
                    Some(sm.ready_mask())
                })
            } else {
                None
            };
            let steady_missile_vm = matches!(
                vm_key.as_str(),
                "V3" | "DRED" | "DREAD" | "VLAD" | "BSUB"
            );
            crate::render::world_3d::ViewmodelRenderInput {
                type_key: vm_key.as_str(),
                infantry: actor.as_deref(),
                team_rgb: *team_rgb,
                light_tint: *light_tint,
                moving: cam_3d.fps_was_moving_keys || (actor.is_some() && *moving),
                sprinting,
                firing_age_secs,
                shot_parity: (cam_3d.fps_shot_count.wrapping_sub(1) & 1) == 1,
                ads_t: if cam_3d.is_sniper_unit() {
                    0.0
                } else {
                    cam_3d.fps_vm_ads_t
                },
                time_secs: now_secs as f32,
                rotor_speed: gat_rotor_speed,
                sway_offset: if steady_missile_vm {
                    [0.0, 0.0]
                } else {
                    [
                        (-cam_3d.fps_smooth_turn_bank * 0.045).clamp(-0.02, 0.02),
                        0.0,
                    ]
                },
                sun_dir_view,
                payload_ready_mask,
            }
        })
    } else {
        None
    };
    world_3d.prepare_viewmodel(device, queue, batch_renderer, vm_input.as_ref());
    let vm_muzzle_view = world_3d.active_viewmodel_muzzle_view();
    let vm_muzzle_alt_view = world_3d.active_viewmodel_muzzle_alt_view();
    let aspect_vm = (viewport_rect[2] as f32 / viewport_rect[3].max(1) as f32).max(0.2);
    let vm_proj = crate::render::world_3d::viewmodel_projection(aspect_vm);
    let project_port = |p| camera_3d::viewmodel_port_world(p, _eye, view_proj, aspect_vm, f32::INFINITY);
    let vm_muzzle_world = vm_muzzle_view.and_then(project_port);
    let vm_muzzle_alt_world = vm_muzzle_alt_view.and_then(project_port);

    // First-person Viewmodel directional HDR muzzle flash (crisp star spikes + forward flame jet,
    // compact core so it NEVER obstructs aiming, plus synchronized world dynamic flash light!)
    let mut vm_fx_verts: Vec<FxVertex3D> = Vec::new();
    if let Some(ref vm_in) = vm_input
        && vm_in.firing_age_secs >= 0.0
    {
        let vk = vm_in.type_key;
        let is_silent_or_melee = matches!(
            vk,
            "DOG" | "ADOG" | "BRUTE" | "BRUT" | "TERROR" | "DRON" | "SPY" | "ENGI"
                | "ENGINEER" | "SENGINEER" | "YENGINEER" | "YURI" | "YURIPR" | "PTROOP"
                | "BORIS_AIRSTRIKE" | "MIND" | "DLPH" | "CAOS"
        );
        if !is_silent_or_melee {
            let is_heavy = matches!(
                vk,
                "HTNK" | "MTNK" | "APOC" | "LTNK" | "TNKD" | "DEST" | "CDEST"
                    | "UTNK" | "SCHD" | "XCOMET" | "V3" | "DRED" | "DREAD" | "VLAD"
            );
            let flash_dur = if is_heavy { 0.125 } else { 0.078 };
            if vm_in.firing_age_secs < flash_dur {
                let active_vm_tip = if vm_in.shot_parity {
                    vm_muzzle_alt_view.or(vm_muzzle_view)
                } else {
                    vm_muzzle_view
                };
                if let Some(tip) = active_vm_tip {
                    let frac = (1.0 - vm_in.firing_age_secs / flash_dur).clamp(0.0, 1.0);
                    let intensity = frac * frac;
                    let (outer_rgb, core_rgb) = match vk {
                        "TTNK" | "SHK" => ([0.32, 0.78, 1.0], [0.90, 0.98, 1.0]),
                        "SREF" | "DISK" => ([0.62, 0.90, 1.0], [1.0, 1.0, 1.0]),
                        "DESO" | "VIRUS" => ([0.34, 1.0, 0.42], [0.88, 1.0, 0.82]),
                        "CLEG" | "CCOMAND" => ([0.44, 0.88, 1.0], [0.95, 1.0, 1.0]),
                        _ => ([1.0, 0.64, 0.16], [1.0, 0.96, 0.82]),
                    };
                    let scale = if is_heavy { 0.24 } else { 0.115 } * (0.68 + 0.48 * intensity);
                    let roll = (state.match_state.input.camera_3d.fps_shot_count as f32) * 1.17;
                    let spikes = if is_heavy { 6.0 } else { 4.0 };
                    let vm_right = Vec3::X;
                    let vm_up = Vec3::Y;
                    let vm_fwd = Vec3::NEG_Z;
                    let flash_pos = tip + vm_fwd * if is_heavy { 0.08 } else { 0.045 };
                    // 1) Crisp star-burst spikes perpendicular to barrel (zero oversized round blob!)
                    push_muzzle_star(
                        &mut vm_fx_verts,
                        flash_pos,
                        scale * 1.18,
                        vm_right,
                        vm_up,
                        [outer_rgb[0], outer_rgb[1], outer_rgb[2], (0.94 * intensity).clamp(0.0, 1.0)],
                        roll,
                        spikes,
                    );
                    push_muzzle_star(
                        &mut vm_fx_verts,
                        flash_pos,
                        scale * 0.56,
                        vm_right,
                        vm_up,
                        [core_rgb[0], core_rgb[1], core_rgb[2], (0.98 * intensity).clamp(0.0, 1.0)],
                        roll + 0.52,
                        spikes,
                    );
                    // 2) Punchy forward flame jets bursting along barrel axis (-Z)
                    let jet_len = if is_heavy { 0.46 } else { 0.22 } * (0.60 + 0.55 * intensity);
                    let jet_w = if is_heavy { 0.055 } else { 0.026 } * (0.70 + 0.35 * intensity);
                    push_tapered_streak(
                        &mut vm_fx_verts,
                        tip,
                        tip + vm_fwd * jet_len,
                        Vec3::Y,
                        jet_w,
                        [outer_rgb[0], outer_rgb[1], outer_rgb[2], (0.88 * intensity).clamp(0.0, 1.0)],
                    );
                    push_tapered_streak(
                        &mut vm_fx_verts,
                        tip,
                        tip + vm_fwd * (jet_len * 0.62),
                        Vec3::X,
                        jet_w * 0.62,
                        [core_rgb[0], core_rgb[1], core_rgb[2], (0.95 * intensity).clamp(0.0, 1.0)],
                    );
                    // 3) Synchronized world-space dynamic muzzle illumination on nearby ground/walls/tanks!
                    let world_tip = if vm_in.shot_parity {
                        vm_muzzle_alt_world.or(vm_muzzle_world)
                    } else {
                        vm_muzzle_world
                    }
                    .unwrap_or(_eye + cam_forward * 0.85);
                    cam_uniform.combat.add(
                        shadow_focus.0,
                        world_tip,
                        world_tip + cam_forward * 0.6,
                        outer_rgb,
                        if is_heavy { 9.5 } else { 5.2 },
                        if is_heavy { 1.65 } else { 0.95 } * intensity,
                    );
                }
            }
        }
    }
    world_3d.set_viewmodel_fx_add_verts(vm_fx_verts);

    let pilot_ports = vm_muzzle_world.map(|p| (p, vm_muzzle_alt_world, None))
        .or_else(|| unit_muzzle_tips.get(&pilot?).copied());
    let launch_tip = |shooter, offset| {
        pilot_launch_tip(shooter, pilot, offset, cam_state.fps_shot_count, pilot_ports)
    };
    // A rider always uses its own cargo port, never the pilot's viewmodel.
    let rider_tip = |id: u64| passenger_ports.get(&id).copied();
    world_3d.vfx.follow_pilot_beams(pilot, pilot_ports, rider_tip);
    for (ev, beam) in pilot_impacts {
        let tip = ev.passenger.map(|p| rider_tip(p.id).unwrap_or(Vec3::from_array(ev.start_pos)))
            .or_else(|| launch_tip(ev.shooter_id, ev.launch_port))
            .or_else(|| ev.gunner.map(|_| Vec3::from_array(ev.start_pos)));
        let to = Vec3::from_array(ev.hit_pos);
        if let Some(kind) = beam {
            let from = tip.unwrap_or_else(|| Vec3::from_array(ev.start_pos));
            world_3d.vfx.spawn_weapon_shot_vfx(from, to, kind, ev.color);
            if let Some(rider) = ev.passenger {
                world_3d.vfx.attach_pilot_beam(rider.id, 0);
            } else if tip.is_some() && let (Some(id), Some(port)) = (pilot, ev.launch_port) {
                world_3d.vfx.attach_pilot_beam(id, cam_state.fps_shot_count.saturating_sub(1) + u32::from(port));
            }
        } else if let Some(from) = tip {
            world_3d.vfx.fps_launch_streak(from, to, ev.color);
        }
    }

    if let (Some(rt), Some(frame)) = (sim_pres, state.match_state.sim_runtime.frame()) {
        let sim = &rt.simulation;
        let interner = sim.interner();
        let binary_frame = sim.session().binary_frame();
        world_3d.vfx.prune_fps_launches(binary_frame);
        // 3b. Live FPS-fired projectiles: real 3D missile darts / voxel rockets,
        // falling bombs, flak tracers and short shell tracers. Beams, electric
        // bolts and prism lasers keep their dedicated beam pass above and are
        // skipped here so nothing is drawn twice.
        for (idx, b) in sim.fps_bullets().iter().enumerate() {
            hidden_3d_effect_ids.insert(crate::app::presentation::instances::fps_bullet_draw_id(idx));
            if b.is_sonic || b.is_mind_control(&rt.resources.rules) || b.melee_kind.is_some() || b.is_beam || b.is_electric || b.is_prism {
                continue;
            }
            let pname = b.projectile_name.as_str();
            let p_world = Vec3::from_array(b.pos);
            if network && !beam_fog_visible(p_world) {
                continue;
            }
            // Keep authoritative world positions for collision, visibility and
            // flight after launch. The initial segment alone uses a local socket.
            let id = MissileTrailId::fps(b.shooter_id, b.start_pos, b.age_ticks, binary_frame);
            let raw = Vec3::from_array(b.start_pos);
            let launch = b.passenger.map(|rider| {
                if b.age_ticks <= 1 { rider_tip(rider.id).unwrap_or(raw) } else { raw }
            }).or_else(|| launch_tip(Some(b.shooter_id), b.launch_port))
                .or_else(|| b.gunner.map(|_| raw))
                .filter(|_| b.age_ticks <= 8)
                .map(|tip| world_3d.vfx.fps_launch_sample(id, tip, b.age_ticks));
            let start = launch.map_or(raw, |(tip, _)| tip);
            // A slow round can still be inside the hull after the first tick.
            // Ease the visual offset out over the initial flight, never move
            // the collision path or rewrite the missile's actual destination.
            let p_world = if b.age_ticks == 0 { start } else if (network || b.passenger.is_some()) && launch.is_some() {
                let reach = b.target_pos.map(|p| Vec3::from_array(p).distance(raw))
                    .unwrap_or(1.5).clamp(0.01, 1.5);
                p_world + (start - raw) * (1.0 - p_world.distance(raw) / reach).clamp(0.0, 1.0)
            } else { p_world };
            let vel = Vec3::from_array(b.vel);
            let m_dir = if launch.is_some() && b.age_ticks > 0 && b.age_ticks <= 2 {
                (p_world - start).normalize_or(vel.normalize_or(Vec3::Y))
            } else {
                vel.normalize_or(Vec3::Y)
            };
            let ptype = rules.and_then(|r| r.projectile(pname));
            let shooter_upper = b.passenger.map(|p| p.infantry_type)
                .or_else(|| frame.object(b.shooter_id).map(|e| e.type_ref()))
                .map(|kind| interner.resolve(kind).to_ascii_uppercase());
            let vis_kind = match b.gunner {
                Some(crate::sim::world::GunnerShot::Flak) => ProjectileVisKind::Flak,
                Some(crate::sim::world::GunnerShot::Missile) => ProjectileVisKind::Missile,
                _ => classify_projectile_visual(&pname.to_ascii_uppercase(), ptype, shooter_upper.as_deref()),
            };
            if let Some((tip, true)) = launch
                && matches!(vis_kind, ProjectileVisKind::Shell | ProjectileVisKind::Flak)
            {
                world_3d.vfx.fps_launch_streak(tip, p_world, b.color);
            }
            match vis_kind {
                ProjectileVisKind::Torpedo => {
                    let tail = p_world - m_dir * 0.85;
                    let tip = p_world + m_dir * 0.18;
                    push_tapered_streak(
                        &mut fx_add_verts,
                        tail,
                        tip,
                        cam_forward,
                        0.13,
                        [0.46, 0.94, 1.0, 0.84],
                    );
                    if emit_smoke_tick {
                        world_3d.vfx.spawn_projectile_trail_styled(
                            p_world,
                            vel,
                            [0.76, 0.95, 1.0],
                            false,
                            SmokeStyle::WaterSplash,
                        );
                    }
                }
                ProjectileVisKind::Missile => {
                    let is_aircraft_ordnance = matches!(
                        shooter_upper.as_deref(),
                        Some("ORCA" | "BEAG" | "HORNET" | "BPLN" | "INTRUDER" | "HARRIER")
                    );
                    let dart_scale = if is_aircraft_ordnance { 1.25 } else { 1.0 };
                    push_missile_dart_3d(&mut fx_solid_verts, cam_right, cam_up,
                        p_world, m_dir, now_secs as f32, dart_scale, [0.76, 0.80, 0.84]);
                    // Blazing HDR FPS missile exhaust flame plume + dynamic flying rocket tail light!
                    let m_len = if is_aircraft_ordnance { 1.05 } else { 0.66 };
                    let m_wid = if is_aircraft_ordnance { 0.088 } else { 0.064 };
                    let flick = 0.80 + 0.20 * ((now_secs as f32 * 44.0) + (idx as f32 * 2.3)).sin();
                    let nozzle = p_world - m_dir * (0.11 * dart_scale);
                    if _eye.distance_squared(nozzle) > 0.65 {
                        push_tapered_streak(
                            &mut fx_add_verts,
                            nozzle - m_dir * (m_len * dart_scale * flick),
                            nozzle,
                            cam_forward,
                            m_wid * dart_scale * flick,
                            [1.0, 0.54, 0.10, 0.94],
                        );
                        push_tapered_streak(
                            &mut fx_add_verts,
                            nozzle - m_dir * (m_len * 0.42 * dart_scale * flick),
                            nozzle,
                            cam_forward,
                            m_wid * 0.48 * dart_scale * flick,
                            [1.0, 0.96, 0.78, 0.98],
                        );
                    }
                    cam_uniform.combat.add(
                        shadow_focus.0,
                        nozzle,
                        nozzle,
                        [1.0, 0.56, 0.14],
                        if is_aircraft_ordnance { 5.8 } else { 4.8 },
                        if is_aircraft_ordnance { 1.18 } else { 0.95 } * flick,
                    );
                    if is_aircraft_ordnance
                        || small_missile_trail(&pname.to_ascii_uppercase(),
                            ptype.and_then(|p| p.image.as_deref()), ptype.is_some_and(|p| p.use_line_trail))
                    {
                        let seeded = launch.is_some_and(|(_, first)| first)
                            && world_3d.vfx.track_missile_trail(id, start, binary_frame.wrapping_sub(1));
                        let rear = p_world - m_dir * p_world.distance(start).min(0.07);
                        let fresh = world_3d.vfx.track_missile_trail(id, rear, binary_frame);
                        if is_aircraft_ordnance && emit_smoke_tick {
                            world_3d.vfx.spawn_projectile_trail_styled(
                                p_world,
                                vel,
                                [0.88, 0.88, 0.86],
                                false,
                                SmokeStyle::Smoke,
                            );
                        }
                        if (seeded || fresh)
                            && b.age_ticks <= 1
                            && (is_aircraft_ordnance
                                || b.passenger.is_some()
                                || (shooter_upper.as_deref() == Some("FV")
                                    && pname.eq_ignore_ascii_case("AAHeatSeeker2")))
                        {
                            world_3d.vfx.spawn_weapon_muzzle_vfx(
                                start, m_dir, WeaponVfxKind::Rocket, b.color, 0.75,
                            );
                        }
                    }
                }
                ProjectileVisKind::Bomb => {
                    let heading = if shooter_upper.as_deref() == Some("ZEP") {
                        frame.object(b.shooter_id).map(|e| {
                            let step = (vxl_raster::voxel_facing_step_u16(e.pose.body) & 31) as u8;
                            (basis * voxel_body_facing(step)).transform_vector3(Vec3::X).normalize_or(Vec3::X)
                        }).unwrap_or(Vec3::X)
                    } else { m_dir };
                    push_falling_bomb_3d(&mut fx_solid_verts, p_world, heading, 1.05);
                    if emit_smoke_tick {
                        world_3d.vfx.spawn_projectile_trail_styled(
                            p_world,
                            vel,
                            [0.72, 0.72, 0.70],
                            false,
                            SmokeStyle::Smoke,
                        );
                    }
                }
                ProjectileVisKind::Flak => {
                    let aa = shooter_upper.as_deref() == Some("HTK")
                        && (ptype.is_some_and(|p| p.aa) || m_dir.y > 0.08);
                    push_flak_streak(
                        &mut fx_add_verts, start,
                        p_world, m_dir, aa, [cam_forward, cam_right, cam_up],
                    );
                }
                ProjectileVisKind::Shell => {
                    // Ordinary bullet / cannon round: a crisp tapered direction-aligned tracer streak.
                    let len = if b.is_explosive { 0.48 } else { 0.36 };
                    let tail = p_world - m_dir * p_world.distance(start).min(len);
                    let tip = p_world + m_dir * 0.06;
                    push_tapered_streak(
                        &mut fx_add_verts,
                        tail,
                        tip,
                        cam_forward,
                        if b.is_explosive { 0.026 } else { 0.015 },
                        [b.color[0], b.color[1], b.color[2], 0.88],
                    );
                    if _eye.distance_squared(p_world) > 2.25 {
                        push_glow_disc(
                            &mut fx_add_verts,
                            p_world,
                            if b.is_explosive { 0.040 } else { 0.026 },
                            cam_right,
                            cam_up,
                            [1.0, 0.94, 0.72, 0.42],
                        );
                    }
                }
            }
        }

    }
    world_3d.vfx.combat_lights(&mut cam_uniform.combat, shadow_focus.0, &beam_fog_visible);
    // Match the fire event's exact source. A nearby soldier's tip is never
    // a proxy for an unrelated beam, especially in packed formations.
    let snap_structure_tip = |raw: Vec3, prism_only: bool, max_dist: f32| -> Option<Vec3> {
        structure_beam_tips
            .iter()
            .filter(|(_, _, is_prism)| !prism_only || *is_prism)
            .filter_map(|&(base, tip, _)| {
                let dx = base.x - raw.x;
                let dz = base.z - raw.z;
                let d2 = dx * dx + dz * dz;
                (d2 <= max_dist * max_dist).then_some((d2, tip))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, tip)| tip)
    };
    let snap_beam_origin = |coord| {
        if let Some(tip) = world_3d.vfx.beam_tip(coord) {
            return tip;
        }
        let raw = projectile_coord_to_world(coord);
        snap_structure_tip(raw, false, 1.25).unwrap_or(raw)
    };
    for (from_c, to_c, inner, outer, fade_t, width) in presentation.lasers.raw_beams() {
        let from = snap_beam_origin(from_c);
        let raw_to = projectile_coord_to_world(to_c);
        let to = if raw_to.y > sample_terrain_world_y(live_terrain, raw_to.x, raw_to.z) + 0.5 {
            snap_structure_tip(raw_to, true, 1.0).unwrap_or(raw_to)
        } else {
            raw_to
        };
        if !beam_fog_visible(from) && !beam_fog_visible(to) {
            continue;
        }
        let in_f = [
            f32::from(inner[0]) / 255.0,
            f32::from(inner[1]) / 255.0,
            f32::from(inner[2]) / 255.0,
            fade_t,
        ];
        if beam_fog_visible(from) && beam_fog_visible(to) {
            cam_uniform.combat.add(shadow_focus.0, from, to, [in_f[0],in_f[1],in_f[2]],
                (0.8 + width).min(1.4), 0.35 * fade_t * fade_t);
        }
        if let Some(out_rgb) = outer {
            let out_f = [
                f32::from(out_rgb[0]) / 255.0,
                f32::from(out_rgb[1]) / 255.0,
                f32::from(out_rgb[2]) / 255.0,
                fade_t * 0.65,
            ];
            push_beam_segment(&mut fx_add_verts, from, to, cam_forward, width.clamp(0.06, 0.14), out_f);
        }
        push_beam_segment(&mut fx_add_verts, from, to, cam_forward, (width * 0.38).clamp(0.022, 0.055), in_f);
        if fade_t > 0.25 {
            push_star_flare(
                &mut fx_add_verts,
                from,
                width.clamp(0.075, 0.16) * 1.55,
                cam_right,
                cam_up,
                [in_f[0], in_f[1], in_f[2], fade_t * 0.85],
                0.0,
            );
            push_star_flare(
                &mut fx_add_verts,
                to,
                width.clamp(0.075, 0.16) * 1.9,
                cam_right,
                cam_up,
                [in_f[0], in_f[1], in_f[2], fade_t * 0.90],
                0.35,
            );
        }
    }

    for (from_c, to_c, phase, decay, alt, colors) in presentation.electric_bolts.raw_bolts() {
        let from = snap_beam_origin(from_c);
        let to = projectile_coord_to_world(to_c);
        if !beam_fog_visible(from) && !beam_fog_visible(to) {
            continue;
        }
        let c_main = colors[0]
            .or(colors[1])
            .map(|c| [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0])
            .unwrap_or(if alt { [0.95, 0.35, 0.95] } else { [0.32, 0.78, 1.0] });
        let c_core = colors[2]
            .map(|c| [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0])
            .unwrap_or([0.92, 0.98, 1.0]);
        if beam_fog_visible(from) && beam_fog_visible(to) {
            let intensity = (decay as f32 / 65536.0).clamp(0.0,1.0);
            cam_uniform.combat.add(shadow_focus.0, from, to, c_main, 1.18, 0.42 * intensity);
        }
        push_electric_bolt_3d(&mut fx_add_verts, from, to, cam_forward, phase, decay, c_main, c_core);
    }

    for (from_c, to_c, color, progress, duration, _eruption) in presentation.radiation_beams.raw_beams() {
        let from = snap_beam_origin(from_c);
        let to = projectile_coord_to_world(to_c);
        if !beam_fog_visible(from) && !beam_fog_visible(to) {
            continue;
        }
        let alpha = (1.0 - progress as f32 / duration.max(1) as f32).clamp(0.1, 1.0);
        let rgb = [
            f32::from(color[0]) / 255.0,
            f32::from(color[1]) / 255.0,
            f32::from(color[2]) / 255.0,
        ];
        push_rad_beam_3d(&mut fx_add_verts, from, to, cam_forward, progress, rgb, alpha);
    }

    // The 2D LineTrail is already represented by the 3D flight history.
    world_3d.vfx.append_missile_trails(&mut fx_add_verts, cam_forward, &beam_fog_visible);

    world_3d.vfx.append_geometry_culled(
        cam_right,
        cam_up,
        Some(&view_planes),
        &mut fx_solid_verts,
        &mut fx_alpha_verts,
        &mut fx_add_verts,
    );

    // True 3D World-Space Battlefield Rain & Snow:
    // Straight world-space falling streaks/flakes distributed across the battlefield around `focus`
    // (NOT glued to the camera lens, NEVER curves into arcs at any camera angle, and naturally
    // occluded by 3D buildings, bridges, cliffs & ground!).
    if mc_enabled_f > 0.5
        && weather_intensity > 0.01
        && !matches!(weather_kind, crate::render::mc_shaderpack::McWeatherKind::Clear)
        && (theater - 4.0).abs() > 0.25
    {
        let is_snow_precip = weather_kind == crate::render::mc_shaderpack::McWeatherKind::Snow
            || (theater - 1.0).abs() < 0.25;
        let is_storm = weather_kind == crate::render::mc_shaderpack::McWeatherKind::Storm;
        let count: u32 = if is_snow_precip {
            (180.0 + 180.0 * weather_intensity).round() as u32
        } else {
            (if is_storm { 420.0 } else { 260.0 } * weather_intensity).round().max(80.0) as u32
        };
        let span = if cam_state.fps_active { 24.0_f32 } else { (cam_state.distance * 1.15).clamp(26.0, 56.0) };
        let ceiling = 14.0_f32;
        let base_gx = focus.x;
        let base_gz = focus.z;
        let t_w = now_secs as f32;
        let wind_x = if is_storm { 2.6_f32 } else if is_snow_precip { 0.7_f32 } else { 1.1_f32 };
        let wind_z = if is_storm { 1.3_f32 } else if is_snow_precip { 0.35_f32 } else { 0.55_f32 };
        let hash_u = |n: u32| -> f32 {
            let mut h = n.wrapping_mul(747796405).wrapping_add(2891336453);
            h = ((h >> ((h >> 28).wrapping_add(4))) ^ h).wrapping_mul(277803737);
            ((h ^ (h >> 22)) & 0x00ff_ffff) as f32 / 16_777_215.0
        };
        let daylight = cel.daylight;
        let drop_rgb = if is_snow_precip {
            let c = 0.58 + 0.40 * daylight;
            [c * 0.94, c * 0.97, c.min(1.0)]
        } else {
            let c = 0.34 + 0.46 * daylight + 0.25 * lightning_flash;
            [c * 0.86, c * 0.93, c.min(1.0)]
        };
        let alpha = if is_snow_precip { 0.68 } else if is_storm { 0.30 } else { 0.22 };
        for i in 0..count {
            let seed = i.wrapping_mul(1664525).wrapping_add(1013904223);
            let rx = (hash_u(seed) - 0.5) * span;
            let rz = (hash_u(seed.wrapping_add(1)) - 0.5) * span;
            let phase = hash_u(seed.wrapping_add(2));
            let speed = if is_snow_precip {
                1.8 + 1.2 * hash_u(seed.wrapping_add(3))
            } else {
                (if is_storm { 22.0 } else { 16.0 }) + 6.0 * hash_u(seed.wrapping_add(3))
            };
            let fall = (phase * ceiling + t_w * speed).rem_euclid(ceiling);
            let frac = fall / ceiling;
            let wx = base_gx + rx + wind_x * (frac - 0.5) * if is_snow_precip { 2.8 } else { 1.4 }
                + if is_snow_precip { (t_w * 1.4 + phase * 18.0).sin() * 0.45 } else { 0.0 };
            let wz = base_gz + rz + wind_z * (frac - 0.5) * if is_snow_precip { 2.8 } else { 1.4 }
                + if is_snow_precip { (t_w * 1.1 + phase * 13.0).cos() * 0.45 } else { 0.0 };
            let gy = sample_terrain_world_y(live_terrain, wx, wz);
            let wy = gy + (1.0 - frac) * ceiling;
            if wy < gy + 0.06 {
                continue;
            }
            if is_snow_precip {
                let sz = 0.045 + 0.03 * hash_u(seed.wrapping_add(4));
                crate::render::world_3d_fx::push_glow_disc(
                    &mut fx_add_verts,
                    Vec3::new(wx, wy, wz),
                    sz,
                    cam_right,
                    cam_up,
                    [drop_rgb[0], drop_rgb[1], drop_rgb[2], alpha * (1.0 - (frac - 0.5).abs() * 0.6)],
                );
            } else {
                let tail_len = if is_storm { 1.25 } else { 0.88 };
                let dir = Vec3::new(-wind_x * 0.10, -1.0, -wind_z * 0.10).normalize_or(Vec3::NEG_Y);
                let head = Vec3::new(wx, wy, wz);
                let tail = head - dir * tail_len;
                push_tapered_streak(
                    &mut fx_add_verts,
                    tail,
                    head,
                    cam_forward,
                    0.015,
                    [drop_rgb[0], drop_rgb[1], drop_rgb[2], alpha * (1.0 - frac * 0.25)],
                );
            }
        }
    }

    // Gather 3D SHP/Atlas billboards in deterministic stage order:
    //   0: ground overlays (flat ore, gems, rails, low bridges)
    //   1: high bridges
    //   2: overlay walls
    //   3: static trees (no shadows)
    //   4: building bases (no shadows)
    //   5: active building overlays/anims, infantry, units, particles, air (no shadows)
    let sprite_atlas = presentation.sprite_atlas.as_ref();
    let overlay_atlas = presentation.overlay_atlas.as_ref();
    let bridge_atlas = presentation.bridge_atlas.as_ref();
    let overlay_registry = rules.map(|r| r.overlay_registry());
    let live_overlay_grid = sim_pres.and_then(|rt| rt.simulation.overlay_grid());

    let t_before_bridges = Instant::now();
    let mut ground_overlay_billboards: Vec<BillboardInstanceGpu> = Vec::new();
    let mut bridge_deck_billboards: Vec<BillboardInstanceGpu> = Vec::new();
    let mut wall_billboards: Vec<BillboardInstanceGpu> = Vec::new();
    use super::view_3d_bridges::{deck_spans_for_cells, fallback_billboard, is_bridge_overlay};
    if let (Some(terrain), Some(overlays)) = (live_terrain, live_overlay_grid) {
        let visible = |rx, ry| {
            !fog_enabled
                || fog_viewer_id.is_none_or(|viewer| {
                    sim_pres.is_some_and(|rt| {
                        let fog = rt.simulation.fog();
                        fog.is_cell_revealed(viewer, rx, ry)
                            && !fog.is_cell_gap_covered(viewer, rx, ry)
                    })
                })
        };
        let bridge_cells: Vec<(u16, u16)> = world_3d
            .cached_bridge_cells(terrain, overlays, |id| {
                is_bridge_overlay(id, presentation.overlay_names.get(&id).map(String::as_str))
            })
            .to_vec();
        let mut modeled = HashSet::new();
        for span in deck_spans_for_cells(terrain, overlays, &presentation.overlay_names, &bridge_cells) {
            let ((x0, x1), (y0, y1)) = span.cell_bounds();
            if !(y0..=y1).any(|ry| (x0..=x1).any(|rx| visible(rx, ry))) {
                continue;
            }
            if emit_smoke_tick {
                for edge in span.break_edges(terrain).into_iter().flatten() {
                    if in_view(edge, 3.0) && _eye.distance_squared(edge) <= 68.0 * 68.0 {
                        world_3d.vfx.spawn_damage_smoke(edge, true, 0.9);
                    }
                }
            }
            let panels = span.sections().map(|(section, pier)| {
                let (panel, texture, model) = section.native_panel(
                    pier, terrain, overlays, &presentation.overlay_names, bridge_atlas, overlay_atlas,
                )?;
                Some((section, panel, texture, model))
            }).collect::<Option<Vec<_>>>();
            if let Some(panels) = panels {
                for (section, panel, texture, model) in panels {
                    let ((xa, xb), (za, zb)) = section.cell_bounds();
                    if !(za..=zb).any(|z| (xa..=xb).any(|x| visible(x, z))) { continue; }
                    let key = world_3d.bridge_panel(device, texture, panel);
                    let center = (xa + (xb - xa).div_ceil(2), za + (zb - za).div_ceil(2));
                    let tint = if section.raised() {
                        lighting_grid.bridge_body_tint_at(center)
                    } else {
                        lighting_grid.terrain_tile_tint_at(center)
                    };
                    mesh_draws.push((key, MeshInstanceGpu {
                        model: model.to_cols_array_2d(),
                        tint_alpha: [tint[0], tint[1], tint[2], 1.0],
                        house_rgb: panel.material(),
                    }));
                    modeled.extend((za..=zb).flat_map(|z| (xa..=xb).map(move |x| (x, z))));
                }
                continue;
            }
            // Nonstandard or missing SHP canvases keep the supplied GLB fallback ONLY for
            // genuine multi-cell raised bridges (never hallucinate a 3D GLB bridge on random
            // land/water cells when a low-bridge sprite is missing or nonstandard!).
            if !span.raised() || !span.is_multi_cell() {
                continue;
            }
            let (intact, damaged) = span.asset_keys();
            let Some((key, model)) = damaged.into_iter().chain([intact]).find_map(|key| {
                world_3d.custom_glb_max_y(device, queue, batch_renderer, key)?;
                let bounds = world_3d.custom_glb_local_bounds(key)?;
                span.model(bounds).map(|model| (key, model))
            }) else {
                continue;
            };
            let tint = if span.raised() {
                lighting_grid.bridge_body_tint_at((x0, y0))
            } else {
                lighting_grid.terrain_tile_tint_at((x0, y0))
            };
            mesh_draws.push((
                key.to_string(),
                MeshInstanceGpu {
                    model: model.to_cols_array_2d(),
                    tint_alpha: [tint[0], tint[1], tint[2], 1.0],
                    house_rgb: [0.0; 4],
                },
            ));
            modeled.extend(
                (y0..=y1).flat_map(|ry| (x0..=x1).map(move |rx| (rx, ry))),
            );
        }

        // A missing model falls back to the live overlay's art, independently
        // of the camera used to gather the 2D terrain pass.
        for &(rx, ry) in &bridge_cells {
            let Some(cell) = terrain.cell(rx, ry) else { continue };
            let overlay = overlays.cell(rx, ry);
            let Some(id) = overlay.overlay_id else { continue };
            let Some(name) = presentation.overlay_names.get(&id) else { continue };
            if !is_bridge_overlay(id, Some(name)) || !visible(rx, ry) {
                continue;
            }
            let raised = crate::render::bridge_atlas::is_high_bridge_body_identity(id, name);
            if raised && cell.bridge_flags() & crate::map::bridge_facts::BRIDGE_FLAG_ANCHOR_SELF == 0 {
                continue;
            }
            if modeled.contains(&(rx, ry)) && (raised || cell.slope_type == 0) {
                continue;
            }
            let state = overlay.overlay_data;
            let ground_y = f32::from(cell.level as i8) * ELEVATION_TO_WORLD;
            if raised {
                let frame = crate::app::presentation::instances::bridges::compute_bridge_body_shp_frame(
                    state, rx, ry,
                );
                if let Some(art) = bridge_atlas.and_then(|atlas| atlas.body_entry(name, u16::from(frame))) {
                    bridge_deck_billboards.push(fallback_billboard(
                        cell, id, state, art, 4.0, ground_y,
                        lighting_grid.bridge_body_tint_at((rx, ry)),
                    ));
                }
            } else if let Some(art) = overlay_atlas.and_then(|atlas| {
                let key = |frame| crate::render::overlay_atlas::OverlaySpriteKey { name: name.clone(), frame };
                atlas.get(&key(i32::from(state))).or_else(|| atlas.get(&key(0)))
            }) {
                ground_overlay_billboards.push(fallback_billboard(
                    cell, id, state, art, 0.0, ground_y,
                    lighting_grid.terrain_tile_tint_at((rx, ry)),
                ));
            }
        }
    }
    let t_after_bridges = Instant::now();

    // Populate remaining overlays (ore, gems, rails, walls) from CellBodyDraw sweep
    for (idx, (&draw, inst)) in data
        .cell_body_draws
        .iter()
        .zip(presentation.cached_cell_body_instances.iter())
        .enumerate()
    {
        if (inst.draw_state.fx_flags & FX_SHADOW) != 0 || inst.alpha <= 0.02 {
            continue;
        }
        if inst.size[0] <= 0.5 || inst.size[1] <= 0.5 {
            continue;
        }
        let Some(&(rx, ry)) = presentation.cached_cell_body_cells.get(idx) else {
            continue;
        };
        if fog_enabled
            && matches!(draw.atlas, CellBodyAtlas::Bridge | CellBodyAtlas::Overlay)
            && fog_viewer_id.is_some_and(|viewer| {
                sim_pres.is_some_and(|rt| {
                    let fog = rt.simulation.fog();
                    !fog.is_cell_revealed(viewer, rx, ry)
                        || fog.is_cell_gap_covered(viewer, rx, ry)
                })
            })
        {
            continue;
        }
        let cell_level = live_terrain
            .and_then(|rt| rt.cell(rx, ry))
            .map_or(0, |c| c.level);
        if !in_view(
            Vec3::new(
                rx as f32 + 0.5,
                f32::from(cell_level as i8) * ELEVATION_TO_WORLD,
                ry as f32 + 0.5,
            ),
            2.5,
        ) {
            continue;
        }
        let (sx, sy) = crate::map::terrain::iso_to_screen(rx, ry, cell_level);
        let cell_ground_cx = sx + crate::map::terrain::TILE_WIDTH * 0.5;
        let cell_ground_cy = sy + crate::map::terrain::TILE_HEIGHT * 0.5;
        let fx_alpha = inst.draw_state.fx_params[0].clamp(0.0, 1.0);
        let tint_alpha = [
            inst.tint[0],
            inst.tint[1],
            inst.tint[2],
            inst.alpha * fx_alpha.max(0.01),
        ];

        match draw.atlas {
            CellBodyAtlas::Bridge => {}
            CellBodyAtlas::Overlay => {
                let overlay = live_overlay_grid.map(|grid| grid.cell(rx, ry));
                let overlay_id = overlay.and_then(|cell| cell.overlay_id);
                let flags = overlay_id.and_then(|id| overlay_registry.and_then(|reg| reg.flags(id)));
                let is_wall = flags.is_some_and(|f| f.wall);
                let is_tiberium = flags.is_some_and(|f| f.tiberium);
                let is_crate = flags.is_some_and(|f| f.crate_type);
                let is_rock_overlay = flags.is_some_and(|f| f.is_a_rock);
                let overlay_name = overlay_id.and_then(|id| {
                    overlay_registry
                        .and_then(|registry| registry.name(id))
                        .or_else(|| presentation.overlay_names.get(&id).map(String::as_str))
                });
                if overlay_id.is_some_and(|id| is_bridge_overlay(id, overlay_name)) {
                    continue;
                }
                let ground_y =
                    sample_terrain_world_y(live_terrain, rx as f32 + 0.5, ry as f32 + 0.5);

                let wall_frame = overlay.map_or(0, |cell| cell.overlay_data);
                let connections = wall_frame & 0x0f;
                if let Some(style) = overlay_name.and_then(field_wall) {
                    let center = Vec3::new(rx as f32 + 0.5, ground_y, ry as f32 + 0.5);
                    let has_kremlin_post = style == FieldWall::Kremlin
                        && push_kremlin_post_3d(world_3d, device, &mut voxel_draws, center, tint_alpha);
                    push_field_wall_geometry(
                        &mut fx_solid_verts,
                        center,
                        connections,
                        wall_frame >> 4 != 0,
                        style,
                        tint_alpha,
                        has_kremlin_post,
                    );
                    continue;
                }
                if is_wall {
                    let prefix = overlay_name.and_then(wall_model_prefix);
                    let sn = connections & 0x01 != 0;
                    let ep = connections & 0x02 != 0;
                    let sp = connections & 0x04 != 0;
                    let en = connections & 0x08 != 0;
                    let gawall_vxl_drawn = if prefix == Some("WALL_GA")
                        && let Some((limbs, _model_h, _)) =
                            world_3d.custom_vxl_limbs_at_frame_async(device, "GAWALL", 0)
                        && limbs.len() >= 3
                    {
                        let wall_anchor = Mat4::from_translation(Vec3::new(
                            rx as f32 + 0.5,
                            ground_y,
                            ry as f32 + 0.5,
                        )) * basis;
                        let mut push_wall_vxl = |limb_idx: usize, rot_z_rad: f32| {
                            let xf = wall_anchor * Mat4::from_rotation_z(rot_z_rad) * limbs[limb_idx];
                            voxel_draws.push((
                                VoxelMeshKey::new("GAWALL", 0, 0, limb_idx),
                                VoxelInstanceGpu {
                                    model: xf.to_cols_array_2d(),
                                    tint_alpha,
                                    remap_and_pal: [0, 0],
                                    slice_params: [1.0, 0.0, 1.0, 0.0],
                                },
                            ));
                        };
                        if ep && en && !sp && !sn {
                            push_wall_vxl(2, 0.0);
                        } else if sp && sn && !ep && !en {
                            push_wall_vxl(2, std::f32::consts::FRAC_PI_2);
                        } else {
                            push_wall_vxl(0, 0.0);
                            if ep {
                                push_wall_vxl(1, 0.0);
                            }
                            if en {
                                push_wall_vxl(1, std::f32::consts::PI);
                            }
                            if sn {
                                push_wall_vxl(1, std::f32::consts::FRAC_PI_2);
                            }
                            if sp {
                                push_wall_vxl(1, -std::f32::consts::FRAC_PI_2);
                            }
                        }
                        true
                    } else {
                        false
                    };
                    if gawall_vxl_drawn {
                        // Rendered by modular GAWALL VXL limbs.
                    } else {
                        let wall_model = Mat4::from_translation(Vec3::new(
                            rx as f32 + 0.5,
                            ground_y,
                            ry as f32 + 0.5,
                        ));
                        let wall_tint = tint_alpha;
                        if prefix.is_none()
                            && let Some(name) = overlay_name
                        {
                            let key = name.to_ascii_uppercase();
                            if world_3d.custom_glb_max_y(device, queue, batch_renderer, &key).is_some() {
                                mesh_draws.push((
                                    key,
                                    MeshInstanceGpu {
                                        model: wall_model.to_cols_array_2d(),
                                        tint_alpha: wall_tint,
                                        house_rgb: [0.0; 4],
                                    },
                                ));
                                continue;
                            }
                        }
                        let mut try_wall_part = |part: &str| -> bool {
                            let Some(prefix) = prefix else { return false };
                            let key = format!("{prefix}_{part}");
                            if world_3d
                                .custom_glb_max_y(device, queue, batch_renderer, &key)
                                .is_some()
                            {
                                mesh_draws.push((
                                    key,
                                    MeshInstanceGpu {
                                        model: wall_model.to_cols_array_2d(),
                                        tint_alpha: wall_tint,
                                        house_rgb: [0.0; 4],
                                    },
                                ));
                                true
                            } else {
                                false
                            }
                        };
                        let straight_loaded = if ep && en && !sp && !sn {
                            try_wall_part("STRAIGHT_EW")
                        } else if sp && sn && !ep && !en {
                            try_wall_part("STRAIGHT_NS")
                        } else {
                            false
                        };
                        if straight_loaded {
                            // Native straight wall stretch without corner post.
                        } else if try_wall_part("POST") {
                            if ep {
                                let _ = try_wall_part("EP");
                            }
                            if en {
                                let _ = try_wall_part("EN");
                            }
                            if sp {
                                let _ = try_wall_part("SP");
                            }
                            if sn {
                                let _ = try_wall_part("SN");
                            }
                        } else {
                            wall_billboards.push(BillboardInstanceGpu {
                                anchor_world: [rx as f32 + 0.5, ground_y, ry as f32 + 0.5],
                                size_world: [
                                    inst.size[0] * VXL_TO_WORLD_SCALE,
                                    inst.size[1] * (VXL_TO_WORLD_SCALE / 0.866_025_4),
                                ],
                                uv_origin: inst.uv_origin,
                                uv_size: inst.uv_size,
                                tint_alpha,
                                source_palette: inst.source_palette,
                                tilt_up_blend: 0.24,
                            });
                        }
                    }
                } else {
                    let mut rendered_3d_resource = false;
                    if is_crate
                        || overlay_name.is_some_and(|n| {
                            let u = n.to_ascii_uppercase();
                            u == "CRATE" || u == "WCRATE"
                        })
                    {
                        let is_water_crate = overlay_name
                            .is_some_and(|n| n.to_ascii_uppercase().contains("WCRATE"))
                            || live_terrain.and_then(|t| t.cell(rx, ry)).is_some_and(|c| {
                                c.land_type == crate::rules::terrain_rules::LandType::Water as u8
                            });
                        let key = if is_water_crate { "WCRATE" } else { "CRATE" };
                        if world_3d
                            .custom_glb_max_y(device, queue, batch_renderer, key)
                            .is_some()
                        {
                            let yaw = ((rx as u32)
                                .wrapping_mul(53)
                                .wrapping_add((ry as u32).wrapping_mul(97))
                                % 4) as f32
                                * std::f32::consts::FRAC_PI_2;
                            let bob_y = if is_water_crate {
                                ((now_secs as f32 * 2.1) + (rx as f32 * 0.7 + ry as f32 * 0.9))
                                    .sin()
                                    * 0.015
                            } else {
                                0.0
                            };
                            let model = Mat4::from_translation(Vec3::new(
                                rx as f32 + 0.5,
                                ground_y + bob_y,
                                ry as f32 + 0.5,
                            )) * Mat4::from_rotation_y(yaw);
                            mesh_draws.push((
                                key.to_string(),
                                MeshInstanceGpu {
                                    model: model.to_cols_array_2d(),
                                    tint_alpha,
                                    house_rgb: [0.0; 4],
                                },
                            ));
                            rendered_3d_resource = true;
                        }
                    } else if is_rock_overlay {
                        // Collision-blocking RA2 Overlay rocks (`IsARock=yes`, e.g. ROCK01..ROCK07):
                        // render sculpted 3D faceted boulders matching collision 1-to-1 with real shadows & SSAO!
                        let hash = (rx as u32)
                            .wrapping_mul(89)
                            .wrapping_add((ry as u32).wrapping_mul(149))
                            .wrapping_add(u32::from(overlay_id.unwrap_or(0)) * 31)
                            .wrapping_add(u32::from(wall_frame) * 17);
                        let variant = (hash % 4) as u8;
                        let key = world_3d.procedural_boulder_mesh(
                            device,
                            queue,
                            batch_renderer,
                            variant,
                            &presentation.theater_name,
                        );
                        let yaw = (hash % 360) as f32 * (std::f32::consts::TAU / 360.0);
                        let sx = 0.84 + ((hash >> 3) % 30) as f32 * 0.01;
                        let sy = 0.80 + ((hash >> 7) % 38) as f32 * 0.01;
                        let sz = 0.84 + ((hash >> 11) % 30) as f32 * 0.01;
                        let model = Mat4::from_translation(Vec3::new(
                            rx as f32 + 0.5,
                            ground_y,
                            ry as f32 + 0.5,
                        )) * Mat4::from_rotation_y(yaw)
                            * Mat4::from_scale(Vec3::new(sx, sy, sz));
                        mesh_draws.push((
                            key,
                            MeshInstanceGpu {
                                model: model.to_cols_array_2d(),
                                tint_alpha,
                                house_rgb: [0.0; 4],
                            },
                        ));
                        rendered_3d_resource = true;
                    } else if is_tiberium {
                        if !in_view(Vec3::new(rx as f32 + 0.5, ground_y, ry as f32 + 0.5), 1.5) {
                            rendered_3d_resource = true;
                        } else {
                            let is_gem = overlay_name
                                .is_some_and(|n| n.to_ascii_uppercase().contains("GEM"));
                            let prefix = if is_gem { "GEM" } else { "ORE" };
                            let variant = ((rx as usize).wrapping_mul(31) + (ry as usize).wrapping_mul(17)) % 3;
                            let key = format!("{prefix}_{variant}");
                            // Collection minerals use the overlay art index and twelve growth levels.
                            // TIB2_01 and related aliases use the same image as TIB01.
                            let model_key = overlay_name.and_then(|name| {
                                let upper = name.to_ascii_uppercase();
                                let family = if is_gem { "GEM" } else { "TIB" };
                                let suffix = upper.strip_prefix(family)?;
                                let id = suffix.rsplit('_').next()?.parse::<u8>().ok()?;
                                if !(1..=if is_gem { 12 } else { 20 }).contains(&id) {
                                    return None;
                                }
                                let amount = live_overlay_grid
                                    .map_or(4, |g| g.cell(rx, ry).overlay_data)
                                    .min(11) + 1;
                                let snow = if is_snow_theater { "_SNO" } else { "" };
                                Some(format!("{family}{id:02}_{amount:02}{snow}"))
                            });
                            if let Some(vxl_id) = model_key
                                && let Some((limbs, _, _)) =
                                    world_3d.custom_vxl_limbs_at_frame_async(device, &vxl_id, 0)
                            {
                                let anchor = Mat4::from_translation(Vec3::new(
                                    rx as f32 + 0.5, ground_y + 0.012, ry as f32 + 0.5,
                                )) * basis * Mat4::from_scale(Vec3::splat(42.4264 / 68.0));
                                for (limb_idx, local) in limbs.into_iter().enumerate() {
                                    voxel_draws.push((
                                        VoxelMeshKey::new(&vxl_id, 0, 0, limb_idx),
                                        VoxelInstanceGpu {
                                            model: (anchor * local).to_cols_array_2d(),
                                            tint_alpha,
                                            remap_and_pal: [0, 0],
                                            slice_params: [1.0, 0.0, 1.0, 0.0],
                                        },
                                    ));
                                }
                                rendered_3d_resource = true;
                            } else if world_3d
                                .custom_glb_max_y(device, queue, batch_renderer, &key)
                                .is_some()
                            {
                                let growth = live_overlay_grid
                                    .map_or(4, |g| g.cell(rx, ry).overlay_data)
                                    .min(11) as f32;
                                let scale = 0.72 + (growth / 11.0) * 0.42;
                                let yaw = ((rx as u32)
                                    .wrapping_mul(73)
                                    .wrapping_add((ry as u32).wrapping_mul(37))
                                    % 360) as f32
                                    * (std::f32::consts::TAU / 360.0);
                                let model = Mat4::from_translation(Vec3::new(
                                    rx as f32 + 0.5,
                                    ground_y,
                                    ry as f32 + 0.5,
                                )) * Mat4::from_rotation_y(yaw)
                                    * Mat4::from_scale(Vec3::new(scale * 1.12, scale, scale * 1.12));
                                mesh_draws.push((
                                    key,
                                    MeshInstanceGpu {
                                        model: model.to_cols_array_2d(),
                                        tint_alpha,
                                        house_rgb: [0.0; 4],
                                    },
                                ));
                                rendered_3d_resource = true;
                            }
                        }
                    }
                    if !rendered_3d_resource {
                        let dpx = (inst.position[0] + inst.size[0] * 0.5) - cell_ground_cx;
                        let dpy = (inst.position[1] + inst.size[1]) - cell_ground_cy;
                        let dx_cell = 0.5 * (dpx / 30.0 + dpy / 15.0);
                        let dz_cell = 0.5 * (dpy / 15.0 - dpx / 30.0);
                        ground_overlay_billboards.push(BillboardInstanceGpu {
                            anchor_world: [
                                rx as f32 + 0.5 + dx_cell,
                                ground_y + 0.03,
                                ry as f32 + 0.5 + dz_cell,
                            ],
                            size_world: [
                                inst.size[0] * VXL_TO_WORLD_SCALE,
                                inst.size[1] * (2.0 * VXL_TO_WORLD_SCALE),
                            ],
                            uv_origin: inst.uv_origin,
                            uv_size: inst.uv_size,
                            tint_alpha,
                            source_palette: inst.source_palette,
                            tilt_up_blend: -1.0,
                        });
                    }
                }
            }
        }
    }

    // Emit 3D ground crater/scorch smudges from `SmudgeGrid` + `OverlayAtlas` onto terrain.
    if let (Some(rt), Some(atlas), Some(terrain), Some(r)) = (
        sim_pres,
        overlay_atlas,
        live_terrain,
        rules,
    ) && let Some(smudge_grid) = rt.simulation.smudge_grid()
    {
        let sim = &rt.simulation;
        let viewer_id = local_owner_name
            .as_deref()
            .and_then(|name| sim.interner().get(name));
        let fog_of_war = sim.session().game_options().fog_of_war;
        let lighting_grid = presentation.lighting.grid();
        for (rx, ry, cell) in smudge_grid.iter_occupied() {
            let Some(type_id) = cell.type_id else {
                continue;
            };
            let Some(def) = r.smudge_types.get(type_id) else {
                continue;
            };
            let collapsed = crate::render::smudge::can_collapse_footprint(def);
            if collapsed && cell.frame_offset != 0 {
                continue;
            }
            if fog_enabled
                && viewer_id.is_some_and(|v| {
                    !crate::app::presentation::instances::cell_shows_objects(
                        v,
                        sim.fog(),
                        rx,
                        ry,
                        fog_of_war,
                    )
                })
            {
                continue;
            }
            let Some(entry) = atlas.get(&crate::render::overlay_atlas::smudge_key(&def.name)) else {
                continue;
            };
            let Some(terrain_cell) = terrain.cell(rx, ry) else {
                continue;
            };
            let Some([offset_x, offset_y]) =
                crate::render::smudge::decoded_pixel_offset(def, cell.frame_offset)
            else {
                continue;
            };
            let (sx, sy) = crate::map::terrain::iso_to_screen(rx, ry, terrain_cell.level);
            let draw_x =
                sx + crate::map::terrain::TILE_WIDTH * 0.5 + offset_x as f32 + entry.offset_x;
            let draw_y = sy + offset_y as f32 + entry.offset_y;
            let cell_ground_cx = sx + crate::map::terrain::TILE_WIDTH * 0.5;
            let cell_ground_cy = sy + crate::map::terrain::TILE_HEIGHT * 0.5;
            let dpx = (draw_x + entry.pixel_size[0] * 0.5) - cell_ground_cx;
            let dpy = (draw_y + entry.pixel_size[1]) - cell_ground_cy;
            let dx_cell = 0.5 * (dpx / 30.0 + dpy / 15.0);
            let dz_cell = 0.5 * (dpy / 15.0 - dpx / 30.0);
            let wx = rx as f32 + 0.5 + dx_cell;
            let wz = ry as f32 + 0.5 + dz_cell;
            let ground_y = sample_terrain_world_y(Some(terrain), wx, wz);
            let light = lighting_grid.tint_or_default((rx, ry));
            ground_overlay_billboards.push(BillboardInstanceGpu {
                anchor_world: [wx, ground_y + 0.018, wz],
                size_world: [
                    entry.pixel_size[0] * VXL_TO_WORLD_SCALE,
                    entry.pixel_size[1] * (2.0 * VXL_TO_WORLD_SCALE),
                ],
                uv_origin: entry.uv_origin,
                uv_size: entry.uv_size,
                tint_alpha: [light[0], light[1], light[2], 1.0],
                source_palette: 0,
                tilt_up_blend: -1.0,
            });
        }
    }

    let cam_fwd = cam_state.flat_forward();
    let cam_right_xz = cam_state.flat_right();
    if !rts_enemy_hit_popups.is_empty() && state.match_state.input.camera_3d.damage_popups_enabled {
        let cam = &mut state.match_state.input.camera_3d;
        for (pos, dmg, killed) in rts_enemy_hit_popups {
            cam.fps_damage_popups.push((pos, dmg, killed, now_secs));
        }
        if cam.fps_damage_popups.len() > 48 {
            let excess = cam.fps_damage_popups.len() - 48;
            cam.fps_damage_popups.drain(0..excess);
        }
    }

    let t_before_billboards = Instant::now();
    // Spatial hash grids eliminate O(billboards * entities) scans on 8-AI large maps.
    const SCREEN_BUCKET_PX: f32 = 128.0;
    const STRUCT_BUCKET_CELLS: f32 = 4.0;
    let mut anchor_buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    let mut replaced_struct_buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (idx, a) in shp_anchors.iter().enumerate() {
        let mut insert_screen_rect = |pt: [f32; 2]| {
            let bx0 = ((pt[0] - a.half_w_px) / SCREEN_BUCKET_PX).floor() as i32;
            let bx1 = ((pt[0] + a.half_w_px) / SCREEN_BUCKET_PX).floor() as i32;
            let by0 = ((pt[1] - a.half_h_up_px) / SCREEN_BUCKET_PX).floor() as i32;
            let by1 = ((pt[1] + a.half_h_down_px) / SCREEN_BUCKET_PX).floor() as i32;
            for by in by0..=by1 {
                for bx in bx0..=bx1 {
                    let list = anchor_buckets.entry((bx, by)).or_default();
                    if list.last().copied() != Some(idx) {
                        list.push(idx);
                    }
                }
            }
        };
        insert_screen_rect(a.iso_screen);
        if (a.pose_screen[0] - a.iso_screen[0]).abs() > 0.5
            || (a.pose_screen[1] - a.iso_screen[1]).abs() > 0.5
        {
            insert_screen_rect(a.pose_screen);
        }
        if a.replaced_by_vxl && a.is_structure {
            let wx0 = ((a.foot_min_xz[0] - 0.55) / STRUCT_BUCKET_CELLS).floor() as i32;
            let wx1 = ((a.foot_max_xz[0] + 0.55) / STRUCT_BUCKET_CELLS).floor() as i32;
            let wz0 = ((a.foot_min_xz[1] - 0.55) / STRUCT_BUCKET_CELLS).floor() as i32;
            let wz1 = ((a.foot_max_xz[1] + 0.55) / STRUCT_BUCKET_CELLS).floor() as i32;
            for wz in wz0..=wz1 {
                for wx in wx0..=wx1 {
                    replaced_struct_buckets.entry((wx, wz)).or_default().push(idx);
                }
            }
        }
    }
    let mut replaced_anim_buckets: HashMap<(i32, i32), Vec<[f32; 2]>> = HashMap::new();
    for &[ax, ay] in &replaced_building_anim_screens {
        let bx0 = ((ax - 105.0) / SCREEN_BUCKET_PX).floor() as i32;
        let bx1 = ((ax + 105.0) / SCREEN_BUCKET_PX).floor() as i32;
        let by0 = ((ay - 160.0) / SCREEN_BUCKET_PX).floor() as i32;
        let by1 = ((ay + 120.0) / SCREEN_BUCKET_PX).floor() as i32;
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                replaced_anim_buckets.entry((bx, by)).or_default().push([ax, ay]);
            }
        }
    }

    fn find_parent_anchor(
        anchors: &[ShpParentAnchor],
        anchor_buckets: &HashMap<(i32, i32), Vec<usize>>,
        spr_cx: f32,
        spr_cy: f32,
    ) -> Option<usize> {
        let bx = (spr_cx / SCREEN_BUCKET_PX).floor() as i32;
        let by = (spr_cy / SCREEN_BUCKET_PX).floor() as i32;
        let candidates = anchor_buckets.get(&(bx, by))?;
        let mut best: Option<(f32, usize)> = None;
        for &idx in candidates {
            let a = &anchors[idx];
            for pt in [a.iso_screen, a.pose_screen] {
                let dx = (spr_cx - pt[0]).abs();
                let dy = spr_cy - pt[1];
                // Large 4x4 Shipyards and tall towers (Prism, Radar, Weather Control) project
                // base/water/active anims further horizontally & vertically than small 1x1 buildings.
                if dx <= a.half_w_px && (-a.half_h_up_px..=a.half_h_down_px).contains(&dy) {
                    let score = dx * dx + (dy * 0.55) * (dy * 0.55);
                    if best.is_none_or(|(b, _)| score < b) {
                        best = Some((score, idx));
                    }
                }
            }
        }
        best.map(|(_, idx)| idx)
    }

    #[derive(Default)]
    struct StageBillboards {
        overlay_sprites: Vec<BillboardInstanceGpu>,
        shp_pages: HashMap<usize, Vec<BillboardInstanceGpu>>,
    }
    let mut stage_trees = StageBillboards::default();
    let mut stage_bases = StageBillboards::default();
    let mut stage_runs = StageBillboards::default();
    // Airborne jumpjet infantry drawn as SHP (no 3D pose) have no voxel AABB
    // to report, so the sim falls back to a box anchored at the flight row
    // while the billboard canvas sits far lower. Record the visible trooper's
    // world silhouette here; the largest sprite per unit is its body (flash
    // and overlay sprites are smaller and must not inflate the hitbox).
    let mut shp_air_jumpjet_bounds: HashMap<u64, (f32, Vec3, Vec3, Vec3, Vec3)> = HashMap::new();

    let mut push_object_billboard = |target: ObjectTexture,
                                 layer_idx: usize,
                                 sub_depth_bias: f32,
                                 record_height: bool,
                                 owner_id: Option<u64>,
                                 inst: &SpriteInstance,
                                 tilt_blend: f32,
                                 is_tall: bool,
                                 anchors: &mut [ShpParentAnchor],
                                 stage: &mut StageBillboards| {
        if (inst.draw_state.fx_flags & FX_SHADOW) != 0 || inst.alpha <= 0.02 {
            return;
        }
        if inst.size[0] <= 0.5 || inst.size[1] <= 0.5 {
            return;
        }
        if !world_billboard_allowed(target, owner_id, &replaced_terrain_ids) {
            return;
        }
        let page_opt = if let ObjectTexture::ShpPage(page) = target { Some(page) } else { None };
        if owner_id.is_some_and(|oid| {
            replaced_entity_ids.contains(&oid) || hidden_3d_effect_ids.contains(&oid)
        }) {
            return;
        }
        // Project the original animated WAKE1 frame onto the sea, centred on
        // the historical position. Do not attach it to the nearest moving model.
        if let Some(&p) = owner_id.and_then(|id| wake_sprites.get(&id))
            && let Some(page) = page_opt
        {
            let height = inst.size[1] * (2.0 * VXL_TO_WORLD_SCALE);
            let anchor = p + Vec3::new(1.0,0.0,1.0) * (0.35355338 * height);
            stage.shp_pages.entry(page).or_default().push(BillboardInstanceGpu {
                anchor_world: anchor.to_array(),
                size_world: [inst.size[0] * VXL_TO_WORLD_SCALE, height],
                uv_origin: inst.uv_origin, uv_size: inst.uv_size,
                source_palette: inst.source_palette,
                tint_alpha: [inst.tint[0],inst.tint[1],inst.tint[2],inst.alpha * 0.86],
                tilt_up_blend: -1.0,
            });
            return;
        }
        let exact_effect_pos = owner_id.and_then(|oid| effect_world_positions.get(&oid).copied());

        let fx_alpha = inst.draw_state.fx_params[0].clamp(0.0, 1.0);
        let spr_cx = inst.position[0] + inst.size[0] * 0.5;
        let spr_cy = inst.position[1] + inst.size[1] * 0.72;
        // Hide 2D SHP billboard of the possessed 1P FPS unit (across ALL layers & angles),
        // disguised Mirage tree sprite, or airborne VXL infantry
        if !matches!(target, ObjectTexture::TerrainShp(_))
            && (fps_self_hidden_screens
                .iter()
                .any(|&[ax, ay]| (spr_cx - ax).abs() <= 72.0 && (-105.0..=75.0).contains(&(spr_cy - ay)))
                || (layer_idx >= 3
                    && inst.draw_state.remap_row > 0
                    && replaced_air_infantry
                        .iter()
                        .any(|&[ax, ay]| (spr_cx - ax).abs() <= 26.0 && (-42.0..=28.0).contains(&(spr_cy - ay)))))
        {
            return;
        }
        if !matches!(target, ObjectTexture::TerrainShp(_))
            && mirage_hidden_screens.iter().any(|&[ax, ay]| {
                (spr_cx - ax).abs() <= 44.0 && (-115.0..=45.0).contains(&(spr_cy - ay))
            })
        {
            return;
        }
        if layer_idx >= 3
            && !matches!(target, ObjectTexture::TerrainShp(_))
            && nuke_hidden_screens.iter().any(|&[ax, ay]| {
                (spr_cx - ax).abs() <= 96.0 && (spr_cy - ay).abs() <= 110.0
            })
        {
            return;
        }
        // Hide 2D move-order RING1/MOVEFLSH sprite replaced by lightweight 3D directional marker.
        if !matches!(target, ObjectTexture::TerrainShp(_))
            && move_flash_hidden_screens.iter().any(|&[ax, ay]| {
                (spr_cx - ax).abs() <= 46.0 && (spr_cy - ay).abs() <= 46.0
            })
        {
            return;
        }
        // Hide 2D Lightning Storm cloud/bolt SHP sprites replaced by 3D storm clouds & 3D lightning bolts.
        if !matches!(target, ObjectTexture::TerrainShp(_))
            && storm_hidden_screens.iter().any(|&[ax, ay]| {
                (spr_cx - ax).abs() <= 170.0 && (spr_cy - ay).abs() <= 220.0
            })
        {
            return;
        }
        let is_damage_fire = owner_id.is_some_and(|oid| damage_fire_ids.contains(&oid));
        let is_hang_below = owner_id.is_some_and(|oid| hang_below_effect_ids.contains(&oid));
        // Hide 2D building-attached active animations (Shipyard water/crane anims, Weather Control arcs, etc.)
        // belonging to any structure already rendered as a 3D VXL/GLB model (preserve damage fires & drain rays).
        if !is_damage_fire
            && !is_hang_below
            && !matches!(target, ObjectTexture::TerrainShp(_))
            && replaced_anim_buckets
                .get(&(
                    (spr_cx / SCREEN_BUCKET_PX).floor() as i32,
                    (spr_cy / SCREEN_BUCKET_PX).floor() as i32,
                ))
                .is_some_and(|bucket| {
                    bucket.iter().any(|&[ax, ay]| {
                        (spr_cx - ax).abs() <= 105.0 && (-160.0..=120.0).contains(&(spr_cy - ay))
                    })
                })
        {
            return;
        }
        // Hide 2D PARACH.SHP canopy sprite when replaced by 3D PARACH.glb
        if layer_idx >= 3
            && !matches!(target, ObjectTexture::TerrainShp(_))
            && replaced_parachute_iso.iter().any(|&[ax, ay]| {
                (spr_cx - ax).abs() <= 42.0 && (-115.0..=36.0).contains(&(spr_cy - ay))
            })
        {
            return;
        }
        let fire_scale = if is_damage_fire { 1.68 } else { 1.0 };
        let w_world = inst.size[0] * VXL_TO_WORLD_SCALE * fire_scale;
        let h_world = inst.size[1] * (VXL_TO_WORLD_SCALE / 0.866_025_4) * fire_scale;
        let anchor = if let Some(exact_pos) = exact_effect_pos {
            if is_hang_below {
                let gy = sample_terrain_world_y(live_terrain, exact_pos.x, exact_pos.z);
                let up_dir = Vec3::Y
                    .lerp(cam_up, tilt_blend.clamp(0.0, 1.0))
                    .normalize_or(Vec3::Y);
                let shifted = exact_pos - up_dir * (h_world + 0.22);
                Vec3::new(shifted.x, shifted.y.max(gy + 0.04), shifted.z)
                    - cam_fwd * sub_depth_bias
            } else {
                exact_pos - cam_fwd * sub_depth_bias
            }
        } else if !matches!(target, ObjectTexture::TerrainShp(_))
            && let Some(parent_idx) = find_parent_anchor(anchors, &anchor_buckets, spr_cx, spr_cy)
        {
            let parent = &mut anchors[parent_idx];
            if parent.replaced_by_vxl {
                return;
            }
            let dx_world = (spr_cx - parent.iso_screen[0]) * VXL_TO_WORLD_SCALE;
            let mut dy_up = (parent.iso_screen[1] - (inst.position[1] + inst.size[1]))
                .max(-24.0)
                * VXL_TO_WORLD_SCALE;
            if parent.airborne_jumpjet {
                // The fly frame's canvas reaches far below the lifted unit row;
                // never drag the visible trooper under its logical altitude.
                dy_up = dy_up.max(0.0);
            }
            let depth_nudge = -cam_fwd * (0.04 * (layer_idx as f32) + sub_depth_bias);
            let pos =
                parent.world_anchor + cam_right_xz * dx_world + Vec3::Y * dy_up + depth_nudge;
            if parent.airborne_jumpjet
                && let Some(entity_id) = parent.entity_id
            {
                let anchor = parent.world_anchor;
                let half_w = (w_world * 0.5).max(0.22);
                let wmin = Vec3::new(pos.x - half_w, pos.y, pos.z - half_w);
                let wmax = Vec3::new(pos.x + half_w, pos.y + h_world, pos.z + half_w);
                // Keep the tallest sprite per unit: that is the trooper body,
                // while muzzle-flash / overlay sprites are smaller and must
                // not inflate the hitbox above the visible model.
                if shp_air_jumpjet_bounds
                    .get(&entity_id)
                    .is_none_or(|&(height, _, _, _, _)| h_world > height)
                {
                    shp_air_jumpjet_bounds.insert(
                        entity_id,
                        (h_world, wmin, wmax, wmin - anchor, wmax - anchor),
                    );
                }
            }
            if record_height {
                let top_y = (pos.y + h_world * 0.88).min(parent.world_anchor.y + 4.5);
                parent.max_top_y = parent.max_top_y.max(top_y);
            }
            pos
        } else {
            let world_anchor =
                shp_screen_rect_to_world_anchor(inst.position, inst.size, live_terrain, is_tall);
            let cx = world_anchor.x.floor().max(0.0) as u16;
            let cz = world_anchor.z.floor().max(0.0) as u16;
            if matches!(target, ObjectTexture::TerrainShp(TerrainPiece::Body)) {
                if mirage_hidden_world_xz
                    .iter()
                    .any(|&[mx, mz]| (world_anchor.x - mx).hypot(world_anchor.z - mz) <= 0.85)
                    || mirage_hidden_screens.iter().any(|&[ax, ay]| {
                        (spr_cx - ax).abs() <= 30.0 && (-95.0..=36.0).contains(&(spr_cy - ay))
                    })
                {
                    return;
                }
            } else {
                // Building-base SHP sprites whose projected footprint lies on a 3D-replaced
                // structure (e.g. 4x4 Naval Shipyards or Weather Control) must never bleed through.
                if record_height
                    && replaced_struct_buckets
                        .get(&(
                            (world_anchor.x / STRUCT_BUCKET_CELLS).floor() as i32,
                            (world_anchor.z / STRUCT_BUCKET_CELLS).floor() as i32,
                        ))
                        .is_some_and(|bucket| {
                            bucket.iter().any(|&idx| {
                                let a = &anchors[idx];
                                world_anchor.x >= a.foot_min_xz[0] - 0.55
                                    && world_anchor.x <= a.foot_max_xz[0] + 0.55
                                    && world_anchor.z >= a.foot_min_xz[1] - 0.55
                                    && world_anchor.z <= a.foot_max_xz[1] + 0.55
                            })
                        })
                {
                    return;
                }
                if let Some([fx, fz]) = fps_self_world_xz
                    && (world_anchor.x - fx).hypot(world_anchor.z - fz) < 0.72
                {
                    return;
                }
                if fog_enabled
                    && fog_viewer_id.is_some_and(|viewer| {
                        sim_pres.is_some_and(|rt| {
                            let fog = rt.simulation.fog();
                            !fog.is_cell_revealed(viewer, cx, cz)
                                || fog.is_cell_gap_covered(viewer, cx, cz)
                        })
                    })
                {
                    return;
                }
            }
            world_anchor - cam_fwd * sub_depth_bias
        };
        let fire_boost = if is_damage_fire { 1.18 } else { 1.0 };
        // Boris's laser designation also washes the flat SHP building sprite in
        // the same pulsing crimson as its 3D model.
        let airstrike_locked = owner_id.is_some_and(|oid| airstrike_tinted_ids.contains(&oid));
        let (r_boost, g_boost, b_boost, cap) = if airstrike_locked {
            let oid = owner_id.unwrap_or(0) as f32;
            let pulse = 0.5 + 0.5 * ((now_secs as f32 * 5.5) + oid * 0.31).sin();
            (1.28 + 0.58 * pulse, 0.14 + 0.11 * pulse, 0.11 + 0.09 * pulse, 2.4)
        } else {
            (fire_boost, fire_boost, fire_boost, 1.25)
        };
        let bb = BillboardInstanceGpu {
            anchor_world: [anchor.x, anchor.y, anchor.z],
            size_world: [w_world, h_world],
            uv_origin: inst.uv_origin,
            uv_size: inst.uv_size,
            tint_alpha: [
                (inst.tint[0] * r_boost).min(cap),
                (inst.tint[1] * g_boost).min(cap),
                (inst.tint[2] * b_boost).min(cap),
                inst.alpha * fx_alpha.max(0.01),
            ],
            source_palette: inst.source_palette,
            tilt_up_blend: if is_damage_fire { 0.85 } else { tilt_blend },
        };
        match page_opt {
            Some(page_idx) => stage.shp_pages.entry(page_idx).or_default().push(bb),
            None => stage.overlay_sprites.push(bb),
        }
    };

    for (layer_idx, layer) in data.object_layers.iter().enumerate() {
        let is_air_or_top = layer_idx >= 3;
        let tilt = if is_air_or_top { 0.85 } else { 0.24 };
        let stages = [
            (0.00_f32, false, &layer.static_tree_runs, &mut stage_trees),
            (0.02_f32, true, &layer.building_base_runs, &mut stage_bases),
            (0.09_f32, false, &layer.runs, &mut stage_runs),
        ];
        for (sub_bias, record_height, runs, dst) in stages {
            for run in runs {
                let start = run.start as usize;
                let end = (run.start + run.count) as usize;
                if let Some(slice) = layer.instances.get(start..end) {
                    for (local_i, inst) in slice.iter().enumerate() {
                        let owner_id = layer.owners.get(start + local_i).copied();
                        push_object_billboard(
                            run.target,
                            layer_idx,
                            sub_bias,
                            record_height,
                            owner_id,
                            inst,
                            tilt,
                            !is_air_or_top,
                            &mut shp_anchors,
                            dst,
                        );
                    }
                }
            }
        }
    }

    // SHP-rendered airborne jumpjets now report a hitbox over the visible
    // billboard instead of the generic Infantry fallback box at the flight row.
    drop(push_object_billboard);
    for (entity_id, (_, wmin, wmax, lmin, lmax)) in shp_air_jumpjet_bounds {
        rendered_entity_bounds.push((
            entity_id,
            wmin.to_array(),
            wmax.to_array(),
            lmin.to_array(),
            lmax.to_array(),
        ));
    }

    // Screen-space health bars are rendered crisp and unoccluded in `view_3d_hud`.

    let mut billboard_instances: Vec<BillboardInstanceGpu> = Vec::new();
    let mut billboard_batches: Vec<BillboardBatch<'_>> = Vec::new();
    fn push_batch<'a>(
        billboard_instances: &mut Vec<BillboardInstanceGpu>,
        billboard_batches: &mut Vec<BillboardBatch<'a>>,
        tex: Option<&'a crate::render::batch::BatchTexture>,
        list: &[BillboardInstanceGpu],
    ) {
        let (Some(texture), false) = (tex, list.is_empty()) else {
            return;
        };
        let start = billboard_instances.len() as u32;
        let count = list.len() as u32;
        billboard_instances.extend_from_slice(list);
        billboard_batches.push(BillboardBatch {
            texture,
            start,
            count,
        });
    }

    let overlay_tex = overlay_atlas.map(|a| &a.texture);
    let bridge_tex = bridge_atlas.map(|a| &a.texture);
    push_batch(&mut billboard_instances, &mut billboard_batches, overlay_tex, &ground_overlay_billboards);
    push_batch(&mut billboard_instances, &mut billboard_batches, bridge_tex, &bridge_deck_billboards);
    push_batch(&mut billboard_instances, &mut billboard_batches, overlay_tex, &wall_billboards);

    for stage in [&stage_trees, &stage_bases, &stage_runs] {
        push_batch(&mut billboard_instances, &mut billboard_batches, overlay_tex, &stage.overlay_sprites);
        if let Some(atlas) = sprite_atlas {
            let mut page_ids: Vec<usize> = stage.shp_pages.keys().copied().collect();
            page_ids.sort_unstable();
            for page_idx in page_ids {
                if let (Some(page), Some(list)) =
                    (atlas.page(page_idx), stage.shp_pages.get(&page_idx))
                {
                    push_batch(&mut billboard_instances, &mut billboard_batches, Some(&page.texture), list);
                }
            }
        }
    }

    // 5. 3D Building Placement Footprint Grid & Translucent Ghost Preview
    if let Some(preview) = &state.match_state.input.building_placement_preview
        && preview.foundation_visible
    {
        let mut emit_cell_quad = |coord: (u16, u16), valid: bool, is_autofill: bool| {
            let cx = coord.0 as f32;
            let cy = coord.1 as f32;
            let y00 = sample_terrain_world_y(live_terrain, cx + 0.08, cy + 0.08) + 0.05;
            let y10 = sample_terrain_world_y(live_terrain, cx + 0.92, cy + 0.08) + 0.05;
            let y11 = sample_terrain_world_y(live_terrain, cx + 0.92, cy + 0.92) + 0.05;
            let y01 = sample_terrain_world_y(live_terrain, cx + 0.08, cy + 0.92) + 0.05;
            let color = if valid {
                if is_autofill {
                    [0.25, 0.88, 0.92, 0.50]
                } else {
                    [0.18, 0.96, 0.30, 0.55]
                }
            } else {
                [0.98, 0.16, 0.14, 0.62]
            };
            let n = [0.0_f32, 1.0, 0.0];
            let uv = [0.0_f32, 0.0];
            let v00 = FxVertex3D { pos: [cx + 0.06, y00, cy + 0.06], normal: n, uv, color };
            let v10 = FxVertex3D { pos: [cx + 0.94, y10, cy + 0.06], normal: n, uv, color };
            let v11 = FxVertex3D { pos: [cx + 0.94, y11, cy + 0.94], normal: n, uv, color };
            let v01 = FxVertex3D { pos: [cx + 0.06, y01, cy + 0.94], normal: n, uv, color };
            fx_add_verts.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
        };
        for cell in &preview.cells {
            emit_cell_quad(cell.coord, cell.valid, false);
        }
        for cell in &preview.wall_autofill_cells {
            emit_cell_quad(cell.coord, cell.valid, true);
        }

        if let Some(upper_armed) = armed_building_upper {
            let ghost_tint = if preview.valid {
                [0.42, 1.32, 0.50, 0.56]
            } else {
                [1.38, 0.32, 0.32, 0.56]
            };
            let ghost_cx = f32::from(preview.rx) + f32::from(preview.width.max(1)) * 0.5;
            let ghost_cz = f32::from(preview.ry) + f32::from(preview.height.max(1)) * 0.5;
            let ghost_y = sample_terrain_world_y(live_terrain, ghost_cx, ghost_cz);
            let ghost_anchor = Mat4::from_translation(Vec3::new(ghost_cx, ghost_y, ghost_cz))
                * vxl_to_world_basis();
            let wall_prefix = wall_model_prefix(&upper_armed);
            let ghost_wall_key = wall_prefix.map(|prefix| format!("{prefix}_POST"));
            if let Some(style) = field_wall(&upper_armed) {
                let center = Vec3::new(ghost_cx, ghost_y, ghost_cz);
                let has_kremlin_post = style == FieldWall::Kremlin
                    && push_kremlin_post_3d(world_3d, device, &mut voxel_draws, center, ghost_tint);
                push_field_wall_geometry(&mut fx_solid_verts, center, 0, false, style, ghost_tint, has_kremlin_post);
            } else if wall_prefix == Some("WALL_GA")
                && let Some((limbs, _model_h, _)) =
                    world_3d.custom_vxl_limbs_at_frame_async(device, "GAWALL", 0)
                && !limbs.is_empty()
            {
                voxel_draws.push((
                    VoxelMeshKey::new("GAWALL", 0, 0, 0),
                    VoxelInstanceGpu {
                        model: (ghost_anchor * limbs[0]).to_cols_array_2d(),
                        tint_alpha: ghost_tint,
                        remap_and_pal: [0, 0],
                        slice_params: [1.0, 0.0, 1.0, 0.0],
                    },
                ));
            } else if let Some(wkey) = ghost_wall_key
                && world_3d
                    .custom_glb_max_y(device, queue, batch_renderer, &wkey)
                    .is_some()
            {
                mesh_draws.push((
                    wkey,
                    MeshInstanceGpu {
                        model: Mat4::from_translation(Vec3::new(ghost_cx, ghost_y, ghost_cz))
                            .to_cols_array_2d(),
                        tint_alpha: ghost_tint,
                        house_rgb: [0.0; 4],
                    },
                ));
            } else if world_3d
                .custom_glb_max_y(device, queue, batch_renderer, &upper_armed)
                .is_some()
            {
                mesh_draws.push((
                    upper_armed,
                    MeshInstanceGpu {
                        model: Mat4::from_translation(Vec3::new(ghost_cx, ghost_y, ghost_cz))
                            .to_cols_array_2d(),
                        tint_alpha: ghost_tint,
                        house_rgb: [0.0; 4],
                    },
                ));
            } else if let Some((limbs, _model_h, _)) =
                world_3d.custom_vxl_limbs_at_frame_async(device, &upper_armed, 0)
            {
                let ghost_align = if upper_armed == "NATBNK" {
                    Mat4::from_translation(Vec3::new(0.0, 0.0, -1.90))
                        * Mat4::from_rotation_y((-0.02998_f32).atan())
                        * Mat4::from_rotation_x((-0.05075_f32).atan())
                } else {
                    Mat4::IDENTITY
                };
                for (limb_idx, local) in limbs.into_iter().enumerate() {
                    voxel_draws.push((
                        VoxelMeshKey::new(&upper_armed, 0, 0, limb_idx),
                        VoxelInstanceGpu {
                            model: (ghost_anchor * ghost_align * local).to_cols_array_2d(),
                            tint_alpha: ghost_tint,
                            remap_and_pal: [0, 0],
                            slice_params: [1.0, 0.0, 1.0, 0.0],
                        },
                    ));
                }
            }
        }
    }

    // 6. Live 3D Rubber-Band Box-Select Rectangle is rendered unoccluded in
    // `view_3d_hud::append_3d_tactical_aids` -> `hud_solid_verts` (never fog-clipped or post-distorted).

    let resolved_hud_anchors: Vec<super::view_3d_hud::HudEntityAnchor> = hud_anchors
        .into_iter()
        .map(|(shp_idx, mut anchor)| {
            if let Some(idx) = shp_idx
                && let Some(sa) = shp_anchors.get(idx)
            {
                anchor.max_y = anchor.max_y.max(sa.max_top_y);
            }
            anchor
        })
        .collect();
    let mut vm_fx_verts: Vec<FxVertex3D> = Vec::new();
    let mut vm_magnet_target_world: Option<Vec3> = None;
    let mut dirty_sim_bounds: Vec<(u64, [f32; 3], [f32; 3])> = Vec::new();
    {
        let cam_3d = &mut state.match_state.input.camera_3d;
        if pending_blast_shake > 0.01 {
            cam_3d.trigger_blast_shake(now_secs, pending_blast_shake);
        }
        cam_3d.fps_cover = std::sync::Arc::new(fps_cover);
        cam_3d.entity_world_bounds.clear();
        for &(eid, wmin, wmax, lmin, lmax) in &rendered_entity_bounds {
            cam_3d.entity_world_bounds.insert(eid, (wmin, wmax));
            let changed = match cam_3d.entity_local_bounds.get(&eid) {
                Some(&(pmin, pmax)) => {
                    (0..3).any(|i| (pmin[i] - lmin[i]).abs() > 0.08 || (pmax[i] - lmax[i]).abs() > 0.08)
                }
                None => true,
            };
            if changed {
                cam_3d.entity_local_bounds.insert(eid, (lmin, lmax));
                dirty_sim_bounds.push((eid, lmin, lmax));
            }
        }
        cam_3d.muzzle_turret_index = fps_view_unit_id
            .and_then(|id| state.match_state.sim_runtime.frame()?.object(id))
            .map(|e| e.current_turret_index());
        cam_3d.fire_pose_drawn = cam_3d.arm_fire_pose && fps_view_unit_id == cam_3d.fps_unit_id;
        cam_3d.rendered_heading = fps_view_unit_id.map(|id|
            (id, cam_3d.fps_smooth_body_yaw, cam_3d.fps_smooth_aim_yaw));
        cam_3d.fps_vm_muzzle_third_world = None;
        cam_3d.fps_local_ports = vm_muzzle_view.zip(vm_muzzle_world)
            .map(|(first, _)| (first, vm_muzzle_alt_view));
        if cam_3d.fps_local_ports.is_some() {
            cam_3d.fps_vm_muzzle_world = vm_muzzle_world;
            cam_3d.fps_vm_muzzle_alt_world = vm_muzzle_alt_world;
        } else if let Some(fps_uid) = fps_view_unit_id
            && let Some(&(m1, m2, m3)) = unit_muzzle_tips.get(&fps_uid)
        {
            cam_3d.fps_vm_muzzle_third_world = m3;
            cam_3d.fps_vm_muzzle_world = Some(m1);
            cam_3d.fps_vm_muzzle_alt_world = m2;
        } else if let Some(fps_uid) = fps_view_unit_id
            && (cam_3d.fps_third_person || (cam_3d.fps_use_model_fp && fps_self_rendered_3d))
            && let Some(&tip) = unit_turret_tips.get(&fps_uid)
        {
            cam_3d.fps_vm_muzzle_world = Some(tip);
            cam_3d.fps_vm_muzzle_alt_world = None;
        } else {
            cam_3d.fps_vm_muzzle_world = vm_muzzle_world;
            cam_3d.fps_vm_muzzle_alt_world = vm_muzzle_alt_world;
        }
        if cam_3d.fps_unit_type_upper == "TELE" && cam_3d.fps_magnet_active {
            vm_magnet_target_world = cam_3d.fps_magnet_target_world;
        }
    }
    if !dirty_sim_bounds.is_empty() && !state.match_state.session_mode().is_network() {
        state
            .match_state
            .sim_runtime
            .update_fps_entity_local_bounds_deferred(&dirty_sim_bounds);
    }
    if let (Some(mw_v), true) = (
        vm_muzzle_view,
        state.match_state.input.camera_3d.fps_unit_type_upper == "TELE"
            && state.match_state.input.camera_3d.fps_magnet_active,
    ) {
        let vm_right = Vec3::X;
        let vm_up = Vec3::Y;
        let target_vm = if let Some(tgt_w) = vm_magnet_target_world {
            let ndc = view_proj.project_point3(tgt_w);
            let inv_vm_proj = vm_proj.inverse();
            let p0 = inv_vm_proj.project_point3(Vec3::new(ndc.x, ndc.y, 0.1));
            let p1 = inv_vm_proj.project_point3(Vec3::new(ndc.x, ndc.y, 0.9));
            let d = (p1 - p0).normalize_or(Vec3::NEG_Z);
            p0 + d * 8.5
        } else {
            Vec3::new(0.0, 0.0, -9.0)
        };
        let rails_vm: Vec<Vec3> = [Some(mw_v), vm_muzzle_alt_view]
            .into_iter()
            .flatten()
            .map(|r| r + Vec3::new(0.0, 0.0, -0.04))
            .collect();
        let focus_vm = if rails_vm.len() >= 2 {
            let mid = (rails_vm[0] + rails_vm[1]) * 0.5;
            mid + (target_vm - mid).normalize_or(Vec3::NEG_Z) * 0.16
        } else {
            rails_vm[0]
        };
        for &tip_v in &rails_vm {
            push_glow_disc(
                &mut vm_fx_verts,
                tip_v,
                0.11,
                vm_right,
                vm_up,
                [0.72, 0.24, 1.0, 0.78],
            );
            if rails_vm.len() >= 2 {
                push_beam_segment(
                    &mut vm_fx_verts,
                    tip_v,
                    focus_vm,
                    Vec3::Z,
                    0.075,
                    [0.64, 0.20, 0.96, 0.62],
                );
            }
        }
        push_magnetron_ribbon_3d_ex(
            &mut vm_fx_verts,
            vm_right,
            vm_up,
            focus_vm,
            target_vm,
            now_secs as f32 * 24.0,
            0.90,
            false,
        );
    } else if let Some(mw) = vm_muzzle_view
        && !fps_view_unit_id.is_some_and(|id| {
            state
                .match_state
                .sim_runtime
                .frame()
                .is_some_and(|f| f.object(id).is_some_and(|e| e.fps_gunner_psi_pulse()))
        })
        && !crate::sim::world::fps_specials_a::contact_only(&state.match_state.input.camera_3d.fps_unit_type_upper)
        && !matches!(state.match_state.input.camera_3d.fps_unit_type_upper.as_str(), "CAOS" | "DLPH" | "ZEP" | "SPY")
    {
        let cam_3d = &state.match_state.input.camera_3d;
        let shot_age = now_secs - cam_3d.fps_last_shot_secs;
        let mw = if cam_3d.fps_shot_count.wrapping_sub(1) % 2 == 1 {
            vm_muzzle_alt_view.unwrap_or(mw)
        } else { mw };
        let is_heavy_cannon_1p = matches!(
            cam_3d.fps_unit_type_upper.as_str(),
            "MTNK" | "HTNK" | "APOC" | "LASH" | "TNKD" | "MGTK" | "DEST" | "GTGCAN"
        );
        let flash_dur = if is_heavy_cannon_1p { 0.072 } else { 0.048 };
        if (0.0..flash_dur).contains(&shot_age) {
            let fade = 1.0 - (shot_age / flash_dur) as f32;
            let ads_scale = 1.0 - if is_heavy_cannon_1p { 0.28 } else { 0.42 } * cam_3d.fps_vm_ads_t.clamp(0.0, 1.0);
            let roll = (cam_3d.fps_shot_count as f32) * 1.17;
            let is_optical_1p = matches!(
                cam_3d.fps_unit_type_upper.as_str(),
                "SREF" | "ATESLA" | "SHK" | "TTNK" | "CLEG" | "CCOMAND" | "DISK" | "DESO"
            );
            let gunner = fps_unit_id.and_then(|id| {
                state
                    .match_state
                    .sim_runtime
                    .frame()?
                    .object(id)?
                    .fps_gunner_shot()
            });
            if is_optical_1p || gunner.is_some_and(|g| g.tracer().1) {
                push_star_flare(
                    &mut vm_fx_verts,
                    mw,
                    (0.038 * fade + 0.008) * ads_scale,
                    Vec3::X,
                    Vec3::Y,
                    {
                        let [r, g, b] = gunner.map_or([0.62, 0.94, 1.0], |shot| shot.tracer().0);
                        [r, g, b, 0.44 * fade * fade]
                    },
                    roll,
                );
            } else if is_heavy_cannon_1p {
                // Heavy tank cannon: forceful, crisp high-energy starburst + hot forward blast tongue
                push_muzzle_star(
                    &mut vm_fx_verts,
                    mw,
                    (0.066 * fade + 0.014) * ads_scale,
                    Vec3::X,
                    Vec3::Y,
                    [1.0, 0.76, 0.26, 0.78 * fade.powf(1.4)],
                    roll,
                    6.0,
                );
                push_muzzle_star(
                    &mut vm_fx_verts,
                    mw + Vec3::new(0.0, 0.0, -0.045),
                    (0.042 * fade + 0.009) * ads_scale,
                    Vec3::X,
                    Vec3::Y,
                    [1.0, 0.94, 0.68, 0.68 * fade.powf(1.6)],
                    roll + 0.52,
                    5.0,
                );
            } else {
                push_muzzle_star(
                    &mut vm_fx_verts,
                    mw,
                    (0.032 * fade + 0.007) * ads_scale,
                    Vec3::X,
                    Vec3::Y,
                    [1.0, 0.84, 0.38, 0.48 * fade * fade],
                    roll,
                    6.0,
                );
            }
        }
    }
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        world_3d.set_viewmodel_fx_add_verts(vm_fx_verts);
    }
    let t_before_hud = Instant::now();
    let mut badges_2d = super::view_3d_hud::Badges3d2d::default();
    super::view_3d_hud::append_3d_tactical_aids(
        state,
        viewport_rect,
        view_proj,
        cam_right,
        cam_up,
        cam_forward,
        now_secs,
        fps_unit_id,
        drag_rect_opt,
        &resolved_hud_anchors,
        &mut fx_solid_verts,
        &mut fx_add_verts,
        &mut hud_solid_verts,
        &mut hud_add_verts,
        &mut badges_2d,
    );

    let t_before_pass = Instant::now();
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        world_3d.render_pass(
            &state.renderer.gpu.device,
            &state.renderer.gpu.queue,
            encoder,
            view,
            world_depth,
            viewport_rect,
            &cam_uniform,
            shadow_focus,
            state.match_state.match_presentation.tile_atlas.as_ref(),
            state.match_state.match_presentation.palette_set.as_ref(),
            state.match_state.match_presentation.unit_atlas.as_ref(),
            &voxel_draws,
            &mesh_draws,
            &billboard_instances,
            &billboard_batches,
            &fx_solid_verts,
            &fx_alpha_verts,
            &fx_add_verts,
            &hud_solid_verts,
            &hud_add_verts,
        );
    }
    super::view_3d_hud::draw_3d_2d_badges_pass(
        state,
        encoder,
        view,
        world_depth,
        viewport_rect,
        &badges_2d,
    );
    let t_end = Instant::now();
    let total_ms = t_end.duration_since(t_3d_start).as_secs_f64() * 1000.0;
    if total_ms >= 22.0 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_SLOW_LOG_MS: AtomicU64 = AtomicU64::new(0);
        let now_ms = (now_secs * 1000.0) as u64;
        let prev = LAST_SLOW_LOG_MS.load(Ordering::Relaxed);
        if now_ms.saturating_sub(prev) >= 2000
            && LAST_SLOW_LOG_MS
                .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let terrain_ms = t_after_terrain.duration_since(t_3d_start).as_secs_f64() * 1000.0;
            let fog_ms = t_after_fog.duration_since(t_before_fog).as_secs_f64() * 1000.0;
            let entities_ms = t_before_bridges.duration_since(t_after_fog).as_secs_f64() * 1000.0;
            let bridges_ms = t_after_bridges.duration_since(t_before_bridges).as_secs_f64() * 1000.0;
            let overlays_ms = t_before_billboards.duration_since(t_after_bridges).as_secs_f64() * 1000.0;
            let billboards_ms = t_before_hud.duration_since(t_before_billboards).as_secs_f64() * 1000.0;
            let hud_ms = t_before_pass.duration_since(t_before_hud).as_secs_f64() * 1000.0;
            let pass_ms = t_end.duration_since(t_before_pass).as_secs_f64() * 1000.0;
            log::warn!(
                "3D frame slow ({total_ms:.1} ms): terrain={terrain_ms:.1} fog={fog_ms:.1} entities={entities_ms:.1} bridges={bridges_ms:.1} overlays={overlays_ms:.1} billboards={billboards_ms:.1} hud={hud_ms:.1} pass={pass_ms:.1} (voxels={} meshes={} bb={} anchors={})",
                voxel_draws.len(),
                mesh_draws.len(),
                billboard_instances.len(),
                resolved_hud_anchors.len(),
            );
        }
    }
}

/// Oscillating scan angle (radians) so radar dishes sweep back and forth (~+-39 deg)
/// rather than spinning a full 360 degrees continuously.
#[inline]
fn radar_swing_angle(t_anim: f32) -> f32 {
    (t_anim * 1.4).sin() * 0.68
}

#[inline]
fn rotate_around_vxl_pivot(piv: Vec3, angle_z: f32) -> Mat4 {
    Mat4::from_translation(piv) * Mat4::from_rotation_z(angle_z) * Mat4::from_translation(-piv)
}

/// Stock weapon flashes are separate AnimClass objects, not the bullet.
/// CRM60 uses the eight compass sprites; CRFlakGuyGun uses GUNFIRE.
fn weapon_anim_replaced(name: &str) -> bool {
    matches!(name,
        "GUNFIRE" | "GUNFIRE2" | "RING1" | "UCFLASH" | "UCCONS" | "UCINIT"
        | "MGUN-N" | "MGUN-NE" | "MGUN-E" | "MGUN-SE"
        | "MGUN-S" | "MGUN-SW" | "MGUN-W" | "MGUN-NW"
    )
}

/// Only the 3D pass filters the shared plan; 2D and PiP need all pieces.
/// Both projectile builders in instances/projectiles.rs submit the SHP body
/// as SpriteAtlasEdit. A round can already be gone from the live projectile
/// list when that display plan is drawn, so its ID alone is insufficient.
fn world_billboard_allowed(
    target: ObjectTexture,
    owner_id: Option<u64>,
    replaced_terrain_ids: &HashSet<u64>,
) -> bool {
    match target {
        ObjectTexture::ShpPage(_) => true,
        ObjectTexture::TerrainShp(TerrainPiece::Body) => {
            !owner_id.is_some_and(|id| replaced_terrain_ids.contains(&id))
        }
        _ => false,
    }
}

#[cfg(all(test, tests_app_presentation_render))]
mod tests {
    use super::*;

    #[test]
    fn tanya_pilot_walks_on_land_swims_in_water_and_stops_without_a_stale_pose() {
        assert_eq!(pilot_ground_pose(0, true, false), 3);
        assert_eq!(pilot_ground_pose(17, true, true), 17);
        assert_eq!(pilot_ground_pose(17, true, false), 3);
        assert_eq!(pilot_ground_pose(3, true, true), 17);
        assert_eq!(pilot_ground_pose(3, false, false), 0);
        assert_eq!(pilot_ground_pose(17, false, false), 0);
        assert_eq!(pilot_ground_pose(17, false, true), 16);
        assert_eq!(pilot_ground_pose(6, true, false), 6);
        assert_eq!(pilot_ground_pose(22, true, true), 22);
        for hz in [1, 2, 20, 44, 60] {
            let seen: std::collections::BTreeSet<_> = (0..hz * 6)
                .map(|frame| pilot_stride_clock(f64::from(frame) / f64::from(hz), 1337) % 6)
                .collect();
            assert_eq!(seen.len(), 6);
        }
    }

    #[test]
    fn occupied_building_uses_its_target_facing_wall_even_with_remote_sprite_offsets() {
        let cover = crate::sim::world::FpsCover::default();
        let bounds = (Vec3::new(10., 2., 20.), Vec3::new(13., 7., 22.));
        let raw = Vec3::new(5., 0., 18.);
        for target in [Vec3::new(19., 1., 19.), Vec3::new(11., 9., 4.)] {
            let p = garrison_muzzle(&cover, 1, bounds, raw, target);
            assert!(p.cmpge(bounds.0).all() && p.cmple(bounds.1).all());
            assert!(if target.x > 13. { p.x == 13. } else { p.z == 20. });
        }
    }

    #[test]
    fn recessed_garrison_port_stops_at_the_first_solid_voxel() {
        use crate::sim::world::{CoverGrid, FpsCover};
        // The top floor overhangs the firing floor by one cell.
        let lo = Vec3::new(10., 2., 20.);
        let hi = lo + Vec3::new(3., 2., 1.);
        let grid = CoverGrid::new(&[1, 1, 1, 1, 0, 1], [3, 2, 1], [1.; 3]).unwrap();
        let mut cover = FpsCover::default();
        cover.insert(7, lo, vec![grid.part(Mat4::from_translation(lo)).unwrap()]);
        let target = Vec3::new(20., 2., 20.5);
        let port = garrison_muzzle(&cover, 7, (lo, hi), Vec3::ZERO, target);
        assert!((port.x - 12.).abs() < 1e-4);
        assert!((2.0..3.0).contains(&port.y));
    }

    #[test]
    fn civilian_building_uses_the_garrison_color_until_the_last_occupant_leaves() {
        let red = house_colors::HouseColorIndex(0);
        let blue = house_colors::HouseColorIndex(5);
        let neutral = house_colors::NO_REMAP;
        assert_eq!(structure_3d_color(red, true, None), neutral);
        assert_eq!(structure_3d_color(red, true, Some(blue)), blue);
        assert_eq!(structure_3d_color(blue, true, None), neutral);
        assert_eq!(structure_3d_color(red, false, None), red);
    }

    #[test]
    fn jumpjet_flight_preserves_heading_and_vertical_hover_in_both_views() {
        let yaw = Mat4::from_rotation_z(1.2);
        for phase in [0.0, 0.35, 1.5] {
            let (world_bob, world_pose) = jumpjet_air_pose(phase, false);
            let (pilot_bob, pilot_pose) = jumpjet_air_pose(phase, true);
            assert_eq!(pilot_bob, world_bob * 0.25);
            for pose in [world_pose, pilot_pose] {
                assert_eq!((yaw * pose).transform_vector3(Vec3::Z), Vec3::Z);
                assert_eq!((yaw * pose).transform_vector3(Vec3::X), yaw.transform_vector3(Vec3::X));
            }
        }
        assert_ne!(jumpjet_air_pose(0.0, true).0, jumpjet_air_pose(0.35, true).0);
    }

    #[test]
    fn pilot_tip_tracks_the_fired_barrel_without_redirecting_passengers_or_other_players() {
        let ports = Some((Vec3::X, Some(Vec3::Y), Some(Vec3::Z)));
        let tip = |shooter, port, count| pilot_launch_tip(Some(shooter), Some(8), port, count, ports);
        assert_eq!(tip(8, Some(0), 1), Some(Vec3::X));
        assert_eq!(tip(8, Some(1), 1), Some(Vec3::Y));
        assert_eq!(tip(8, Some(0), 3), Some(Vec3::Z));
        assert_eq!(tip(9, Some(0), 1), None);
        assert_eq!(tip(8, None, 1), None);
        assert_eq!(pilot_launch_tip(Some(8), None, Some(0), 1, ports), None);
    }

    #[test]
    fn first_person_tank_elevation_keeps_the_joint_fixed_and_the_outlet_above_ground() {
        let basis = vxl_to_world_basis();
        let tip = Vec3::new(33.03, -0.71, 12.94);
        let pivot = Vec3::Z * tip.z;
        for pitch in [-0.15_f32, 0.0, 0.6] {
            let look = Vec3::new(pitch.cos(), pitch.sin(), 0.);
            let pose = first_person_barrel(basis, look, tip);
            assert!(pose.transform_point3(pivot).distance(pivot) < 1e-4);
            assert!((basis * pose).transform_vector3(Vec3::X).normalize().dot(look) > 0.9999);
        }
        let low = first_person_barrel(basis, Vec3::new(0.4,-0.9,0.), tip);
        assert!(low.transform_point3(tip).z > 2.99);
    }

    #[test]
    fn ifv_weapon_fx_is_bound_to_the_launch_loadout() {
        use crate::sim::world::GunnerShot as G;
        assert_eq!(gunner_fx(G::Rifle), WeaponVfxKind::SmallArms);
        assert_eq!(gunner_fx(G::Sniper), WeaponVfxKind::SmallArms);
        assert_eq!(gunner_fx(G::Missile), WeaponVfxKind::Rocket);
        assert_eq!(gunner_fx(G::Tesla), WeaponVfxKind::Tesla);
        assert_eq!(gunner_fx(G::Radiation), WeaponVfxKind::Radiation);
        assert_eq!(gunner_fx(G::Chrono), WeaponVfxKind::Chrono);
    }

    #[test]
    fn ifv_turrets_use_separate_calibrations_without_changing_the_empty_hull() {
        let ifv_turret_key = |id: &str, index| ifv_turret_mount(id, index).map(|(key, _)| key);
        assert_eq!(ifv_turret_key("FV", 0), None);
        assert_eq!(ifv_turret_key("FV", 1), Some("FV_TUR1"));
        assert_eq!(ifv_turret_key("FV", 2), Some("FV_TUR2"));
        assert_eq!(ifv_turret_key("FV", 3), Some("FV_TUR3"));
        assert_eq!(ifv_turret_key("BFRT", 1), None);
    }

    #[test]
    fn small_aa_trails_exclude_the_heavy_spawner_rockets() {
        assert!(small_missile_trail("AAHEATSEEKER2", Some("DRAGON"), false));
        assert!(small_missile_trail("MEDUSAPROJECTILE", Some("MEDUSA"), false));
        for heavy in ["V3ROCKET", "CMISL", "DMISL"] {
            assert!(!small_missile_trail(heavy, None, true));
        }
    }

    #[test]
    fn wall_models_use_overlay_identity_without_an_allied_default() {
        assert_eq!(wall_model_prefix("GAWALL"), Some("WALL_GA"));
        assert_eq!(wall_model_prefix("nawall"), Some("WALL_NA"));
        assert_eq!(wall_model_prefix("GAFWLL"), Some("WALL_YA"));
        for (id, expected) in [
            ("GASAND", FieldWall::Sandbags),
            ("CAFNCB", FieldWall::BlackPickets),
            ("CAFNCW", FieldWall::WhitePickets),
            ("CYCL", FieldWall::Wire),
            ("BARB", FieldWall::BarbedWire),
            ("CAFNCP", FieldWall::PrisonWire),
            ("CAKRMW", FieldWall::Kremlin),
        ] {
            assert_eq!(wall_model_prefix(id), None);
            assert_eq!(field_wall(id), Some(expected));

            let mut corner = Vec::new();
            push_field_wall_geometry(&mut corner, Vec3::ZERO, 0b0011, false, expected, [1.0; 4], false);
            assert!(corner.iter().any(|vertex| vertex.pos[0] > 0.45), "{id}: east arm");
            assert!(corner.iter().any(|vertex| vertex.pos[2] < -0.45), "{id}: north arm");
            assert!(corner.iter().all(|vertex| vertex.pos[0] > -0.16 && vertex.pos[2] < 0.16), "{id}: no south or west arm");
        }
        assert_eq!(field_wall("MYMODWALL"), None);
    }

    #[test]
    fn sandbag_base_is_wider_than_its_rounded_crown() {
        let mut mesh = Vec::new();
        let dark_fabric = [0.31, 0.29, 0.23, 1.0];
        push_sandbag_3d(&mut mesh, Vec3::ZERO, Vec3::X, 0.15, 0.11, 0.10, dark_fabric);
        let radius = |height: f32, axis: usize| mesh.iter()
            .filter(|v| (v.pos[1] - height).abs() < 0.0001)
            .map(|v| v.pos[axis].abs()).fold(0.0_f32, f32::max);
        assert!(radius(0.0, 0) > radius(0.10, 0));
        assert!(radius(0.0, 2) > radius(0.10, 2));
        assert!(mesh.iter().any(|v| v.normal[0].abs() > 0.1 && v.normal[2].abs() > 0.1));
        assert!(mesh.iter().all(|v| v.color == dark_fabric));
    }

    #[test]
    fn siege_chopper_flight_parts_match_retail_rotor_axes_and_hubs() {
        let Some((_, assets)) = crate::rules::retail_ini_fixture::retail_assets() else {
            return;
        };
        let part = VoxelPart::load(&assets, "SCHP", true).expect("retail Siege Chopper VXL and HVA");
        assert_eq!(part.hva().unwrap().frame_count, 2);
        assert_eq!(part.vxl().limbs.len(), 3);
        for (idx, limb) in part.vxl().limbs.iter().enumerate() {
            let rest = world_voxel_limb_pose(&part, idx, 0, None);
            let authored = world_voxel_limb_pose(&part, idx, 1, None);
            let turning =
                world_voxel_limb_pose(&part, idx, 0, Some(std::f32::consts::FRAC_PI_6));
            assert!(turning.abs_diff_eq(authored, 0.002), "{}", limb.name);

            let hub = -Vec3::from_slice(&limb.bounds[..3]);
            let at_other_angles = world_voxel_limb_pose(&part, idx, 1, Some(1.13));
            assert!(
                at_other_angles.transform_point3(hub).abs_diff_eq(rest.transform_point3(hub), 0.002),
                "{} drifted around the helicopter",
                limb.name,
            );
            if limb.name == "DUMMY01" {
                assert!(at_other_angles.abs_diff_eq(rest, 0.002));
            } else {
                assert!(!at_other_angles.abs_diff_eq(rest, 0.002));
            }
        }
    }

    #[test]
    fn terrain_billboard_keeps_fallback_for_each_unreplaced_owner() {
        let replaced = HashSet::from([10]);
        let terrain_body = ObjectTexture::TerrainShp(TerrainPiece::Body);
        assert!(!world_billboard_allowed(terrain_body, Some(10), &replaced));
        assert!(world_billboard_allowed(terrain_body, Some(11), &replaced));
        assert!(world_billboard_allowed(terrain_body, None, &replaced));
        assert!(world_billboard_allowed(ObjectTexture::ShpPage(0), Some(10), &replaced));
    }

    #[test]
    fn ifv_shots_never_billboard_stale_projectiles_or_directional_flashes() {
        let replaced = HashSet::new();
        for part in [TerrainPiece::Body, TerrainPiece::Shadow] {
            let bullet = ObjectTexture::SpriteAtlasEdit(3, part);
            assert!(!world_billboard_allowed(bullet, None, &replaced));
            assert!(!world_billboard_allowed(bullet, Some(17), &replaced));
        }
        assert!(world_billboard_allowed(ObjectTexture::ShpPage(3), Some(17), &replaced));
        for dir in ["N", "NE", "E", "SE", "S", "SW", "W", "NW"] {
            assert!(weapon_anim_replaced(&format!("MGUN-{dir}")));
        }
        assert!(weapon_anim_replaced("GUNFIRE"));
        assert!(!weapon_anim_replaced("MGUN-NORTH"));
        assert!(!weapon_anim_replaced("WAKE1"));
    }

    #[test]
    fn radar_swing_angle_oscillates_symmetrically_without_full_spin() {
        let mut min_ang = f32::INFINITY;
        let mut max_ang = f32::NEG_INFINITY;
        for step in 0..400 {
            let ang = radar_swing_angle(step as f32 * 0.05);
            min_ang = min_ang.min(ang);
            max_ang = max_ang.max(ang);
        }
        assert!(max_ang < std::f32::consts::FRAC_PI_2);
        assert!(min_ang > -std::f32::consts::FRAC_PI_2);
        assert!((max_ang + min_ang).abs() < 0.02);
        let at_piv = rotate_around_vxl_pivot(Vec3::new(3.15, 1.75, 0.0), 0.5)
            .transform_point3(Vec3::new(3.15, 1.75, 0.0));
        assert!((at_piv - Vec3::new(3.15, 1.75, 0.0)).length() < 1e-4);
    }

    #[test]
    fn native_occupied_facades_follow_occupancy_and_damage() {
        assert_eq!(occupied_facade("CACHIG03", 1, false, true).as_deref(), Some("CACHIG03_GARRISON"));
        assert!(occupied_facade("CACHIG03", 0, false, true).is_none());
        assert!(occupied_facade("CAHSE01", 3, true, true).is_none());
        assert!(occupied_facade("NABNKR", 1, false, true).is_none());
        assert!(occupied_facade("CAHSE02", 1, false, false).is_none());
        assert_eq!(infantry_rig("JJET"), "JUMPJET");
        assert_eq!(infantry_rig("ROCK"), "JUMPJET");
        assert_eq!(infantry_rig("LUNR"), "LUNR");
        assert_eq!(infantry_rig("PTROOP"), "YURI");
    }

    #[test]
    fn engineers_share_the_yuri_viewmodel_and_lunar_emitters_alternate() {
        for actor in ["ENGI", "ENGINEER", "SENGINEER", "YENGINEER"] {
            assert_eq!(infantry_viewmodel_actor(actor), "YENGINEER");
            assert_eq!(infantry_rig(actor), "YENGINEER");
        }
        let ports = Some((Vec3::NEG_X, Some(Vec3::X), None));
        let tip = |shot| pilot_launch_tip(Some(7), Some(7), Some(0), shot, ports);
        assert_eq!(tip(1), Some(Vec3::NEG_X));
        assert_eq!(tip(2), Some(Vec3::X));
        assert_eq!(tip(3), Some(Vec3::NEG_X));
    }

    #[test]
    fn naval_stealth_submerge_frac_submerges_while_lurking_and_surfaces_when_detected() {
        // Allied lurking sub stays half-submerged (0.48, clipped).
        let (frac, clip) = naval_stealth_submerge_frac(2, 10, 10, true, false);
        assert!((frac - 0.48).abs() < 1e-4 && clip);
        // Uncloaked sub is fully surfaced.
        assert_eq!(naval_stealth_submerge_frac(0, 0, 10, true, false), (0.0, false));
        // Enemy sub detected by observer sensors emerges fully out of water.
        assert_eq!(naval_stealth_submerge_frac(2, 10, 10, false, true), (0.0, false));
        // Transitioning dive interpolates smoothly.
        let (mid_frac, mid_clip) = naval_stealth_submerge_frac(1, 5, 10, true, false);
        assert!((mid_frac - 0.24).abs() < 1e-4 && mid_clip);
    }
}
