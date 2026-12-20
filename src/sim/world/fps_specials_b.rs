//! FPS special-unit adapters: track B (Yuri mind control, suicide units,
//! Crazy Ivan, Desolator, Terror Drone, Chrono Legionnaire and C4).
//!
//! The RTS command path reaches these mechanisms through the ordinary
//! weapon/mission owners (`capture_manager`, `bomb`, `combat::parasite`,
//! `temporal`, `c4_plant`, `deploy`). Standalone FPS input bypasses those
//! paths: `spawn_fps_bullet` resolves a warhead and applies damage directly,
//! so a MindControl / IvanBomb / Parasite / Temporal warhead is inert, and
//! `handle_fps_deploy` hard-codes the Chrono Legionnaire.
//!
//! This module is the one adapter the FPS entry points call. It classifies a
//! unit from its rules keys, routes left-click impact specials to the existing
//! owners, applies a `Suicide=` weapon's self-damage, plants C4 through
//! `c4_plant`, and teleports any `Teleporter=`/Teleport-locomotor unit through
//! `movement::teleport_movement` instead of the bespoke instant relocation.
//!
//! It owns no game state and reflects no decision the owners already make: it
//! only reproduces the FPS-specific entry (`FireAt` has no FPS caller) and the
//! `ToggleDeploy`/left-click dispatch. Native references live on the owners it
//! reaches; the entry points below cite the caller they stand in for.
//!
//! Wiring (the shared entry agent applies these; this module does not modify
//! `camera_3d.rs` or `world/mod.rs`):
//! - `camera_3d::handle_fps_deploy`: replace the `"CLEG"` branch with
//!   [`fps_deploy_action`]; `ChronoTeleport` calls [`fps_chrono_teleport_to`],
//!   every other arm keeps `Simulation::toggle_fps_deploy`.
//! - `camera_3d` held-key chrono step (`is_cleg`): replace with
//!   [`fps_unit_has_chrono_jump`].
//! - `camera_3d::handle_fps_fire`: call [`fps_click_action`] first; `PlantC4`
//!   calls [`Simulation::fps_plant_c4`], `Suicide` calls
//!   [`Simulation::fps_suicide_shot`] and consumes the click.
//! - `world::step_fps_bullets` entity-hit branch: call
//!   [`Simulation::fps_apply_special_hit`] before the ordinary damage arm and
//!   skip ordinary damage when it returns true. This generalizes the current
//!   Temporal-only branch.

#![allow(dead_code)]

use crate::map::entities::EntityCategory;
use crate::rules::locomotor_type::LocomotorKind;
use crate::rules::object_type::ObjectType;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::rules::warhead_type::WarheadType;
use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags, TargetKind};
use crate::sim::components::{DriveCoord, NavTargetRef};
use crate::sim::game_entity::GameEntity;
use crate::sim::intern::InternedId;
use crate::sim::mission::MissionId;
use crate::sim::mission::MissionType;
use crate::sim::projectile::{
    ProjectileCoord, ProjectileDetonation, ProjectileDetonationReason, ProjectilePayload,
    ProjectileTarget, SpecialDetonationAction, SpecialDetonationFlags, SpecialDetonationTarget,
    projectile_special_detonation_action,
};
use crate::sim::world::{FrameEffects, Simulation};

/// The left-click action an FPS-controlled unit takes when aiming at a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsClickAction {
    /// Ordinary projectile/weapon fire (no special arm).
    Fire,
    /// `Suicide=` weapon: the unit damages itself with `Strength` and the
    /// shot produces no bullet (`TechnoClass::FireAt 0x006FDDC0`).
    Suicide,
    /// `MindControl=` warhead: `CaptureManagerClass::CaptureUnit`.
    MindControl,
    /// `IvanBomb=` warhead: `BombListClass::Attach`.
    IvanBomb,
    /// `Parasite=` warhead: `ParasiteClass::AttachTo`.
    Parasite,
    /// `Temporal=` warhead: `TemporalClass::InitiateWarp`.
    Temporal,
    /// `C4=` infantryman over a `CanC4=` building: the Sabotage plant.
    PlantC4,
}

/// The deploy/`G` action an FPS-controlled unit takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsDeployAction {
    /// No deploy or teleport action.
    None,
    /// Infantry `Deployer=`/`DeployFire=` stance (`Simulation::toggle_fps_deploy`).
    InfantryDeploy,
    /// Unit `DeployFire=` arm, e.g. the Chaos Drone (`toggle_fps_deploy`).
    UnitDeployFire,
    /// Chrono teleport (`fps_chrono_teleport_to`).
    ChronoTeleport,
}

/// Immutable classification of one unit from rules keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpsSpecialProfile {
    /// The special arm selected by the currently effective weapon.
    pub click: FpsClickAction,
    /// The `G`/deploy route.
    pub deploy: FpsDeployAction,
    /// `Teleporter=` or a Teleport locomotor.
    pub chrono_teleport: bool,
    /// Direct-control sabotage, including the Chrono Commando's FakeC4.
    pub c4: bool,
}

/// `Teleporter=` (`TechnoType+0xCD4`) or a Teleport locomotor
/// (`{4A582747-9839-11d1-B709-00A024DDAFD1}`). Stock: `CLEG`, `CCOMAND`,
/// `CIVAN`, `CMIN`, `CMON`, `SMON`.
pub fn fps_unit_can_chrono_teleport(object: &ObjectType) -> bool {
    object.teleporter || object.locomotor == LocomotorKind::Teleport
}

/// Stock CCOMAND deliberately uses Secondary=FakeC4 instead of C4=yes.
/// Keep this exception local to direct control; RTS uses the secondary weapon.
fn chrono_c4(object: &ObjectType) -> bool {
    object.id.eq_ignore_ascii_case("CCOMAND")
        && object
            .weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY)
            .is_some_and(|name| name.eq_ignore_ascii_case("FakeC4"))
}

pub(super) fn has_c4(entity: &GameEntity, object: &ObjectType, rules: &RuleSet) -> bool {
    if chrono_c4(object) {
        return true;
    }
    if rules.ares_form() {
        crate::sim::combat::veterancy::holds_c4(entity.veterancy.rank_kind(), object)
    } else {
        object.c4
    }
}

/// The weapon the FPS fire path selects: the deployed secondary for an
/// infantryman in a deploy action, else the primary. Mirrors
/// `spawn_fps_bullet`'s `use_deployed_secondary`.
fn fps_click_weapon<'r>(
    entity: &GameEntity,
    object: &'r ObjectType,
    rules: &'r RuleSet,
) -> Option<&'r crate::rules::weapon_type::WeaponType> {
    let deployed = entity.category() == EntityCategory::Infantry
        && (entity.is_fully_deployed() || entity.infantry_deploy_doing());
    let name = if deployed {
        crate::sim::combat::combat_weapon::secondary_for_tier(object, entity.veterancy.rank())
            .or_else(|| object.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
    } else {
        crate::sim::combat::combat_weapon::primary_for_tier(object, entity.veterancy.rank())
            .or_else(|| object.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
    }?;
    rules.weapon(name)
}

fn click_special(
    weapon: Option<&crate::rules::weapon_type::WeaponType>,
    rules: &RuleSet,
) -> FpsClickAction {
    if weapon.is_some_and(|weapon| weapon.suicide) {
        return FpsClickAction::Suicide;
    }
    let Some(warhead) = weapon
        .and_then(|weapon| weapon.warhead.as_deref())
        .and_then(|name| rules.warhead(name))
    else {
        return FpsClickAction::Fire;
    };
    match projectile_special_detonation_action(
        SpecialDetonationFlags::of(warhead),
        SpecialDetonationTarget::default(),
    ) {
        SpecialDetonationAction::MindControl => FpsClickAction::MindControl,
        SpecialDetonationAction::IvanBomb => FpsClickAction::IvanBomb,
        SpecialDetonationAction::Parasite => FpsClickAction::Parasite,
        SpecialDetonationAction::Temporal => FpsClickAction::Temporal,
        _ => FpsClickAction::Fire,
    }
}

/// The `G` route for one live unit.
pub fn fps_deploy_action(sim: &Simulation, id: u64, rules: &RuleSet) -> FpsDeployAction {
    fps_special_profile(sim, id, rules).map_or(FpsDeployAction::None, |profile| profile.deploy)
}

/// Whether one live unit can use the FPS chrono-jump path.
pub fn fps_unit_has_chrono_jump(sim: &Simulation, id: u64, rules: &RuleSet) -> bool {
    sim.substrate.entities.get(id)
        .and_then(|entity| sim.object_type(entity.type_ref(), rules))
        .is_some_and(fps_unit_can_chrono_teleport)
}

/// Recovery time for one direct WASD chrono-walking step, scaled by the
/// distance crossed. Short hops stay near a quarter second; a long blink
/// approaches the 1.8 s ceiling. `distance_cells` is cell-space distance and
/// non-finite or tiny values fall back to the half-cell floor.
pub fn fps_chrono_walk_cooldown_secs(distance_cells: f32) -> f64 {
    (0.22 + f64::from(distance_cells.max(0.5)) * 0.14).clamp(0.25, 1.8)
}

/// Whether a MindControl warhead may belong to `controller` for `target`.
///
/// Enforces the warhead's `Verses` against the target's armour
/// (`WarheadTypeClass+0xA0`, the `GetFireError` check the FPS path otherwise
/// skips), and refuses FPS building capture for plain `YURI` even on
/// simplified fixtures. Custom psychic units/warheads and `YURIPR` use pure
/// `Verses` admission for structures.
pub fn fps_mind_control_admits(
    sim: &Simulation,
    controller: u64,
    target: u64,
    warhead: &WarheadType,
    rules: &RuleSet,
) -> bool {
    let (Some(controller_entity), Some(target_entity)) = (
        sim.substrate.entities.get(controller),
        sim.substrate.entities.get(target),
    ) else {
        return false;
    };
    let Some(target_object) = sim.object_type(target_entity.type_ref(), rules) else {
        return false;
    };
    if !warhead
        .interaction(target_object.armor_id())
        .can_fire()
    {
        return false;
    }
    if target_entity.category() != EntityCategory::Structure {
        return true;
    }
    !sim.interner
        .resolve(controller_entity.type_ref())
        .eq_ignore_ascii_case("YURI")
}

/// Classify a live unit. `None` for a retired id or an unreadable type.
pub fn fps_special_profile(
    sim: &Simulation,
    id: u64,
    rules: &RuleSet,
) -> Option<FpsSpecialProfile> {
    let entity = sim.substrate.entities.get(id)?;
    let object = sim.object_type(entity.type_ref(), rules)?;
    let click = click_special(fps_click_weapon(entity, object, rules), rules);
    let chrono_teleport = fps_unit_can_chrono_teleport(object);
    // Only a `Teleporter=` harvester (`CMIN`) uses `G` for a return warp.
    // Chrono Legionnaires, Chrono Ivans and the Chrono Commando keep
    // `chrono_teleport` for the direct WASD teleport-walking path, but `G`
    // must not point-teleport them to the crosshair.
    let deploy = if object.teleporter && object.harvester {
        FpsDeployAction::ChronoTeleport
    } else if entity.category() == EntityCategory::Infantry && object.deployer {
        FpsDeployAction::InfantryDeploy
    } else if matches!(
        entity.category(),
        EntityCategory::Unit | EntityCategory::Aircraft
    ) && object.deploy_fire
        && !object.is_simple_deployer
        && object.passengers < 1
    {
        FpsDeployAction::UnitDeployFire
    } else {
        FpsDeployAction::None
    };
    Some(FpsSpecialProfile {
        click,
        deploy,
        chrono_teleport,
        c4: has_c4(entity, object, rules),
    })
}

/// Whether `target` is a building C4 may be planted on: `CanC4=`, alive, not
/// dying/selling, not `InvisibleInGame=`, not invulnerable. The same gates as
/// `Command::PlantC4` (`world_commands.rs`, `InfantryExt::GetInfiltrateAction`).
pub fn fps_c4_target_admits(sim: &Simulation, saboteur: u64, target: u64, rules: &RuleSet) -> bool {
    let (Some(attacker), Some(building)) = (
        sim.substrate.entities.get(saboteur),
        sim.substrate.entities.get(target),
    ) else {
        return false;
    };
    if !attacker.lifecycle.object_alive() || attacker.lifecycle.in_limbo() {
        return false;
    }
    let (Some(attacker_type), Some(building_type)) = (
        sim.object_type(attacker.type_ref(), rules),
        sim.object_type(building.type_ref(), rules),
    ) else {
        return false;
    };
    if !has_c4(attacker, attacker_type, rules) {
        return false;
    }
    if (chrono_c4(attacker_type) || matches!(attacker_type.id.as_str(), "SEAL" | "GHOST"))
        && crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim.house_alliances),
            &sim.interner,
            attacker.owner(),
            building.owner(),
        )
    {
        return false;
    }
    if building.category() != EntityCategory::Structure
        || !building.lifecycle.object_alive()
        || building.death.is_dying()
    {
        return false;
    }
    if !building_type.can_c4 || building_type.invisible_in_game {
        return false;
    }
    // A charge already ticking on this building cannot be re-planted; without
    // this the held-fire FPS path would repeat the Sabotage assignment every
    // shot interval.
    if building.building.pending_c4_detonation.pending().is_some() {
        return false;
    }
    if building.mission.effective().known() == Some(MissionType::Selling) {
        return false;
    }
    !crate::sim::superweapon::invulnerability::is_invulnerable(
        building.invulnerability.as_ref(),
        sim.session.binary_frame(),
    )
}

/// The target-dependent click action: C4 over an admissible building takes
/// priority over the unit's ordinary weapon; otherwise the profile's special.
pub fn fps_click_action(
    sim: &Simulation,
    id: u64,
    target: Option<u64>,
    rules: &RuleSet,
) -> FpsClickAction {
    let Some(profile) = fps_special_profile(sim, id, rules) else {
        return FpsClickAction::Fire;
    };
    if profile.c4 && target.is_some_and(|target| fps_c4_target_admits(sim, id, target, rules)) {
        return FpsClickAction::PlantC4;
    }
    profile.click
}

/// Centers of the five barrel ends measured on the retail BFRT voxel mesh,
/// in body-local VXL coordinates. Cargo order follows AlternateFLH0..4
/// (InfantryClass::GetFLH @ 0x00523250). The original 2D offsets put the
/// rear pair beyond the barrel ends when applied directly to the 3D mesh.
pub fn battle_fortress_port_vxl(port: usize) -> Option<[f32; 3]> {
    [
        [8.28, 30.83, 19.82],
        [8.28, -31.77, 19.82],
        [-15.37, 30.83, 16.84],
        [-15.37, -31.77, 16.84],
        [35.88, -0.47, 23.29],
    ]
    .get(port)
    .copied()
}

const VOXELS_PER_CELL: f32 = 30.0 * std::f32::consts::SQRT_2;

/// Sample the transport at firing time, including repeat shots while moving.
/// The driver's cached camera ray supplies the aim point only.
fn transport_body_world(sim: &Simulation, hull: &GameEntity, rules: &RuleSet) -> glam::Mat4 {
    use crate::map::terrain::ELEVATION_TO_WORLD;
    use crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS;
    use glam::{Mat4, Vec3, Vec4};

    let terrain = sim.resolved_terrain.as_ref();
    let loc = crate::sim::movement::ground_pose::object_location(hull, terrain);
    let center = Vec3::new(
        loc.x as f32 / 256.0,
        loc.z as f32 / GROUND_LEVEL_HEIGHT_LEPTONS as f32 * ELEVATION_TO_WORLD,
        loc.y as f32 / 256.0,
    );
    let slope = terrain
        .and_then(|grid| grid.cell(hull.position.rx(), hull.position.ry()))
        .filter(|_| !hull.on_bridge())
        .map_or(0, |cell| cell.slope_type);
    let facing = hull.body_facing.current(sim.session.binary_frame());
    let pose = crate::map::voxel_pose::ground_locomotor_matrix(
        slope,
        None,
        crate::util::direction_tables::step32_from_facing16(facing),
        hull.rocking.as_ref().map_or([0.; 2], |r| r.angles_native()),
        rules
            .object_voxel_half_sizes(sim.interner.resolve(hull.type_ref()))
            .unwrap_or_default(),
    );
    // VXL +Y is map north, +Z is up. One cell spans 30√2 voxels.
    let scale = 1.0 / VOXELS_PER_CELL;
    Mat4::from_cols(
        Vec4::X * scale,
        -Vec4::Z * scale,
        Vec4::Y * scale,
        center.extend(1.0),
    ) * pose
}

/// One passenger's co-fired shot out of an `OpenTopped=` transport (`BFRT`):
/// presentation and the FPS fire path consume this instead of reaching into
/// the cargo hold themselves.
#[derive(Debug, Clone)]
pub struct FpsOpenToppedShot {
    /// The firing passenger's stable id.
    pub passenger_id: u64,
    /// Muzzle in world cells at this shot's launch.
    pub origin: [f32; 3],
    pub weapon_name: String,
    pub warhead_name: String,
    pub projectile_name: String,
    pub damage: i32,
    /// Warhead `CellSpread=` in cells.
    pub cell_spread: f32,
    /// Weapon `Range=` in cells.
    pub range_cells: f32,
    pub rof_ticks: u16,
    pub color: [f32; 3],
    pub is_beam: bool,
    pub is_electric: bool,
}

/// A capability query needs the same weapon choices as actual fire, but
/// must not build muzzle matrices or allocate a full volley per frame.
fn passenger_weapon<'r>(
    sim: &Simulation,
    passenger_id: u64,
    airborne: bool,
    rules: &'r RuleSet,
) -> Option<(&'r crate::rules::weapon_type::WeaponType, Option<&'r WarheadType>)> {
    let passenger = sim.substrate.entities.get(passenger_id)?;
    // Embarked riders are in Limbo by design.
    if !passenger.is_object_alive() || passenger.health.current() <= 0 {
        return None;
    }
    let object = sim.object_type(passenger.type_ref(), rules)?;
    if object.engineer {
        return None;
    }
    let rank = passenger.veterancy.rank();
    let primary = || crate::sim::combat::combat_weapon::primary_for_tier(object, rank);
    let name = if airborne
        || object.open_transport_weapon == 1
        || (object.open_transport_weapon < 0 && object.deployer)
    {
        crate::sim::combat::combat_weapon::secondary_for_tier(object, rank).or_else(primary)
    } else {
        primary()
    }?;
    let weapon = rules.weapon(name)?;
    let warhead = weapon.warhead.as_deref().and_then(|name| rules.warhead(name));
    (weapon.damage > 0 && !warhead.is_some_and(|wh| wh.bomb_disarm)).then_some((weapon, warhead))
}

pub(super) fn armed_passenger(sim: &Simulation, hull: &GameEntity, rules: &RuleSet) -> bool {
    hull.passenger_role().cargo().is_some_and(|cargo| {
        cargo.passengers().iter().any(|&id| {
            passenger_weapon(sim, id, false, rules).is_some()
                || passenger_weapon(sim, id, true, rules).is_some()
        })
    })
}

/// The shots a `BFRT`-style `OpenTopped=yes` transport's passengers can add
/// to the driver's shot. Ground fire uses each passenger's primary weapon; AA
/// fire (`aim_airborne`) uses its secondary. Unarmed passengers (a pure
/// Engineer) and zero-damage weapons are skipped.
pub fn fps_open_topped_passenger_shots(
    sim: &Simulation,
    transport_id: u64,
    aim_airborne: bool,
    rules: &RuleSet,
) -> Vec<FpsOpenToppedShot> {
    let Some(transport) = sim.substrate.entities.get(transport_id) else {
        return Vec::new();
    };
    let Some(transport_object) = sim.object_type(transport.type_ref(), rules) else {
        return Vec::new();
    };
    if !transport_object.open_topped {
        return Vec::new();
    }
    let Some(cargo) = transport.passenger_role().cargo() else {
        return Vec::new();
    };
    let mut shots = Vec::new();
    let mut body_world = None;
    for (port, &passenger_id) in cargo.passengers().iter().enumerate() {
        let Some((weapon, warhead)) = passenger_weapon(sim, passenger_id, aim_airborne, rules) else {
            continue;
        };
        let body = body_world.get_or_insert_with(|| transport_body_world(sim, transport, rules));
        let muzzle = if transport_object.id.eq_ignore_ascii_case("BFRT")
            && let Some(tip) = battle_fortress_port_vxl(port)
        {
            glam::Vec3::from_array(tip)
        } else {
            let flh = transport_object.alternate_fire_flh(port);
            let height = if flh == Default::default() {
                // No authored port. Keep the fallback on the deck above terrain.
                0.55
            } else {
                flh.height as f32 * crate::map::terrain::ELEVATION_TO_WORLD
                    / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32
            };
            glam::Vec3::new(flh.forward as f32 / 256.0, flh.lateral as f32 / 256.0, height)
                * VOXELS_PER_CELL
        };
        let (color, is_beam, is_electric) = open_topped_shot_style(weapon, warhead);
        shots.push(FpsOpenToppedShot {
            passenger_id,
            origin: body.transform_point3(muzzle).to_array(),
            weapon_name: weapon.id.clone(),
            warhead_name: weapon.warhead.clone().unwrap_or_default(),
            projectile_name: weapon.projectile.clone().unwrap_or_default(),
            damage: weapon.damage,
            cell_spread: warhead.map_or(0.0, |warhead| warhead.cell_spread_f64 as f32),
            range_cells: weapon.range_leptons as f32 / 256.0,
            rof_ticks: u16::try_from(weapon.rof.max(0)).unwrap_or(u16::MAX),
            color,
            is_beam,
            is_electric,
        });
    }
    shots
}

/// FPS tracer style for an open-topped passenger weapon, mirroring the
/// gunner/beam colours the 3D view already uses.
fn open_topped_shot_style(
    weapon: &crate::rules::weapon_type::WeaponType,
    warhead: Option<&WarheadType>,
) -> ([f32; 3], bool, bool) {
    let is_temporal = warhead.is_some_and(|warhead| warhead.temporal);
    let is_electric = weapon.is_electric_bolt;
    let is_beam = is_electric
        || is_temporal
        || weapon.is_laser
        || weapon.is_big_laser
        || weapon.disk_laser
        || weapon.is_rad_beam
        || weapon.is_mag_beam
        || weapon.is_sonic
        || weapon.is_railgun;
    let color = if is_electric {
        [0.45, 0.80, 1.0]
    } else if is_temporal {
        [0.25, 0.85, 1.0]
    } else if weapon.is_rad_beam || weapon.rad_level > 0 {
        [0.32, 1.0, 0.35]
    } else if is_beam {
        [0.35, 0.92, 1.0]
    } else {
        [1.0, 0.78, 0.28]
    };
    (color, is_beam, is_electric)
}

/// Build the `BulletClass::DetonateAtCoord` detonation an FPS bullet hit
/// represents. FPS bullets are not in the projectile store, so
/// `ProjectileStore::current_detonation` returns this request unchanged.
fn fps_detonation(
    shooter: u64,
    target: Option<u64>,
    warhead: InternedId,
    damage: i32,
    weapon: Option<InternedId>,
    impact_world: [f32; 3],
) -> ProjectileDetonation {
    let coord = ProjectileCoord::new(
        (impact_world[0] * 256.0).round() as i32,
        (impact_world[2] * 256.0).round() as i32,
        0,
    );
    ProjectileDetonation {
        projectile_id: 0,
        source_id: shooter,
        target: target.map_or(ProjectileTarget::None, ProjectileTarget::Entity),
        impact: coord,
        payload: ProjectilePayload::new(damage, warhead, None, false).with_installed_weapon(weapon),
        reason: ProjectileDetonationReason::ReachedTarget,
    }
}

/// `HouseClass::IsAlliedWith @ 0x004F9A50` over two live entities' houses;
/// a missing entity is not an ally.
fn fps_entities_allied(sim: &Simulation, first: u64, second: u64) -> bool {
    let (Some(first), Some(second)) = (
        sim.substrate.entities.get(first),
        sim.substrate.entities.get(second),
    ) else {
        return false;
    };
    let (a, b) = (first.owner(), second.owner());
    a == b || sim.house_alliances.is_allied(&sim.interner, a, b)
}

impl Simulation {
    /// Apply the `DetonateAtCoord` special arm a warhead selects to one FPS
    /// bullet hit. Returns true when the arm claimed the impact, so the caller
    /// must skip its ordinary damage arm (native: every special arm returns
    /// before `Apply_area_damage` at `0x00469AA4`).
    ///
    /// `weapon` installs the planting weapon for the Ares IvanBomb arm; stock
    /// ignores it. `force_fire` is the `Ctrl` override: ally-safe arms
    /// (`MindControl`, `Temporal`, `Parasite`) refuse an allied target unless
    /// the player explicitly forced the shot. `IvanBomb` is always allowed to
    /// attach, allied or not, as Crazy Ivan can bomb friendly targets.
    pub fn fps_apply_special_hit(
        &mut self,
        shooter: u64,
        target: Option<u64>,
        warhead_name: &str,
        damage: i32,
        weapon_name: Option<&str>,
        impact_world: [f32; 3],
        force_fire: bool,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some(warhead) = rules.warhead(warhead_name) else {
            return false;
        };
        let ally = target.is_some_and(|id| fps_entities_allied(self, shooter, id));
        let target_is_unit = target
            .and_then(|id| self.substrate.entities.get(id))
            .is_some_and(|entity| entity.category() == EntityCategory::Unit);
        let action = projectile_special_detonation_action(
            SpecialDetonationFlags::of(warhead),
            SpecialDetonationTarget {
                is_unit: target_is_unit,
            },
        );
        let warhead_ref = self.interner.intern(warhead_name);
        // A stock IvanBomb ignores the weapon; the Ares arm needs the
        // planting weapon. Fall back to the shooter's primary when the FPS
        // caller has no weapon name.
        let auto_weapon = self.substrate.entities.get(shooter).and_then(|entity| {
            let object = self.object_type(entity.type_ref(), rules)?;
            crate::sim::combat::combat_weapon::primary_for_tier(object, entity.veterancy.rank())
                .map(str::to_owned)
        });
        let weapon_ref = weapon_name
            .map(|name| self.interner.intern(name))
            .or_else(|| auto_weapon.map(|name| self.interner.intern(&name)));
        let detonation = || {
            fps_detonation(
                shooter,
                target,
                warhead_ref,
                damage,
                weapon_ref,
                impact_world,
            )
        };
        match action {
            SpecialDetonationAction::MindControl => {
                let Some(target_id) = target else {
                    return true;
                };
                // Never mind-control an ally by accident. Force fire (Ctrl)
                // still goes through CaptureUnit's own owner gate.
                if ally && !force_fire {
                    return false;
                }
                if !fps_mind_control_admits(self, shooter, target_id, warhead, rules) {
                    return false;
                }
                self.mind_control_detonation(detonation(), rules, registry, effects);
                true
            }
            SpecialDetonationAction::IvanBomb => {
                if rules.ares_form() {
                    self.ares_ivan_bomb_detonation(&detonation(), rules);
                } else {
                    self.bomb_attach(shooter, target, None, rules);
                }
                true
            }
            SpecialDetonationAction::Parasite => {
                let Some(target_id) = target else {
                    return false;
                };
                if ally && !force_fire {
                    return false;
                }
                // Only a non-infantry host admits the drone. Anything else
                // (an infantryman, an already-infected or non-parasiteable
                // unit) falls through to the caller's ordinary lethal melee
                // slice instead of claiming the hit for zero damage.
                let infantry = self
                    .substrate
                    .entities
                    .get(target_id)
                    .is_some_and(|entity| entity.category() == EntityCategory::Infantry);
                if infantry || !self.parasite_can_infect(shooter, Some(target_id), rules) {
                    return false;
                }
                if self
                    .substrate
                    .entities
                    .get(shooter)
                    .is_some_and(|entity| !entity.lifecycle.in_limbo())
                {
                    self.techno_limbo_with_context(
                        shooter,
                        super::UninitContext::new(rules).with_effects(effects),
                    );
                }
                self.parasite_attach(shooter, Some(target_id), rules, effects);
                true
            }
            SpecialDetonationAction::Temporal => {
                if ally && !force_fire {
                    return false;
                }
                let target = target.map_or(
                    crate::sim::temporal::TemporalShotTarget::None,
                    crate::sim::temporal::TemporalShotTarget::Object,
                );
                self.temporal_detonation(shooter, target, rules, registry, effects);
                true
            }
            // Locomotor (Magnetron) has its own FPS path; the remaining arms
            // are not used by the units in this track.
            _ => false,
        }
    }

    /// `TechnoClass::FireAt`'s Suicide arm (`0x006FDDC0`) for the FPS fire
    /// path: a `Suicide=` weapon damages its owner for `Strength` with the
    /// C4 warhead and launches no bullet. Returns true when the click was
    /// consumed.
    pub fn fps_suicide_shot(
        &mut self,
        shooter: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some((strength, suicide)) = self.substrate.entities.get(shooter).and_then(|entity| {
            let object = self.object_type(entity.type_ref(), rules)?;
            let weapon = fps_click_weapon(entity, object, rules);
            Some((object.strength, weapon.is_some_and(|weapon| weapon.suicide)))
        }) else {
            return false;
        };
        if !suicide {
            return false;
        }
        let c4 = self.interner.intern(&rules.bridge_warheads.c4_name);
        let event = EntityDamageEvent::direct_receiver(
            shooter,
            strength,
            0,
            RAD_NO_ATTACKER,
            None,
            c4,
            ReceiverCallFlags {
                ignore_defenses: true,
                arg6: false,
            },
        );
        self.commit_direct_damage_receiver(rules, registry, event, effects);
        true
    }

    /// FPS sabotage uses the nearest edge of the foundation for both click and F.
    /// Ordinary C4 infantry still enter the cell via Sabotage. FakeC4 uses the
    /// same trigger, flash, fuse and attribution without teleporting inside.
    pub fn fps_plant_c4(
        &mut self,
        saboteur: u64,
        building: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        if !fps_c4_target_admits(self, saboteur, building, rules)
            || !super::fps_units_allied::c4_in_reach(self, rules, saboteur, building)
        {
            return false;
        }
        let arrival = if self
            .substrate
            .entities
            .get(saboteur)
            .and_then(|unit| self.object_type(unit.type_ref(), rules))
            .is_some_and(chrono_c4)
        {
            self.plant_c4_on_building(saboteur, building, rules, registry, effects)
        } else {
            let Some(cell) =
                super::fps_units_allied::nearest_foundation_cell(self, rules, saboteur, building)
            else {
                return false;
            };
            super::fps_units_allied::move_to_cell(self, saboteur, cell);
            let frame = self.session.binary_frame();
            if self
                .substrate
                .mission_assign_exact(
                    saboteur,
                    MissionId::from_known(MissionType::Sabotage),
                    frame,
                )
                .is_err()
                || self
                    .assign_destination_represented(
                        saboteur,
                        Some(NavTargetRef::object(building)),
                        rules,
                        effects,
                    )
                    .is_err()
            {
                return false;
            }
            self.infantry_per_cell_c4(saboteur, rules, registry, effects)
        };
        arrival.is_ok()
            && self.substrate.entities.get(building).is_some_and(|building| {
                building.building.pending_c4_detonation.pending().is_some()
            })
    }

    /// If an FPS-piloted Terror Drone (`DRON`) is currently inside a vehicle via
    /// [`FootParasite`], return that live host entity so the FPS camera can ride
    /// along instead of ejecting to Ghost spectator.
    pub fn fps_parasite_host(&self, drone_id: u64) -> Option<u64> {
        let drone = self.substrate.entities.get(drone_id)?;
        if !drone.lifecycle.object_alive() || !drone.lifecycle.in_limbo() {
            return None;
        }
        self.substrate.entities.values().find_map(|victim| {
            let vid = victim.stable_id();
            (vid != drone_id
                && victim.lifecycle.object_alive()
                && !victim.lifecycle.in_limbo()
                && victim.health.current() > 0
                && victim.parasite.eater() == Some(drone_id))
            .then_some(vid)
        })
    }

    /// Fire a `DeployFire=` infantryman's `AreaFire=` deploy weapon (e.g.
    /// Yuri's `PsiWave`, Yuri Prime's `SuperPsiWave`, or Desolator's
    /// `RadEruptionWeapon`) at its own cell through the existing
    /// `FireSubject`/`commit_fire_visit` owners.
    pub(crate) fn fps_fire_deploy_area_weapon(
        &mut self,
        id: u64,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some((weapon_index, at)) = self
            .substrate
            .entities
            .get(id)
            .filter(|e| {
                e.category() == EntityCategory::Infantry
                    && e.lifecycle.object_alive()
                    && !e.lifecycle.in_limbo()
            })
            .and_then(|actor| {
                let object = self.object_type(actor.type_ref(), rules)?;
                if !object.deployer || !object.deploy_fire {
                    return None;
                }
                let (idx, deployed) = crate::sim::combat::combat_weapon::deploy_weapon(
                    object,
                    actor.veterancy.rank(),
                );
                let (wname, _) = deployed?;
                let weapon = rules.weapon(wname)?;
                if !weapon.area_fire {
                    return None;
                }
                let at = self.own_map_cell(id)?;
                Some((idx, at))
            })
        else {
            return false;
        };
        let target = TargetKind::Cell(at.0, at.1);
        let Some(actor) = self.substrate.entities.get(id) else {
            return false;
        };
        let Some(object) = self.object_type(actor.type_ref(), rules) else {
            return false;
        };
        let error = crate::sim::combat::fire_error_world::FireSubject {
            world: self,
            rules,
            fog: None,
            firer: actor,
            obj: object,
            target: Some(target),
            weapon_index,
        }
        .fire_error(true);
        if error != crate::sim::combat::fire_error::FireError::Ok {
            return false;
        }
        let _ = self.commit_fire_visit(
            crate::sim::combat::world_fire::FireVisit::Direct {
                id,
                target,
                weapon_index,
            },
            rules,
            overlay_registry,
            effects,
        );
        let _ = self.infantry_do_action(id, 29, false, rules, effects);
        true
    }

    /// Maintain the FPS-piloted deployed infantry's continuous `DeployFire=`
    /// radiation aura (`DESO`), since `dispatch_foot_mission` deliberately
    /// skips the piloted entity.
    pub(crate) fn step_fps_deployed_infantry(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        let Some(id) = self.fps_controlled_entity else {
            return;
        };
        let should_erupt = self
            .substrate
            .entities
            .get(id)
            .filter(|e| {
                e.category() == EntityCategory::Infantry
                    && e.lifecycle.object_alive()
                    && !e.lifecycle.in_limbo()
                    && e.infantry_deploy_doing()
            })
            .and_then(|actor| {
                let object = self.object_type(actor.type_ref(), rules)?;
                let is_desolator = if rules.ares_form() {
                    object.techno_combat().roles().is_desolator()
                } else {
                    object.immune_to_radiation
                };
                if !object.deployer || !object.deploy_fire || !is_desolator {
                    return None;
                }
                let (_, deployed) = crate::sim::combat::combat_weapon::deploy_weapon(
                    object,
                    actor.veterancy.rank(),
                );
                let (wname, _) = deployed?;
                let weapon = rules.weapon(wname)?;
                if !weapon.area_fire {
                    return None;
                }
                let at = self.own_map_cell(id)?;
                let below = self.radiation.site_at(at).is_none_or(|site| {
                    crate::sim::radiation::RadiationState::current_site_level(site)
                        < weapon.rad_level / 3
                });
                Some(below)
            })
            .unwrap_or(false);
        if should_erupt {
            let _ = self.fps_fire_deploy_area_weapon(id, rules, overlay_registry, effects);
        }
    }

    /// Resolve an FPS `G` teleport for any `Teleporter=`/Teleport-locomotor
    /// unit through the native Teleport state machine
    /// (`teleport_move_to`, which starts the relocation and its ChronoDelay).
    /// Returns the destination for the tracer.
    pub fn fps_chrono_teleport_to(
        &mut self,
        id: u64,
        target_wx: f32,
        target_wz: f32,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> Result<[f32; 3], &'static str> {
        let Some((object_ok, category)) = self
            .substrate
            .entities
            .get(id)
            .filter(|entity| {
                entity.lifecycle.object_alive()
                    && !entity.lifecycle.in_limbo()
                    && entity.health.current() > 0
            })
            .and_then(|entity| {
                Some((
                    fps_unit_can_chrono_teleport(self.object_type(entity.type_ref(), rules)?),
                    entity.category(),
                ))
            })
        else {
            return Err("当前单位已失效");
        };
        if !object_ok || category == EntityCategory::Structure {
            return Err("当前单位不支持超时空传送");
        }
        if !target_wx.is_finite() || !target_wz.is_finite() {
            return Err("无效的传送目标");
        }
        let rx = target_wx.floor() as i32;
        let ry = target_wz.floor() as i32;
        let (width, height, ground_y) = {
            let Some(terrain) = self.resolved_terrain.as_ref() else {
                return Err("地形未就绪");
            };
            if rx < 0
                || ry < 0
                || rx >= i32::from(terrain.width())
                || ry >= i32::from(terrain.height())
            {
                return Err("目标超出地图边界");
            }
            let Some(cell) = terrain.cell(rx as u16, ry as u16) else {
                return Err("无效目标格");
            };
            if matches!(
                cell.land_type,
                x if x == crate::rules::terrain_rules::LandType::Water as u8
                    || x == crate::rules::terrain_rules::LandType::Rock as u8
                    || x == crate::rules::terrain_rules::LandType::Wall as u8
            ) {
                return Err("目标格不可着陆");
            }
            (
                terrain.width(),
                terrain.height(),
                f32::from(cell.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD,
            )
        };
        let _ = (width, height);
        let requested = DriveCoord {
            x: (target_wx * 256.0).round() as i32,
            y: (target_wz * 256.0).round() as i32,
            z: 0,
        };
        match self.teleport_move_to(id, requested, rules, false, None, effects) {
            Ok(true) => Ok([target_wx, ground_y + 0.35, target_wz]),
            Ok(false) => Err("当前状态无法超时空传送（冷却或不可达）"),
            Err(_) => Err("超时空传送解析失败"),
        }
    }
}

/// Convenience for callers that only have a type: whether the unit's rules
/// carry a `Suicide=` weapon (Terrorist / Demolition Truck).
pub fn fps_type_has_suicide_weapon(rules: &RuleSet, object: &ObjectType, rank: u16) -> bool {
    crate::sim::combat::combat_weapon::primary_for_tier(object, rank)
        .and_then(|name| rules.weapon(name))
        .is_some_and(|weapon| weapon.suicide)
}

/// The warhead name an FPS hit should hand to
/// [`Simulation::fps_apply_special_hit`], if any.
pub fn fps_warhead_of<'r>(
    rules: &'r RuleSet,
    weapon: Option<&crate::rules::weapon_type::WeaponType>,
) -> Option<&'r WarheadType> {
    weapon
        .and_then(|weapon| weapon.warhead.as_deref())
        .and_then(|name| rules.warhead(name))
}

/// `TargetKind` for an FPS entity hit, retained for callers that only have a
/// stable id.
pub fn fps_entity_target(id: u64) -> TargetKind {
    TargetKind::Entity(id)
}

#[cfg(all(test, tests_sim_world_c_o))]
mod tests {
    use super::*;
    use crate::rules::art_data::ArtRegistry;
    use crate::rules::infantry_sequence::NATIVE_SEQUENCE_NAMES;
    use crate::rules::ini_parser::IniFile;
    use crate::sim::arena_fixture::rival_arena;

    const INI: &str = "\
[General]
AICaptureNormal=75,5,5,15
AICaptureWounded=15,40,40,5
AICaptureLowPower=15,5,75,5
AICaptureLowMoney=15,75,5,5
AICaptureLowMoneyMark=2000
AICaptureWoundedMark=.25
[CombatDamage]
C4Warhead=Super
OverloadCount=3,6,10,50
OverloadDamage=0,50,100,500
OverloadFrames=30,60,60,60
[AudioVisual]
YuriMindControlSound=YuriMindControl
MindClearedSound=MindCleared
[Radiation]
RadLevelFactor=0.2
RadColor=0,255,0
RadSiteWarhead=RadSite
[InfantryTypes]
0=YURI
1=IVAN
2=DESO
3=DRON
4=CLEG
5=SEAL
6=CIVAN
7=CCOMAND
8=TERROR
9=YURIPR
10=GGI
11=ENGINEER
12=SNIPE
13=CUSTOMPSY
[VehicleTypes]
0=MIND
1=HTNK
2=DTRUCK
3=BFRT
[BuildingTypes]
0=LAB
[Warheads]
0=Controller
1=Super
2=IvanWH
3=RadBeamWH
4=RadEruptionWH
5=ParasiteWH
6=TemporalWH
7=SA
8=RadSite
9=PsiPulse
10=SuperMindControlWH
11=SuperPsiPulse
12=RedEyeWH
13=ZeroWH
14=CustomPsyWH
15=SplashWH
16=BombDisarm
[Projectiles]
0=Invisible
1=AAHeatSeeker
[YURI]
Strength=100
Speed=4
Sight=6
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Deployer=yes
DeployFire=yes
UndeployDelay=150
Primary=MindControl
Secondary=PsiWave
[YURIPR]
Strength=150
Speed=4
Sight=6
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Deployer=yes
DeployFire=yes
UndeployDelay=150
Primary=SuperMindControl
Secondary=SuperPsiWave
[GGI]
Strength=100
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=MP5
Secondary=RedEye2
[ENGINEER]
Strength=75
Speed=4
Engineer=yes
Primary=DefuseKit
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
[DefuseKit]
Damage=1
Range=1.5
Projectile=Invisible
Warhead=BombDisarm
[BombDisarm]
BombDisarm=yes
[IVAN]
Strength=100
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=IvanBombGun
[CIVAN]
Strength=100
Speed=4
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
Primary=IvanBombGun
[DESO]
Strength=200
Speed=4
Sight=6
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Deployer=yes
DeployFire=yes
DeployFireWeapon=1
ImmuneToRadiation=yes
Primary=RadBeamWeapon
Secondary=RadEruptionWeapon
[DRON]
Strength=100
Speed=8
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
Primary=DroneJump
[CLEG]
Strength=100
Speed=4
Sight=6
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
Primary=NeutronRifle
[SEAL]
Strength=125
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
C4=yes
Primary=MP5
[CCOMAND]
Strength=125
Speed=4
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
Primary=ChronoMP5
Secondary=FakeC4
[SNIPE]
Strength=125
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=AWP
[CUSTOMPSY]
Strength=150
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=CustomMind
[TERROR]
Strength=75
Speed=6
Explodes=yes
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=TerrorBomb
[MIND]
Strength=500
Speed=4
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
Primary=MultipleMindControlTank
[HTNK]
Strength=400
Armor=heavy
Speed=4
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
[DTRUCK]
Strength=200
Speed=4
Explodes=yes
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
Primary=TerrorBomb
[BFRT]
Strength=300
Speed=4
OpenTopped=yes
Passengers=2
SizeLimit=2
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
[LAB]
Strength=1000
Armor=heavy
Foundation=2x2
CanC4=yes
ImmuneToPsionics=no
[MindControl]
Damage=1
ROF=200
Range=7
Speed=100
Projectile=Invisible
Warhead=Controller
[PsiWave]
Damage=250
ROF=50
Range=1
AreaFire=yes
Projectile=Invisible
Warhead=PsiPulse
[SuperMindControl]
Damage=1
ROF=200
Range=7
Speed=100
Projectile=Invisible
Warhead=SuperMindControlWH
[SuperPsiWave]
Damage=250
ROF=50
Range=1
AreaFire=yes
Projectile=Invisible
Warhead=SuperPsiPulse
[RedEye2]
Damage=40
ROF=20
Range=8
Projectile=AAHeatSeeker
Warhead=RedEyeWH
[MultipleMindControlTank]
Damage=3
ROF=10
Range=6
Speed=100
InfiniteMindControl=yes
Projectile=Invisible
Warhead=Controller
[TerrorBomb]
Damage=100
ROF=100
Range=1
Speed=100
Suicide=yes
Projectile=Invisible
Warhead=Super
[IvanBombGun]
Damage=0
ROF=100
Range=3
Projectile=Invisible
Warhead=IvanWH
[RadBeamWeapon]
Damage=50
ROF=100
Range=6
Projectile=Invisible
Warhead=RadBeamWH
RadLevel=50
[RadEruptionWeapon]
Damage=1
ROF=100
Range=10
AreaFire=yes
Projectile=Invisible
Warhead=RadEruptionWH
RadLevel=500
[DroneJump]
Damage=50
ROF=100
Range=1
Projectile=Invisible
Warhead=ParasiteWH
[NeutronRifle]
Damage=1
ROF=100
Range=8
Projectile=Invisible
Warhead=TemporalWH
[MP5]
Damage=20
ROF=20
Range=6
Projectile=Invisible
Warhead=SA
[ChronoMP5]
Damage=20
ROF=20
Range=6
Projectile=Invisible
Warhead=SA
[FakeC4]
Damage=200
ROF=60
Range=1.5
Projectile=Invisible
Warhead=Super
[AWP]
Damage=125
ROF=90
Range=14
Projectile=Invisible
Warhead=SA
[CustomMind]
Damage=1
ROF=200
Range=7
Speed=100
Projectile=Invisible
Warhead=CustomPsyWH
[Invisible]
Inviso=yes
[AAHeatSeeker]
AA=yes
AG=no
[Controller]
MindControl=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[IvanWH]
IvanBomb=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RadBeamWH]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RadEruptionWH]
Radiation=yes
CellSpread=10
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[PsiPulse]
CellSpread=3
PercentAtMax=.85
PsychicDamage=yes
AffectsAllies=no
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[SuperMindControlWH]
MindControl=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[SuperPsiPulse]
CellSpread=3
PercentAtMax=.85
PsychicDamage=yes
AffectsAllies=no
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RedEyeWH]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[ZeroWH]
MindControl=yes
Verses=0%,0%,0%,0%,0%,0%,0%,0%,0%,0%,0%
[ParasiteWH]
Parasite=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[TemporalWH]
Temporal=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[SA]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[Super]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RadSite]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[CustomPsyWH]
MindControl=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[SplashWH]
CellSpread=3
PercentAtMax=.5
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
";

    fn rules() -> RuleSet {
        let ini = crate::sim::arena_fixture::clear_ground_ini(INI);
        let mut art_text = String::new();
        for name in [
            "YURI", "YURIPR", "IVAN", "CIVAN", "DESO", "DRON", "CLEG", "SEAL", "CCOMAND",
            "TERROR", "GGI", "ENGINEER", "SNIPE", "CUSTOMPSY",
        ] {
            art_text.push_str(&format!("[{name}]\nSequence=Seq\n"));
        }
        art_text.push_str("[Seq]\n");
        for name in NATIVE_SEQUENCE_NAMES {
            art_text.push_str(&format!("{name}=100,1,6\n"));
        }
        let art = IniFile::from_str(&art_text);
        let mut rules = RuleSet::from_ini_with_fixed_art_for_test(&ini, &art)
            .expect("synthetic special-unit rules");
        rules.install_art_data(ArtRegistry::from_ini(&art));
        rules
    }

    fn scene(rules: &RuleSet) -> Simulation {
        let mut sim = rival_arena(rules, 7);
        sim.resolve_type_handles(rules);
        sim
    }

    fn spawn(
        sim: &mut Simulation,
        rules: &RuleSet,
        kind: &str,
        owner: &str,
        rx: u16,
        ry: u16,
    ) -> u64 {
        sim.spawn_object(kind, owner, rx, ry, 0, rules)
            .unwrap_or_else(|| panic!("spawn {kind}"))
    }

    fn hit(
        sim: &mut Simulation,
        rules: &RuleSet,
        shooter: u64,
        target: u64,
        warhead: &str,
        weapon: Option<&str>,
    ) -> bool {
        hit_force(sim, rules, shooter, target, warhead, weapon, false)
    }

    fn hit_force(
        sim: &mut Simulation,
        rules: &RuleSet,
        shooter: u64,
        target: u64,
        warhead: &str,
        weapon: Option<&str>,
        force_fire: bool,
    ) -> bool {
        sim.fps_apply_special_hit(
            shooter,
            Some(target),
            warhead,
            1,
            weapon,
            [target as f32, 0.0, 0.0],
            force_fire,
            rules,
            None,
            &mut FrameEffects::default(),
        )
    }

    #[test]
    fn profiles_classify_every_track_b_unit_from_rules() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 5, 5);
        let mind = spawn(&mut sim, &rules, "MIND", "Americans", 7, 5);
        let ivan = spawn(&mut sim, &rules, "IVAN", "Americans", 9, 5);
        let civan = spawn(&mut sim, &rules, "CIVAN", "Americans", 11, 5);
        let deso = spawn(&mut sim, &rules, "DESO", "Americans", 13, 5);
        let dron = spawn(&mut sim, &rules, "DRON", "Americans", 15, 5);
        let cleg = spawn(&mut sim, &rules, "CLEG", "Americans", 17, 5);
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 19, 5);
        let ccomand = spawn(&mut sim, &rules, "CCOMAND", "Americans", 21, 5);
        let terror = spawn(&mut sim, &rules, "TERROR", "Americans", 23, 5);
        let dtruck = spawn(&mut sim, &rules, "DTRUCK", "Americans", 25, 5);

        let p = |id| fps_special_profile(&sim, id, &rules).expect("profile");
        assert_eq!(p(yuri).click, FpsClickAction::MindControl);
        assert_eq!(p(yuri).deploy, FpsDeployAction::InfantryDeploy);
        assert!(!p(yuri).chrono_teleport);
        assert_eq!(p(mind).click, FpsClickAction::MindControl);
        assert_eq!(p(mind).deploy, FpsDeployAction::None);
        assert_eq!(p(ivan).click, FpsClickAction::IvanBomb);
        assert!(!p(ivan).chrono_teleport);
        assert_eq!(p(civan).click, FpsClickAction::IvanBomb);
        assert_eq!(p(civan).deploy, FpsDeployAction::None);
        assert!(p(civan).chrono_teleport);
        assert_eq!(p(deso).click, FpsClickAction::Fire);
        assert_eq!(p(deso).deploy, FpsDeployAction::InfantryDeploy);
        assert_eq!(p(dron).click, FpsClickAction::Parasite);
        assert_eq!(p(cleg).click, FpsClickAction::Temporal);
        assert_eq!(p(cleg).deploy, FpsDeployAction::None);
        assert!(p(cleg).chrono_teleport);
        assert_eq!(p(seal).click, FpsClickAction::Fire);
        assert!(p(seal).c4);
        assert_eq!(p(ccomand).deploy, FpsDeployAction::None);
        assert!(p(ccomand).chrono_teleport);
        assert!(p(ccomand).c4);
        assert_eq!(p(terror).click, FpsClickAction::Suicide);
        assert_eq!(p(terror).deploy, FpsDeployAction::None);
        assert_eq!(p(dtruck).click, FpsClickAction::Suicide);
        assert_eq!(p(dtruck).deploy, FpsDeployAction::None);
    }

    #[test]
    fn fps_mind_control_captures_with_feedback_but_no_tracer() {
        use crate::sim::world::LifecycleOutput;

        let rules = rules();
        for (kind, beam) in [("MIND", false), ("YURI", true)] {
            let mut sim = scene(&rules);
            let caster = spawn(&mut sim, &rules, kind, "Americans", 10, 10);
            let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 12, 10);
            sim.spawn_fps_bullet_with_target(
                caster,
                Some(tank),
                [10.5, 0.4, 10.5],
                [1.0, 0.0, 0.0],
                &rules,
                [1.0; 3],
                beam,
            )
            .expect("manual psychic attack");
            sim.step_fps_bullets(&rules, None, &mut FrameEffects::default());

            let victim = sim.substrate.entities.get(tank).unwrap();
            assert_eq!(victim.seldom.mind_control.controller(), Some(caster));
            let impact = sim.fps_impact_events().last().expect("target feedback");
            assert_eq!(impact.target_id, Some(tank));
            assert!(impact.hit_enemy && impact.secondary_hit);
            assert!(!sim.lifecycle_outputs.as_slice().iter().any(|output| {
                matches!(output, LifecycleOutput::LaserCreated(_) | LifecycleOutput::PilotLaserCreated(_))
            }));
        }
    }

    #[test]
    fn mind_control_hit_reaches_the_capture_owner() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            yuri,
            tank,
            "Controller",
            Some("MindControl")
        ));
        let victim = sim.substrate.entities.get(tank).unwrap();
        assert_eq!(victim.seldom.mind_control.controller(), Some(yuri));
        assert_eq!(
            sim.interner.resolve(victim.owner()),
            "Americans",
            "the victim changes house"
        );
    }

    #[test]
    fn ivan_bomb_hit_attaches_through_the_bomb_owner() {
        let rules = rules();
        let mut sim = scene(&rules);
        let ivan = spawn(&mut sim, &rules, "IVAN", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            ivan,
            tank,
            "IvanWH",
            Some("IvanBombGun")
        ));
        assert!(sim.bomb_carriers().contains(&tank));
        assert!(sim.substrate.entities.get(tank).unwrap().bomb.is_some());
    }

    #[test]
    fn engineer_disarms_only_within_reach_and_never_launches_a_bullet() {
        let rules = rules();
        let mut sim = scene(&rules);
        let ivan = spawn(&mut sim, &rules, "IVAN", "Russians", 10, 10);
        let hull = spawn(&mut sim, &rules, "HTNK", "Americans", 11, 10);
        let near = spawn(&mut sim, &rules, "ENGINEER", "Americans", 12, 10);
        let far = spawn(&mut sim, &rules, "ENGINEER", "Americans", 16, 10);
        sim.bomb_attach(ivan, Some(hull), None, &rules);
        assert!(!sim.fps_entity_has_combat_weapon(near, &rules));
        for actor in [far, near] {
            let response = sim.fps_handle_interact_f(actor, Some(hull), None, false,
                &rules, None, &mut FrameEffects::default());
            assert!(response.consumed && response.tracer.is_none());
            assert_eq!(sim.bomb_carriers().contains(&hull), actor == far);
            assert!(sim.fps_bullets().is_empty());
        }
    }

    #[test]
    fn parasite_hit_attaches_the_terror_drone() {
        let rules = rules();
        let mut sim = scene(&rules);
        let drone = spawn(&mut sim, &rules, "DRON", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            drone,
            tank,
            "ParasiteWH",
            Some("DroneJump")
        ));
        assert_eq!(
            sim.substrate.entities.get(tank).unwrap().parasite.eater(),
            Some(drone)
        );
        assert!(
            sim.substrate
                .entities
                .get(drone)
                .unwrap()
                .lifecycle
                .in_limbo(),
            "attached parasite enters limbo instead of staying standing on the map"
        );
        assert_eq!(sim.fps_parasite_host(drone), Some(tank));
    }

    #[test]
    fn temporal_hit_starts_the_warp_on_the_target() {
        let rules = rules();
        let mut sim = scene(&rules);
        let cleg = spawn(&mut sim, &rules, "CLEG", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            cleg,
            tank,
            "TemporalWH",
            Some("NeutronRifle")
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(cleg)
                .unwrap()
                .temporal
                .warp_target(),
            Some(tank)
        );
    }

    #[test]
    fn suicide_weapon_damages_its_owner_and_consumes_the_shot() {
        let rules = rules();
        let mut sim = scene(&rules);
        let terror = spawn(&mut sim, &rules, "TERROR", "Americans", 10, 10);
        let before = sim.substrate.entities.get(terror).unwrap().health.current();
        assert!(sim.fps_suicide_shot(terror, &rules, None, &mut FrameEffects::default()));
        let entity = sim.substrate.entities.get(terror).unwrap();
        assert!(entity.health.current() < before || !entity.lifecycle.object_alive());
    }

    #[test]
    fn c4_target_admission_requires_a_c4_man_and_a_can_c4_building() {
        let rules = rules();
        let mut sim = scene(&rules);
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 5, 5);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 6, 5);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 8, 8);
        assert!(fps_c4_target_admits(&sim, seal, lab, &rules));
        assert!(!fps_c4_target_admits(&sim, seal, tank, &rules));
        assert_eq!(
            fps_click_action(&sim, seal, Some(tank), &rules),
            FpsClickAction::Fire,
            "a vehicle is not a stock C4 target"
        );
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 3, 3);
        assert!(!fps_c4_target_admits(&sim, yuri, lab, &rules));
    }

    #[test]
    fn c4_plant_uses_the_existing_arrival_owner() {
        let rules = rules();
        let mut sim = scene(&rules);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 6, 6);
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 7, 6);
        sim.substrate
            .entities
            .get_mut(seal)
            .unwrap()
            .position
            .put_world_xy([6 * 256 + 128, 6 * 256 + 128]);
        assert!(
            sim.fps_plant_c4(seal, lab, &rules, None, &mut FrameEffects::default()),
            "standing on the foundation plants the charge"
        );
        assert!(
            sim.substrate
                .entities
                .get(lab)
                .unwrap()
                .building
                .pending_c4_detonation
                .pending()
                .is_some()
        );
    }

    #[test]
    fn deployed_desolator_radiates_and_undeploy_stops_the_stance() {
        let rules = rules();
        let mut sim = scene(&rules);
        let deso = spawn(&mut sim, &rules, "DESO", "Americans", 10, 10);
        sim.take_fps_unit_control(deso, &rules);
        assert_eq!(
            sim.toggle_fps_deploy(&rules, Some(&rules.overlay_registry())),
            Ok(true)
        );
        assert!(
            sim.substrate
                .entities
                .get(deso)
                .unwrap()
                .infantry_deploy_doing()
        );
        // Deployed Guard521320's desolator arm fires weapon 1 at the own cell
        // when the site is below a third of its RadLevel. Drive real frames so
        // the deploy sequence, Guard dispatch and radiation decay all run.
        for _ in 0..30 {
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        assert!(
            sim.radiation.cell_level((10, 10)) > 0.0,
            "deployed DESO creates its radiation field"
        );
        assert_eq!(
            sim.toggle_fps_deploy(&rules, Some(&rules.overlay_registry())),
            Ok(false)
        );
        assert!(
            !sim.substrate
                .entities
                .get(deso)
                .unwrap()
                .infantry_deploy_doing()
        );
    }

    /// `G` on a piloted Yuri enters the retail deployed stance and fires its
    /// `DeployFireWeapon` (`PsiWave` / `SuperPsiWave`) psychic shockwave at
    /// nearby enemies without any manual target selection.
    #[test]
    fn deployed_yuri_fires_its_psi_wave_from_the_deployed_stance() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 10, 10);
        let foe = spawn(&mut sim, &rules, "SEAL", "Russians", 11, 10);
        let before = sim.substrate.entities.get(foe).unwrap().health.current();
        sim.take_fps_unit_control(yuri, &rules);
        assert_eq!(
            sim.toggle_fps_deploy(&rules, Some(&rules.overlay_registry())),
            Ok(true)
        );
        assert!(
            sim.substrate
                .entities
                .get(yuri)
                .unwrap()
                .infantry_deploy_doing()
        );
        for _ in 0..10 {
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        let after = sim.substrate.entities.get(foe);
        assert!(
            after.is_none_or(|e| !e.lifecycle.object_alive() || e.health.current() < before),
            "deployed YURI's PsiWave must strike nearby enemies"
        );
    }

    /// Ordinary Yuri's `[Controller]` warhead may not claim a building even
    /// when its Verses row says 100%. Yuri Prime's SuperMindControl may.
    #[test]
    fn ordinary_yuri_cannot_mind_control_a_structure_but_yuri_prime_can() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 10, 10);
        let prime = spawn(&mut sim, &rules, "YURIPR", "Americans", 10, 12);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 12, 10);
        let now = sim.session.binary_frame();
        let _ = sim.substrate.mission_assign_exact(
            lab,
            MissionId::from_known(MissionType::Guard),
            now,
        );
        let controller = rules.warhead("Controller").expect("Controller");
        assert!(!fps_mind_control_admits(&sim, yuri, lab, controller, &rules));
        let super_warhead = rules
            .warhead("SuperMindControlWH")
            .expect("SuperMindControlWH");
        assert!(fps_mind_control_admits(
            &sim,
            prime,
            lab,
            super_warhead,
            &rules
        ));
        assert!(!hit(
            &mut sim,
            &rules,
            yuri,
            lab,
            "Controller",
            Some("MindControl")
        ));
        assert_eq!(
            sim.interner.resolve(sim.substrate.entities.get(lab).unwrap().owner()),
            "Russians",
            "ordinary Yuri leaves the building alone"
        );
        assert!(hit(
            &mut sim,
            &rules,
            prime,
            lab,
            "SuperMindControlWH",
            Some("SuperMindControl")
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(lab)
                .unwrap()
                .seldom
                .mind_control
                .controller(),
            Some(prime),
            "Yuri Prime captures the building"
        );
    }

    /// The Verses gate belongs to the FPS hit even when the controller type
    /// is building-capable.
    #[test]
    fn mind_control_requires_positive_verses_against_the_target_armor() {
        let rules = rules();
        let mut sim = scene(&rules);
        let prime = spawn(&mut sim, &rules, "YURIPR", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        let zero = rules.warhead("ZeroWH").expect("ZeroWH");
        assert!(!fps_mind_control_admits(&sim, prime, tank, zero, &rules));
        assert!(!hit(
            &mut sim,
            &rules,
            prime,
            tank,
            "ZeroWH",
            Some("SuperMindControl")
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(tank)
                .unwrap()
                .seldom
                .mind_control
                .controller(),
            None
        );
    }

    /// Ally-safe arms need Ctrl force-fire; the Ivan bomb explicitly does not.
    #[test]
    fn ally_special_arms_require_force_fire_but_ivan_can_bomb_an_ally() {
        let rules = rules();
        let mut sim = scene(&rules);
        let cleg = spawn(&mut sim, &rules, "CLEG", "Americans", 10, 10);
        let friend = spawn(&mut sim, &rules, "HTNK", "Americans", 11, 10);
        assert!(!hit_force(
            &mut sim,
            &rules,
            cleg,
            friend,
            "TemporalWH",
            Some("NeutronRifle"),
            false
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(cleg)
                .unwrap()
                .temporal
                .warp_target(),
            None,
            "no accidental temporal attack on an ally"
        );
        assert!(hit_force(
            &mut sim,
            &rules,
            cleg,
            friend,
            "TemporalWH",
            Some("NeutronRifle"),
            true
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(cleg)
                .unwrap()
                .temporal
                .warp_target(),
            Some(friend),
            "Ctrl force-fire reaches the ally"
        );

        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 12, 12);
        let ally_tank = spawn(&mut sim, &rules, "HTNK", "Americans", 13, 12);
        assert!(!hit(
            &mut sim,
            &rules,
            yuri,
            ally_tank,
            "Controller",
            Some("MindControl")
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(ally_tank)
                .unwrap()
                .seldom
                .mind_control
                .controller(),
            None
        );

        let ivan = spawn(&mut sim, &rules, "IVAN", "Americans", 14, 14);
        let ivan_ally = spawn(&mut sim, &rules, "HTNK", "Americans", 15, 14);
        assert!(hit(
            &mut sim,
            &rules,
            ivan,
            ivan_ally,
            "IvanWH",
            Some("IvanBombGun")
        ));
        assert!(
            sim.substrate
                .entities
                .get(ivan_ally)
                .unwrap()
                .bomb
                .is_some(),
            "Crazy Ivan may bomb a friendly unit"
        );
    }

    /// A parasite hit on infantry falls through to the caller's melee slice
    /// instead of claiming the impact with zero damage.
    #[test]
    fn parasite_against_infantry_falls_through_to_the_melee_slice() {
        let rules = rules();
        let mut sim = scene(&rules);
        let drone = spawn(&mut sim, &rules, "DRON", "Americans", 10, 10);
        let seal = spawn(&mut sim, &rules, "SEAL", "Russians", 11, 10);
        assert!(
            !hit(
                &mut sim,
                &rules,
                drone,
                seal,
                "ParasiteWH",
                Some("DroneJump")
            ),
            "an infantry target is not a parasite host"
        );
        assert_eq!(
            sim.substrate.entities.get(seal).unwrap().parasite.eater(),
            None
        );
    }

    #[test]
    fn chrono_walk_cooldown_scales_between_its_bounds() {
        assert!((fps_chrono_walk_cooldown_secs(0.5) - 0.29).abs() < 1e-9);
        assert!((fps_chrono_walk_cooldown_secs(-3.0) - 0.29).abs() < 1e-9);
        assert!((fps_chrono_walk_cooldown_secs(1.0) - 0.36).abs() < 1e-9);
        assert!((fps_chrono_walk_cooldown_secs(100.0) - 1.8).abs() < 1e-9);
    }

    #[test]
    fn yuri_ifv_fires_its_equipped_area_weapon_at_the_hull_without_a_reticle_round() {
        let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else {
            return;
        };
        let rules = &retail.rules;
        for (rider, weapon) in [("YURI", "CRMindControl"), ("YURIPR", "CRSuperMindBlast")] {
            let mut sim = scene(rules);
            let id = spawn(&mut sim, rules, "FV", "Americans", 10, 10);
            let obj = rules.object("FV").unwrap();
            let mode = rules.object(rider).unwrap().ifv_mode;
            sim.substrate.entities.get_mut(id).unwrap().set_gunner_weapon(mode, obj, rules.ares());
            assert!(sim.fps_gunner_psi_pulse(id, rules));
            sim.set_fps_aim_world_hint(Some([20.5, 0., 10.5]));
            let shot = sim.spawn_fps_bullet_with_target(
                id, None, [10.5, 0.3, 10.5], [1., 0., 0.], rules, [1.; 3], false,
            );
            assert_eq!(shot.as_deref(), Some(""));
            assert!(sim.fps_bullets().is_empty());
            let events = sim.fire_events();
            assert_eq!(events.len(), 1);
            assert_eq!(sim.interner.resolve(events[0].weapon_id), weapon);
            assert_eq!(events[0].target, TargetKind::Cell(10, 10));
            assert!(sim.fps_fire_cooldown_ticks > 0);
            sim.substrate.entities.get_mut(id).unwrap().set_gunner_weapon(0, obj, rules.ares());
            assert!(!sim.fps_gunner_psi_pulse(id, rules));
        }
    }

    #[test]
    fn open_topped_passengers_emit_ground_and_aa_shots() {
        let rules = rules();
        let mut sim = scene(&rules);
        let bfrt = spawn(&mut sim, &rules, "BFRT", "Americans", 10, 10);
        let ggi = spawn(&mut sim, &rules, "GGI", "Americans", 11, 10);
        let engineer = spawn(&mut sim, &rules, "ENGINEER", "Americans", 12, 10);
        assert!(!sim.fps_entity_has_combat_weapon(bfrt, &rules));
        sim.substrate
            .entities
            .get_mut(bfrt)
            .unwrap()
            .passenger_role_mut_for_test()
            .cargo_mut()
            .unwrap()
            .set_passengers_for_test(vec![ggi, engineer]);

        assert!(sim.fps_entity_has_combat_weapon(bfrt, &rules));
        let ground = fps_open_topped_passenger_shots(&sim, bfrt, false, &rules);
        assert_eq!(ground.len(), 1, "engineers never add a combat shot");
        assert_eq!(ground[0].passenger_id, ggi);
        assert_eq!(ground[0].weapon_name, "MP5");
        assert_eq!(ground[0].damage, 20);
        assert_eq!(ground[0].projectile_name, "Invisible");
        assert!(!ground[0].is_beam);
        assert!(!ground[0].is_electric);

        let air = fps_open_topped_passenger_shots(&sim, bfrt, true, &rules);
        assert_eq!(air.len(), 1);
        assert_eq!(air[0].weapon_name, "RedEye2");
        assert_eq!(air[0].damage, 40);
        assert_eq!(air[0].projectile_name, "AAHeatSeeker");
        assert_eq!(air[0].range_cells, 8.0);

        let closed = spawn(&mut sim, &rules, "HTNK", "Americans", 14, 10);
        assert!(
            fps_open_topped_passenger_shots(&sim, closed, false, &rules).is_empty(),
            "a closed transport does not relay passenger fire"
        );
    }

    #[test]
    fn bfrt_manual_and_guard_fire_share_the_cargo_port_after_turning() {
        let rules = rules();
        let mut sim = scene(&rules);
        let hull = spawn(&mut sim, &rules, "BFRT", "Americans", 10, 10);
        let engineer = spawn(&mut sim, &rules, "ENGINEER", "Americans", 11, 10);
        let ggi = spawn(&mut sim, &rules, "GGI", "Americans", 12, 10);
        let enemy = spawn(&mut sim, &rules, "HTNK", "Russians", 14, 10);
        let transport = sim.substrate.entities.get_mut(hull).unwrap();
        transport.position.put_world_xy([10 * 256 + 128; 2]);
        transport.body_facing = crate::sim::movement::FacingClass::new(0x4000, 4);
        transport
            .passenger_role_mut_for_test()
            .cargo_mut()
            .unwrap()
            .set_passengers_for_test(vec![engineer, ggi]);
        sim.set_fps_controlled_entity(Some(hull));
        let manual = |sim: &mut Simulation| {
            sim.fps_passenger_cooldowns.clear();
            assert_eq!(
                sim.spawn_open_topped_ready_passengers(
                    hull, [14.0, 2.0, 10.5], [1.0, 0.0, 0.0], None, false, &rules,
                ),
                1
            );
            sim.fps_bullets.pop().unwrap().start_pos
        };
        let [x, y, z] = manual(&mut sim);
        // With the hull facing +X, the second port is on the +Z side.
        assert!((10.65..10.75).contains(&x) && (11.2..11.3).contains(&z));
        let transport = sim.substrate.entities.get_mut(hull).unwrap();
        transport.body_facing = crate::sim::movement::FacingClass::new(0xc000, 4);
        transport.position.put_world_xy([11 * 256 + 128, 10 * 256 + 128]);
        let turned = manual(&mut sim);
        assert!((turned[0] + x - 22.0).abs() < 0.01);
        assert!((turned[2] + z - 21.0).abs() < 0.01);
        assert_eq!(turned[1], y);
        sim.fps_passenger_cooldowns.clear();
        sim.step_fps_open_topped_auto_fire(hull, &rules);
        let guard = sim.fps_bullets.pop().unwrap();
        assert_eq!(guard.target_id, Some(enemy));
        assert_eq!(guard.start_pos, turned);
    }

    /// Yuri Prime's `DeployFire=` `SuperPsiWave` is `AffectsAllies=no`: it
    /// must damage the enemy in its splash but never the friend beside it.
    #[test]
    fn yuri_primes_super_psi_wave_never_hurts_allies() {
        let rules = rules();
        let mut sim = scene(&rules);
        let prime = spawn(&mut sim, &rules, "YURIPR", "Americans", 10, 10);
        let ally = spawn(&mut sim, &rules, "SEAL", "Americans", 11, 10);
        let foe = spawn(&mut sim, &rules, "SEAL", "Russians", 10, 11);
        let ally_before = sim.substrate.entities.get(ally).unwrap().health.current();
        let foe_before = sim.substrate.entities.get(foe).unwrap().health.current();
        assert!(sim.fps_fire_deploy_area_weapon(
            prime,
            &rules,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default()
        ));
        for _ in 0..10 {
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        assert_eq!(
            sim.substrate
                .entities
                .get(ally)
                .unwrap()
                .health
                .current(),
            ally_before,
            "AffectsAllies=no leaves the friendly infantry untouched"
        );
        assert!(
            sim.substrate
                .entities
                .get(foe)
                .is_none_or(|foe_after| {
                    foe_after.health.current() < foe_before || !foe_after.is_object_alive()
                }),
            "the shockwave still strikes the enemy"
        );
    }

    /// P1-1: Default no-friendly-fire splash and Ctrl force-fire splash share
    /// the exact `apply_area_damage` falloff/death pipeline, so enemy-only HP
    /// and deaths match while allies are skipped only when Ctrl is unheld.
    #[test]
    fn splash_path_without_ctrl_matches_ctrl_when_only_enemies_present() {
        let rules = rules();
        let splash = rules.warhead("SplashWH").expect("SplashWH");

        let setup_enemy_only = |sim: &mut Simulation| {
            let shooter = spawn(sim, &rules, "HTNK", "Americans", 5, 5);
            let foe_center = spawn(sim, &rules, "SEAL", "Russians", 10, 10);
            let foe_edge = spawn(sim, &rules, "HTNK", "Russians", 11, 10);
            (shooter, foe_center, foe_edge)
        };

        let mut sim_ctrl = scene(&rules);
        let (sc, fc_ctrl, fe_ctrl) = setup_enemy_only(&mut sim_ctrl);
        let wh_id_ctrl = sim_ctrl.interner.intern("SplashWH");
        let americans_ctrl = sim_ctrl.interner.intern("Americans");
        let impact = crate::sim::projectile::ProjectileCoord::new(10 * 256 + 128, 10 * 256 + 128, 0);
        let _ = crate::sim::combat::world_receiver::apply_area_damage_excluding_allies_of(
            &mut sim_ctrl,
            &rules,
            Some(rules.overlay_registry()),
            impact,
            150,
            splash,
            true,
            (sc, Some(americans_ctrl), wh_id_ctrl),
            None,
            &mut FrameEffects::default(),
        );

        let mut sim_safe = scene(&rules);
        let (ss, fc_safe, fe_safe) = setup_enemy_only(&mut sim_safe);
        let wh_id_safe = sim_safe.interner.intern("SplashWH");
        let americans_safe = sim_safe.interner.intern("Americans");
        let _ = crate::sim::combat::world_receiver::apply_area_damage_excluding_allies_of(
            &mut sim_safe,
            &rules,
            Some(rules.overlay_registry()),
            impact,
            150,
            splash,
            true,
            (ss, Some(americans_safe), wh_id_safe),
            Some(americans_safe),
            &mut FrameEffects::default(),
        );

        assert_eq!(
            sim_ctrl.substrate.entities.get(fc_ctrl).map(|e| (e.is_object_alive(), e.health.current())),
            sim_safe.substrate.entities.get(fc_safe).map(|e| (e.is_object_alive(), e.health.current())),
        );
        assert_eq!(
            sim_ctrl.substrate.entities.get(fe_ctrl).map(|e| e.health.current()),
            sim_safe.substrate.entities.get(fe_safe).map(|e| e.health.current()),
        );

        let mut sim_with_ally = scene(&rules);
        let (sa, _fc_a, fe_a) = setup_enemy_only(&mut sim_with_ally);
        let ally = spawn(&mut sim_with_ally, &rules, "SEAL", "Americans", 10, 11);
        let ally_before = sim_with_ally.substrate.entities.get(ally).unwrap().health.current();
        let wh_id_a = sim_with_ally.interner.intern("SplashWH");
        let americans_a = sim_with_ally.interner.intern("Americans");
        let _ = crate::sim::combat::world_receiver::apply_area_damage_excluding_allies_of(
            &mut sim_with_ally,
            &rules,
            Some(rules.overlay_registry()),
            impact,
            150,
            splash,
            true,
            (sa, Some(americans_a), wh_id_a),
            Some(americans_a),
            &mut FrameEffects::default(),
        );
        assert_eq!(
            sim_with_ally.substrate.entities.get(ally).unwrap().health.current(),
            ally_before,
            "allies in splash are spared when exclude_allies_of is active"
        );
        assert_eq!(
            sim_with_ally.substrate.entities.get(fe_a).map(|e| e.health.current()),
            sim_ctrl.substrate.entities.get(fe_ctrl).map(|e| e.health.current()),
            "enemy splash attenuation stays identical even when an ally stands nearby"
        );
    }

    /// P1-2: Mixed Sniper + GGI passengers inside an unarmed `OpenTopped=`
    /// Battle Fortress fire at their own independent ROFs while the trigger
    /// is held, instead of sharing one hull cadence.
    #[test]
    fn bfrt_mixed_passengers_fire_at_independent_rofs() {
        let rules = rules();
        let mut sim = scene(&rules);
        let bfrt = spawn(&mut sim, &rules, "BFRT", "Americans", 10, 10);
        let ggi = spawn(&mut sim, &rules, "GGI", "Americans", 11, 10);
        let snipe = spawn(&mut sim, &rules, "SNIPE", "Americans", 12, 10);
        assert!(crate::sim::passenger::board_passenger(
            &mut sim,
            &rules,
            ggi,
            bfrt,
            crate::sim::passenger::BoardingArm::InfantryTransport,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default(),
        ));
        assert!(crate::sim::passenger::board_passenger(
            &mut sim,
            &rules,
            snipe,
            bfrt,
            crate::sim::passenger::BoardingArm::InfantryTransport,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default(),
        ));
        assert!(
            sim.substrate.entities.get(ggi).unwrap().in_limbo()
                && sim.substrate.entities.get(snipe).unwrap().in_limbo(),
            "boarded passengers reside in limbo inside BFRT"
        );
        sim.set_fps_controlled_entity(Some(bfrt));
        sim.set_fps_firing_held(true);

        assert!(
            sim.spawn_fps_bullet_with_target(
                bfrt,
                None,
                [10.5, 0.5, 10.5],
                [1.0, 0.0, 0.0],
                &rules,
                [1.0, 0.8, 0.2],
                false,
            )
            .is_some()
        );
        let initial_bullets = std::mem::take(&mut sim.fps_bullets);
        assert_eq!(initial_bullets.len(), 2, "both passengers fire on frame 0 without a fake hull bullet");

        let mut ggi_shots = 1_usize;
        let mut snipe_shots = 1_usize;
        for _ in 0..25 {
            sim.advance_tick(&[], Some(&rules), None, None, 15);
            for b in std::mem::take(&mut sim.fps_bullets) {
                if b.damage >= 125 {
                    snipe_shots += 1;
                } else if b.damage == 20 {
                    ggi_shots += 1;
                }
            }
        }
        assert!(
            ggi_shots > snipe_shots && snipe_shots == 1,
            "fast GGI (ROF 20 / 3x FPS) refires while slow Sniper (ROF 90 / 3x = 30 ticks) waits: ggi={ggi_shots}, snipe={snipe_shots}"
        );
    }

    /// P1-3: Custom modded psychic units/warheads and RTS mind-control paths use
    /// pure Verses admission (never blocked by hardcoded YURIPR/SUPERMIND name
    /// matching), while ordinary FPS `YURI` still cannot claim structures.
    #[test]
    fn custom_psychic_warhead_and_rts_capture_buildings_by_verses() {
        let rules = rules();
        let mut sim = scene(&rules);
        let custom = spawn(&mut sim, &rules, "CUSTOMPSY", "Americans", 10, 10);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 10, 12);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 13, 10);
        let now = sim.session.binary_frame();
        let _ = sim.substrate.mission_assign_exact(
            lab,
            MissionId::from_known(MissionType::Guard),
            now,
        );
        let custom_wh = rules.warhead("CustomPsyWH").expect("CustomPsyWH");
        assert!(fps_mind_control_admits(&sim, custom, lab, custom_wh, &rules));
        assert!(!fps_mind_control_admits(
            &sim,
            yuri,
            lab,
            rules.warhead("Controller").expect("Controller"),
            &rules
        ));
        assert!(hit(
            &mut sim,
            &rules,
            custom,
            lab,
            "CustomPsyWH",
            Some("CustomMind")
        ));
        assert_eq!(
            sim.substrate.entities.get(lab).unwrap().seldom.mind_control.controller(),
            Some(custom),
            "custom psychic warhead with positive Verses captures buildings cleanly"
        );
    }

    /// Stock Chrono Commando walks by teleport, plants on enemy buildings
    /// without a C4 flag and fires ChronoMP5 on infantry.
    #[test]
    fn ccomand_attacks_buildings_with_c4_and_walks_by_teleport() {
        let rules = rules();
        let mut sim = scene(&rules);
        let ccomand = spawn(&mut sim, &rules, "CCOMAND", "Americans", 11, 10);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 12, 10);
        let foe_inf = spawn(&mut sim, &rules, "SEAL", "Russians", 15, 10);

        let profile = fps_special_profile(&sim, ccomand, &rules).expect("CCOMAND profile");
        assert!(!rules.object("CCOMAND").unwrap().c4);
        assert!(profile.chrono_teleport);
        assert_eq!(profile.deploy, FpsDeployAction::None);
        assert!(profile.c4);
        assert_eq!(
            fps_click_action(&sim, ccomand, Some(lab), &rules),
            FpsClickAction::PlantC4
        );
        assert_eq!(
            fps_click_action(&sim, ccomand, Some(foe_inf), &rules),
            FpsClickAction::Fire
        );
        let own = spawn(&mut sim, &rules, "LAB", "Americans", 10, 10);
        let far = spawn(&mut sim, &rules, "LAB", "Russians", 18, 10);
        assert!(!fps_c4_target_admits(&sim, ccomand, own, &rules));
        assert!(!sim.fps_plant_c4(ccomand, far, &rules, None, &mut FrameEffects::default()));
        let result = sim.fps_handle_interact_f(
            ccomand,
            Some(lab),
            None,
            false,
            &rules,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default(),
        );
        assert!(result.consumed, "{result:?}");
        assert!(
            sim.substrate
                .entities
                .get(lab)
                .unwrap()
                .building
                .pending_c4_detonation
                .pending()
                .is_some(),
            "CCOMAND plants a live C4 charge on the target building"
        );
    }
}
