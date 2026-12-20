//! FPS-mode simulation bridges for Soviet and Yuri special units.
//!
//! The standalone 3D FPS controller in `world/mod.rs` and
//! `app/input/camera_3d.rs` predates these units: it fires the primary weapon
//! unconditionally, cannot operate a Tesla Coil, a Crazy Ivan bomb, an APC, a
//! garrison, an engineer, a V3 launcher, a Dreadnought, a Boomer, a Boris
//! laser designation or any of the per-unit Yuri mechanics. This module owns
//! the FPS-specific entry points and delegates every effect to the existing
//! runtime owners instead of duplicating their rules:
//!
//! - `tesla_charging` (`acquire_adjacent_tesla_coil`, `update_tesla_charge`)
//! - `bomb` (`bomb_attach`)
//! - `miner` (`find_docking_bay`), `fps_specials_a` (`fps_harvest_ore_step`)
//! - `passenger` (`board_passenger`), `transport_unload` (`unit_mission_unload`)
//! - `building_entry` (`foot_enter_nearest_occupiable`),
//!   `passenger::garrison_eject` (vacate)
//! - `world_orders` (`engineer_building_action`, the per-cell engineer body)
//! - `airstrike` (`airstrike_detonation`)
//! - `spawn_manager` (`set_target`, `spawn_manager_ai`; the manager launches
//!   the real `V3ROCKET`/`DMISL`/`CMISL` entities, so AA can intercept them)
//! - `capture_manager` (`CaptureManagerState`, the Mastermind overload row)
//! - `combat::parasite` (`parasite_attach`, `parasite_exit_unit`)
//! - `radiation` (`apply_detonation`) for the Demolition Truck
//! - `locomotor_lift` / the shared FPS magnet beam for the Magnetron
//!
//! The module owns only the FPS key routing and the per-unit mode state that
//! `world/mod.rs` embeds as one `FpsSovYuriModeState` field. It never edits
//! `world/mod.rs`, `camera_3d.rs` or `dispatch.rs`; wiring is applied by the
//! shared entry agent.

#![allow(dead_code)]

use crate::map::entities::EntityCategory;
use crate::rules::object_type::{ObjectType, WEAPON_SLOT_PRIMARY};
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::rules::weapon_type::WeaponType;
use crate::sim::combat::combat_weapon;
use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags, TargetKind};
use crate::sim::components::NavTargetRef;
use crate::sim::game_entity::GameEntity;
use crate::sim::intern::InternedId;
use crate::sim::mission::authority::LiveReadyInputProvider;
use crate::sim::mission::{MissionId, MissionType};
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::spawn_manager::{SpawnManagerMode, SpawnSlotState};
use crate::sim::world::{EngineerBuildingAction, FrameEffects, Simulation};
use std::collections::BTreeMap;

/// The FPS weapon mode toggled by `R` on Boris.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FpsBorisWeaponMode {
    /// The ordinary `AKM` rifle shot.
    #[default]
    Rifle,
    /// Designate a building for the MiG air strike.
    LaserAirstrike,
}

/// One player-visible poison cloud left by a `VIRUS` kill.
#[derive(Debug, Clone, Default)]
pub struct FpsVirusCloud {
    /// The killing house (the cloud damages its enemies).
    pub owner: InternedId,
    /// Stable id of the killing `VIRUS` infantryman.
    pub owner_id: u64,
    /// Center cell.
    pub rx: u16,
    pub ry: u16,
    /// Damage applied to each admitted target per pulse.
    pub damage: i32,
    /// Radius in cells.
    pub radius_cells: f32,
    /// Remaining lifetime in ticks.
    pub ticks_left: u32,
    /// Ticks between pulses.
    pub tick_interval: u32,
    /// Accumulated ticks since the last pulse.
    pub tick_accum: u32,
    /// A force-fire cloud also poisons the caster's allies.
    pub force_fire: bool,
    /// Warhead used for the pulse damage.
    pub warhead: InternedId,
}

/// All FPS state owned by the Soviet/Yuri special-unit bridge. `world/mod.rs`
/// only needs to embed this one field.
#[derive(Debug, Clone, Default)]
pub struct FpsSovYuriModeState {
    pub boris_mode: BTreeMap<u64, FpsBorisWeaponMode>,
    // Latest valid follow-up only, with the original force-fire choice.
    pub(super) pending_boris: BTreeMap<u64, (u64, bool)>,
    pub mastermind_overload_tick: BTreeMap<u64, u32>,
    pub disk_hover_tick: BTreeMap<u64, u32>,
    pub virus_clouds: Vec<FpsVirusCloud>,
}

/// What an FPS `F`/`R`/special action did this frame.
#[derive(Debug, Clone, Default)]
pub struct FpsSovYuriOutcome {
    /// The action claimed the key press; the caller must not run its fallback.
    pub consumed: bool,
    /// HUD feedback for the player.
    pub message: Option<String>,
    /// Optional `(from, to, color, hostile)` world-space tracer.
    pub tracer: Option<([f32; 3], [f32; 3], [f32; 3], bool)>,
    /// A target the action newly attached to (Ivan bomb, transport passenger,
    /// Tesla charger).
    pub new_attached_id: Option<u64>,
}

impl FpsSovYuriOutcome {
    fn consumed(message: impl Into<String>) -> Self {
        Self {
            consumed: true,
            message: Some(message.into()),
            ..Self::default()
        }
    }

    fn silent() -> Self {
        Self {
            consumed: true,
            ..Self::default()
        }
    }
}

/// The world-space aim of an FPS click/`F` key.
#[derive(Debug, Clone, Copy, Default)]
pub struct FpsSovYuriAim {
    /// The entity under the crosshair, when any.
    pub target_id: Option<u64>,
    /// The ground cell under the crosshair (force-fire / terrain aim).
    pub cell: Option<(u16, u16)>,
    /// The exact world-space impact point for tracers.
    pub world: Option<[f32; 3]>,
    /// Ctrl force-fire: friendly targets become legal where a special allows
    /// it.
    pub force_fire: bool,
}

const IVAN_PLANT_RANGE_CELLS: f32 = 3.5;
const ENGINEER_INTERACT_RANGE_CELLS: f32 = 3.5;

const VIRUS_CLOUD_TICKS: u32 = 300;
const VIRUS_CLOUD_INTERVAL: u32 = 10;
const VIRUS_CLOUD_RADIUS_CELLS: f32 = 1.5;
const VIRUS_CLOUD_FALLBACK_DAMAGE: i32 = 25;

const DISK_BLACKOUT_FRAMES: i32 = 90;
const DISK_DEFENSE_STUN_FRAMES: i32 = 90;
const DISK_REFINERY_SIPHON_CREDITS: i32 = 100;
const DISK_HOVER_PERIOD: u32 = 30;

const CHAOS_GAS_RADIUS_CELLS: f32 = 3.0;
const CHAOS_GAS_BERSERK_FRAMES: i32 = 450;

const ENGINEER_REPAIR_FACTOR: f64 = 1.0;

fn type_name(sim: &Simulation, id: u64) -> Option<String> {
    let entity = sim.substrate.entities.get(id)?;
    Some(sim.interner.resolve(entity.type_ref()).to_ascii_uppercase())
}

fn object_of<'r>(sim: &Simulation, id: u64, rules: &'r RuleSet) -> Option<&'r ObjectType> {
    let entity = sim.substrate.entities.get(id)?;
    sim.object_type(entity.type_ref(), rules)
}

fn is_live(sim: &Simulation, id: u64) -> bool {
    sim.substrate.entities.get(id).is_some_and(|entity| {
        entity.lifecycle.object_alive()
            && !entity.lifecycle.in_limbo()
            && entity.health.current() > 0
            && !entity.death.is_dying()
    })
}

fn is_ally(sim: &Simulation, asker: InternedId, other: InternedId) -> bool {
    asker == other || sim.house_alliances.is_allied(&sim.interner, asker, other)
}

fn entity_cell(sim: &Simulation, id: u64) -> Option<(u16, u16)> {
    let entity = sim.substrate.entities.get(id)?;
    Some((entity.position.rx(), entity.position.ry()))
}

fn cell_distance_cells(a: (u16, u16), b: (u16, u16)) -> f32 {
    let dx = f32::from(a.0) - f32::from(b.0);
    let dy = f32::from(a.1) - f32::from(b.1);
    (dx * dx + dy * dy).sqrt()
}

fn entity_distance_cells(sim: &Simulation, a: u64, b: u64) -> Option<f32> {
    let a = sim.substrate.entities.get(a)?;
    let b = sim.substrate.entities.get(b)?;
    let ca = crate::sim::movement::ground_pose::object_get_coords(a, sim.resolved_terrain.as_ref());
    let cb = crate::sim::movement::ground_pose::object_get_coords(b, sim.resolved_terrain.as_ref());
    let dx = f64::from(ca.x) - f64::from(cb.x);
    let dy = f64::from(ca.y) - f64::from(cb.y);
    Some(((dx * dx + dy * dy).sqrt() / 256.0) as f32)
}

fn entity_world(sim: &Simulation, id: u64) -> Option<[f32; 3]> {
    let entity = sim.substrate.entities.get(id)?;
    let location =
        crate::sim::movement::ground_pose::object_location(entity, sim.resolved_terrain.as_ref());
    Some([
        location.x as f32 / 256.0,
        (location.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
            * crate::map::terrain::ELEVATION_TO_WORLD
            + 0.42,
        location.y as f32 / 256.0,
    ])
}

fn cell_world(cell: (u16, u16)) -> [f32; 3] {
    [f32::from(cell.0) + 0.5, 0.3, f32::from(cell.1) + 0.5]
}

fn aim_world(sim: &Simulation, aim: &FpsSovYuriAim) -> [f32; 3] {
    aim.world
        .or_else(|| aim.target_id.and_then(|id| entity_world(sim, id)))
        .or_else(|| aim.cell.map(cell_world))
        .unwrap_or([0.0, 0.0, 0.0])
}

fn tracer(
    sim: &Simulation,
    from: u64,
    to: u64,
    color: [f32; 3],
    hostile: bool,
) -> Option<([f32; 3], [f32; 3], [f32; 3], bool)> {
    Some((
        entity_world(sim, from)?,
        entity_world(sim, to)?,
        color,
        hostile,
    ))
}

/// The target cell or entity an aim names, for the spawn-manager's
/// `SetTarget`.
fn aim_target_kind(aim: &FpsSovYuriAim) -> Option<TargetKind> {
    aim.target_id
        .map(TargetKind::Entity)
        .or_else(|| aim.cell.map(|(rx, ry)| TargetKind::Cell(rx, ry)))
        .or_else(|| {
            aim.world.map(|[wx, _, wz]| {
                TargetKind::Cell(wx.max(0.0).floor() as u16, wz.max(0.0).floor() as u16)
            })
        })
}

fn entity_to_target_cells(sim: &Simulation, rules: &RuleSet, a: u64, b: u64) -> Option<f32> {
    if let Some(dist_sq) =
        crate::sim::world::fps_units_allied::footprint_distance_sq_leptons(sim, rules, a, b)
    {
        return Some((dist_sq as f64).sqrt() as f32 / 256.0);
    }
    entity_distance_cells(sim, a, b)
}

/// The nearest live entity within `radius` cells, in stable-id order.
pub(super) fn nearest_live_in_range(
    sim: &Simulation,
    rules: &RuleSet,
    source: u64,
    radius_cells: f32,
    predicate: impl Fn(&GameEntity) -> bool,
) -> Option<u64> {
    let mut best: Option<(f32, u64)> = None;
    for (id, entity) in sim.substrate.entities.iter_sorted() {
        if id == source || !predicate(entity) || !is_live(sim, id) {
            continue;
        }
        let Some(distance) = entity_to_target_cells(sim, rules, source, id) else {
            continue;
        };
        if distance > radius_cells {
            continue;
        }
        if best.is_none_or(|(best_distance, _)| distance < best_distance) {
            best = Some((distance, id));
        }
    }
    best.map(|(_, id)| id)
}

fn aimed_live(
    sim: &Simulation,
    aim: &FpsSovYuriAim,
    predicate: impl Fn(&GameEntity) -> bool,
) -> Option<u64> {
    aim.target_id
        .filter(|&id| is_live(sim, id) && sim.substrate.entities.get(id).is_some_and(predicate))
}

fn cell_in_foundation(cell: (u16, u16), building_cell: (u16, u16), dimensions: (u16, u16)) -> bool {
    cell.0 >= building_cell.0
        && cell.1 >= building_cell.1
        && cell.0 < building_cell.0.saturating_add(dimensions.0.max(1))
        && cell.1 < building_cell.1.saturating_add(dimensions.1.max(1))
}

fn selected_weapon<'r>(
    entity: &GameEntity,
    object: &'r ObjectType,
    rules: &'r RuleSet,
) -> Option<&'r WeaponType> {
    let rank = entity.veterancy.rank();
    let (_, deployed) = combat_weapon::deploy_weapon(object, rank);
    let name = deployed
        .map(|(name, _)| name)
        .or_else(|| combat_weapon::secondary_for_tier(object, rank))
        .or_else(|| combat_weapon::primary_for_tier(object, rank))
        .or_else(|| object.weapon_at(WEAPON_SLOT_PRIMARY))?;
    rules.weapon(name)
}

fn primary_weapon<'r>(
    entity: &GameEntity,
    object: &'r ObjectType,
    rules: &'r RuleSet,
) -> Option<&'r WeaponType> {
    let rank = entity.veterancy.rank();
    let name = combat_weapon::primary_for_tier(object, rank)
        .or_else(|| object.weapon_at(WEAPON_SLOT_PRIMARY))?;
    rules.weapon(name)
}

fn has_primary_weapon(sim: &Simulation, id: u64, rules: &RuleSet) -> bool {
    let Some(entity) = sim.substrate.entities.get(id) else {
        return false;
    };
    let Some(object) = sim.object_type(entity.type_ref(), rules) else {
        return false;
    };
    primary_weapon(entity, object, rules).is_some()
}

// ---------------------------------------------------------------------------
// F key: per-unit interaction dispatcher
// ---------------------------------------------------------------------------

/// `F` on the piloted unit. The caller only needs to embed
/// [`FpsSovYuriModeState`] and pass the current crosshair.
pub fn fps_sov_yuri_interact_f(
    sim: &mut Simulation,
    _state: &mut FpsSovYuriModeState,
    id: u64,
    aim: FpsSovYuriAim,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    let Some(upper) = type_name(sim, id) else {
        return FpsSovYuriOutcome::default();
    };
    match upper.as_str() {
        "SHK" => interact_tesla_trooper(sim, id, rules, overlay_registry, effects),
        "IVAN" | "CIVAN" => interact_ivan(sim, id, &aim, rules),
        "HARV" | "SMIN" => interact_war_miner(sim, id, rules, overlay_registry, effects),
        "HTK" | "FLAKT" | "SAPC" | "YHVR" | "YAPC"
            if object_of(sim, id, rules).is_some_and(|obj| obj.passengers > 0) =>
        {
            // Use the same admission, distance and load-only behavior as the
            // shared driver dispatch. Boarding never transfers the camera.
            let out = super::fps_units_allied::fps_allied_interact_f(
                sim, id, aim.target_id, aim.cell, rules, overlay_registry, effects,
            );
            FpsSovYuriOutcome {
                consumed: out.consumed,
                message: out.message,
                tracer: out.tracer,
                new_attached_id: out.new_attached_id,
            }
        }
        "INIT" => interact_initiate(sim, id, rules, overlay_registry, effects),
        "ENGI" => interact_engineer(sim, id, &aim, rules, overlay_registry, effects),
        "TERROR" | "DTRUCK" => interact_suicide(sim, id, &upper, rules, overlay_registry, effects),
        _ => FpsSovYuriOutcome::default(),
    }
}

/// Tesla Trooper: acquire an adjacent owned overpowerable coil through
/// `tesla_charging`, immediately deliver the ElectricAssault impact and sample
/// the overpower latch. The shared `F` never fires a bullet.
fn interact_tesla_trooper(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    // A stale target makes `acquire_adjacent_tesla_coil` refuse; clear it so a
    // repeated F press refreshes the ring instead of doing nothing.
    let _ = sim.assign_target_represented(id, None, rules, effects);
    if !sim.acquire_adjacent_tesla_coil(id, rules, effects) {
        return FpsSovYuriOutcome::silent();
    }
    let Some(coil) =
        sim.substrate
            .entities
            .get(id)
            .and_then(|entity| match entity.attack_target.target() {
                Some(TargetKind::Entity(target)) => Some(target),
                _ => None,
            })
    else {
        return FpsSovYuriOutcome::consumed("特斯拉线圈已失效");
    };
    // Bullet::Detonate46937A: the ElectricAssault impact refreshes the coil's
    // charger list, then Building4400F9 samples the overpower latch.
    sim.substrate
        .electric_assault_detonation(id, Some(coil), rules.ares_form());
    let (interner, substrate, power_states) =
        (&sim.interner, &mut sim.substrate, &sim.power_states);
    Simulation::update_tesla_charge(interner, substrate, power_states, coil, rules);
    let overpowered = sim
        .substrate
        .entities
        .get(coil)
        .is_some_and(|building| building.building.tesla_charge.is_overpowered());
    let mut outcome = FpsSovYuriOutcome::consumed(if overpowered {
        "特斯拉线圈已过载"
    } else {
        "特斯拉线圈充能中"
    });
    outcome.new_attached_id = Some(coil);
    outcome.tracer = tracer(sim, id, coil, [0.65, 0.85, 1.0], false)
        .or_else(|| Some(([0.0; 3], [0.0; 3], [0.65, 0.85, 1.0], false)));
    outcome
}

/// Crazy Ivan (`IVAN`/`CIVAN`): plant a timed bomb on the aimed or nearest
/// vehicle, infantryman or building within 3.5 cells. Native `BombListClass`
/// admits friendly carriers too, so no alliance filter belongs here.
fn interact_ivan(
    sim: &mut Simulation,
    id: u64,
    aim: &FpsSovYuriAim,
    rules: &RuleSet,
) -> FpsSovYuriOutcome {
    let target = aimed_live(sim, aim, |entity| {
        matches!(
            entity.category(),
            EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Structure
        )
    })
    .or_else(|| {
        nearest_live_in_range(sim, rules, id, IVAN_PLANT_RANGE_CELLS, |entity| {
            matches!(
                entity.category(),
                EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Structure
            )
        })
    });
    let Some(target) = target else {
        return FpsSovYuriOutcome::silent();
    };
    if sim
        .substrate
        .entities
        .get(target)
        .is_some_and(|entity| entity.bomb.is_some())
    {
        let mut outcome = FpsSovYuriOutcome::consumed("目标身上已有炸弹");
        outcome.new_attached_id = Some(target);
        return outcome;
    }
    sim.bomb_attach(id, Some(target), None, rules);
    let attached = sim
        .substrate
        .entities
        .get(target)
        .is_some_and(|entity| entity.bomb.is_some());
    let mut outcome = if attached {
        FpsSovYuriOutcome::consumed("已放置定时炸弹")
    } else {
        FpsSovYuriOutcome::consumed("无法在该目标上放置炸弹")
    };
    if attached {
        outcome.new_attached_id = Some(target);
    }
    outcome.tracer = tracer(sim, id, target, [1.0, 0.35, 0.25], true);
    outcome
}

/// War Miner: F mines the current or an adjacent ore cell. Left click stays
/// free for the type's self-defence `M60`.
fn interact_war_miner(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    if !sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| entity.miner.as_ref())
        .is_some()
    {
        return FpsSovYuriOutcome::consumed("该单位没有采矿舱");
    }
    if sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| entity.miner.as_ref())
        .is_some_and(|miner| miner.is_full())
    {
        return FpsSovYuriOutcome::consumed("矿舱已满");
    }
    match crate::sim::world::fps_specials_a::fps_harvest_ore_step(
        sim,
        id,
        rules,
        overlay_registry,
        effects,
    ) {
        Ok((gained, stored)) => {
            FpsSovYuriOutcome::consumed(format!("已采集矿石 +{gained}（矿舱 {stored}）"))
        }
        Err(message) => FpsSovYuriOutcome::consumed(message),
    }
}

fn fps_transport_unload(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) {
    let category = sim.substrate.entities.get(id).map(GameEntity::category);
    match category {
        Some(EntityCategory::Aircraft) => {
            let _ = crate::sim::transport_unload::mission_unload(
                sim,
                id,
                rules,
                overlay_registry,
                effects,
            );
        }
        Some(EntityCategory::Unit) => {
            let _ = crate::sim::transport_unload::unit_mission_unload(
                sim,
                rules,
                id,
                effects,
            );
        }
        _ => {}
    }
}

/// Initiate: garrison the nearest `CanOccupyBuildings` structure, or vacate
/// the structure the infantryman currently occupies.
fn interact_initiate(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    if sim
        .substrate
        .entities
        .get(id)
        .is_some_and(|entity| entity.lifecycle.in_limbo())
    {
        let host = sim
            .substrate
            .entities
            .iter_sorted()
            .find_map(|(building_id, building)| {
                building
                    .passenger_role()
                    .occupants()
                    .ids()
                    .contains(&id)
                    .then_some(building_id)
            });
        let Some(host) = host else {
            return FpsSovYuriOutcome::consumed("当前不在可撤离的建筑内");
        };
        let ejected = crate::sim::passenger::garrison_eject::sell_building_occupants(
            sim,
            rules,
            overlay_registry,
            host,
            crate::sim::passenger::garrison_eject::GarrisonEjectMode::Release,
            effects,
        );
        return if ejected > 0 {
            FpsSovYuriOutcome::consumed("已撤出建筑")
        } else {
            FpsSovYuriOutcome::consumed("无法撤出建筑")
        };
    }
    if sim.foot_enter_nearest_occupiable(id, rules, effects) {
        FpsSovYuriOutcome::consumed("正在进入可驻守建筑")
    } else {
        FpsSovYuriOutcome::silent()
    }
}

/// Engineer: capture an enemy/neutral building, repair a damaged allied
/// building or a bridge hut, through the shared engineer action owner.
fn interact_engineer(
    sim: &mut Simulation,
    id: u64,
    aim: &FpsSovYuriAim,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    let target = aimed_live(sim, aim, |entity| {
        entity.category() == EntityCategory::Structure
    })
    .or_else(|| {
        nearest_live_in_range(sim, rules, id, ENGINEER_INTERACT_RANGE_CELLS, |entity| {
            entity.category() == EntityCategory::Structure
        })
    });
    let Some(target) = target else {
        return FpsSovYuriOutcome::silent();
    };
    let Some(action) = sim.engineer_building_action(id, target, rules) else {
        return FpsSovYuriOutcome::consumed("无法对该建筑执行工程作业");
    };
    let description = match action {
        EngineerBuildingAction::Capture => "正在占领建筑",
        EngineerBuildingAction::Damage => "正在破坏建筑",
        EngineerBuildingAction::Repair(_) => "正在修复建筑",
        EngineerBuildingAction::EnterHospital => "正在进入医院",
        EngineerBuildingAction::EnterGrinder => "正在进入回收站",
        EngineerBuildingAction::NoEnter => return FpsSovYuriOutcome::consumed("无法进入该建筑"),
    };
    // Retail Capture: take the building as the destination and queue the
    // Capture mission; when the engineer already stands on the foundation the
    // per-cell body executes the capture/repair in this same press.
    let _ = sim.assign_destination_represented(
        id,
        Some(NavTargetRef::object(target)),
        rules, effects,
    );
    let now = sim.session.binary_frame();
    let _ = sim.mission_queue_exact(
        id,
        MissionId::from_known(MissionType::Capture),
        1,
        now,
        &LiveReadyInputProvider { rules },
    );
    let on_foundation = entity_cell(sim, id).is_some_and(|engineer_cell| {
        entity_cell(sim, target).is_some_and(|building_cell| {
            object_of(sim, target, rules).is_some_and(|object| {
                cell_in_foundation(engineer_cell, building_cell, object.foundation.dimensions())
            })
        })
    });
    if on_foundation {
        let _ = sim.infantry_per_cell_building_entry(id, rules, overlay_registry, effects);
    }
    let mut outcome = FpsSovYuriOutcome::consumed(description);
    outcome.new_attached_id = Some(target);
    outcome.tracer = tracer(sim, id, target, [0.4, 1.0, 0.5], false);
    outcome
}

/// Terrorist / Demolition Truck: detonate immediately. The Demolition Truck
/// leaves radiation at the detonation cell.
fn interact_suicide(
    sim: &mut Simulation,
    id: u64,
    upper: &str,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    let before = sim.substrate.entities.get(id).and_then(|entity| {
        let object = sim.object_type(entity.type_ref(), rules)?;
        let weapon = primary_weapon(entity, object, rules);
        Some((
            (entity.position.rx(), entity.position.ry()),
            entity.owner(),
            (
                weapon.map_or(500, |weapon| weapon.rad_level.max(50)),
                weapon
                    .and_then(|weapon| weapon.warhead.as_deref())
                    .and_then(|warhead| rules.warhead(warhead))
                    .map_or(4, |warhead| warhead.cell_spread_f64.trunc() as i32),
                weapon.and_then(|weapon| weapon.rad_type.clone()),
            ),
        ))
    });
    if !sim.fps_suicide_shot(id, rules, overlay_registry, effects) {
        return FpsSovYuriOutcome::consumed("当前无法自爆");
    }
    if upper == "DTRUCK"
        && let Some(((rx, ry), owner, (rad_level, spread, rad_type))) = before
    {
        let detonation = crate::sim::radiation::RadDetonation {
            rx,
            ry,
            rad_level,
            spread,
            rad_type,
            firing_house: Some(owner),
            invoker: Some(id),
        };
        let frame = sim.session.binary_frame();
        let theater = sim.session.theater().to_owned();
        sim.radiation.apply_detonation(
            detonation,
            frame,
            &theater,
            rules,
            sim.resolved_terrain.as_ref(),
            &mut sim.lighting_sources,
        );
        return FpsSovYuriOutcome::consumed("自爆并释放辐射");
    }
    FpsSovYuriOutcome::consumed("已自爆")
}

// ---------------------------------------------------------------------------
// R key: special switch / RTB dispatcher
// ---------------------------------------------------------------------------

/// `R` on the piloted unit: Boris weapon switch, War Miner RTB,
/// or the transports' Unload-All hotkey.
pub fn fps_sov_yuri_special_r(
    sim: &mut Simulation,
    state: &mut FpsSovYuriModeState,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    let Some(upper) = type_name(sim, id) else {
        return FpsSovYuriOutcome::default();
    };
    match upper.as_str() {
        "BORIS" => {
            let mode = state.boris_mode.entry(id).or_default();
            *mode = match mode {
                FpsBorisWeaponMode::Rifle => FpsBorisWeaponMode::LaserAirstrike,
                FpsBorisWeaponMode::LaserAirstrike => FpsBorisWeaponMode::Rifle,
            };
            let next_mode = *mode;
            if next_mode == FpsBorisWeaponMode::Rifle {
                state.pending_boris.remove(&id);
                sim.airstrike_clear_target(id, rules, effects);
            }
            FpsSovYuriOutcome::consumed(match next_mode {
                FpsBorisWeaponMode::Rifle => "鲍里斯：步枪（已取消空袭激光）",
                FpsBorisWeaponMode::LaserAirstrike => "鲍里斯：激光空袭指示",
            })
        }
        "HARV" => war_miner_return_to_refinery(sim, id, rules, overlay_registry, effects),
        "HTK" | "FLAKT" | "SAPC" | "YAPC" => {
            let count = sim
                .substrate
                .entities
                .get(id)
                .and_then(|entity| entity.passenger_role().cargo().map(|cargo| cargo.count()))
                .unwrap_or(0);
            if count == 0 {
                return FpsSovYuriOutcome::consumed("货舱为空");
            }
            fps_transport_unload(sim, id, rules, overlay_registry, effects);
            FpsSovYuriOutcome::consumed(format!("全部卸下 {count} 名乘客"))
        }
        _ => FpsSovYuriOutcome::default(),
    }
}

fn war_miner_return_to_refinery(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    let Some(dock_types) = sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| {
            entity
                .miner
                .as_ref()
                .map(|_| sim.object_type(entity.type_ref(), rules))
        })
        .flatten()
        .map(|object| object.dock.clone())
        .filter(|dock| !dock.is_empty())
    else {
        return FpsSovYuriOutcome::consumed("该采矿车没有配置精炼厂坞");
    };
    let Some(bay) = crate::sim::miner::miner_system::find_docking_bay(
        sim,
        rules,
        id,
        &dock_types,
        false,
        false,
        effects,
    ) else {
        return FpsSovYuriOutcome::consumed("没有可用的精炼厂");
    };
    if let Some(credits) =
        crate::sim::world::fps_specials_a::fps_unload_miner_if_at_refinery(sim, id, rules)
    {
        let mut outcome =
            FpsSovYuriOutcome::consumed(format!("已自动返回精炼厂倒矿（+{credits} 资金）"));
        outcome.new_attached_id = Some(bay);
        outcome.tracer = tracer(sim, id, bay, [0.9, 0.9, 0.4], false);
        return outcome;
    }
    let _ = sim.assign_destination_represented(
        id,
        Some(NavTargetRef::object(bay)),
        rules, effects,
    );
    let now = sim.session.binary_frame();
    let _ = sim.mission_queue_exact(
        id,
        MissionId::from_known(MissionType::Harvest),
        1,
        now,
        &LiveReadyInputProvider { rules },
    );
    sim.fps_miner_auto_return = Some((id, bay));
    let mut outcome = FpsSovYuriOutcome::consumed("正在自动驶回精炼厂倒矿");
    outcome.new_attached_id = Some(bay);
    outcome.tracer = tracer(sim, id, bay, [0.9, 0.9, 0.4], false);
    outcome
}

// ---------------------------------------------------------------------------
// Boris laser airstrike
// ---------------------------------------------------------------------------

fn boris_owner_and_laser_range(
    sim: &Simulation,
    id: u64,
    rules: &RuleSet,
) -> Option<(InternedId, f32)> {
    sim.substrate.entities.get(id).map(|entity| {
        let tier = entity.veterancy.rank();
        let laser_range = sim
            .object_type(entity.type_ref(), rules)
            .and_then(|obj| {
                combat_weapon::secondary_for_tier(obj, tier)
                    .or_else(|| obj.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
                    .or_else(|| combat_weapon::primary_for_tier(obj, tier))
            })
            .and_then(|wname| rules.weapon(wname))
            .map(|w| w.range_leptons as f32 / 256.0)
            .filter(|&r| r > 0.5)
            .unwrap_or(10.0)
            * sim.fps_range_mult();
        (entity.owner(), laser_range)
    })
}

/// Auto-cancel Boris's active building airstrike designation if Boris leaves
/// laser designation range (or the building is destroyed), clearing the laser,
/// airstrike manager target, and crimson targeting tint on the building.
pub(crate) fn fps_step_boris_airstrike_range(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) -> bool {
    let Some(target) = sim.substrate.airstrike_target(id) else {
        return false;
    };
    let max_laser_range = boris_owner_and_laser_range(sim, id, rules)
        .map_or(0.0, |(_, r)| r);
    let target_alive = sim.substrate.entities.get(target).is_some_and(|t| {
        t.category() == EntityCategory::Structure
            && t.lifecycle.object_alive()
            && t.health.current() > 0
    });
    let out_of_range = !target_alive
        || entity_to_target_cells(sim, rules, id, target)
            .is_none_or(|dist| dist > max_laser_range);
    if out_of_range {
        sim.airstrike_clear_target(id, rules, effects);
        return true;
    }
    false
}

/// Enforce range-bound cleanup for every active Boris laser designation,
/// even if the player switches control away from Boris after locking on.
pub(crate) fn fps_step_all_boris_airstrike_ranges(
    sim: &mut Simulation,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) {
    let active_owners: Vec<u64> = sim
        .substrate
        .active_airstrike_target_owners()
        .into_iter()
        .filter(|&id| type_name(sim, id).as_deref() == Some("BORIS"))
        .collect();
    for id in active_owners {
        let _ = fps_step_boris_airstrike_range(sim, id, rules, effects);
    }
    if sim.fps_sov_yuri_state.pending_boris.is_empty() {
        return;
    }
    let mut pending = std::mem::take(&mut sim.fps_sov_yuri_state.pending_boris);
    pending.retain(|&id, &mut (target, force)| {
        if !sim.fps_boris_is_airstrike_mode(id) || sim.airstrike_target(id) != Some(target) {
            return false;
        }
        let valid = sim.substrate.entities.get(id).is_some_and(|owner| {
            owner.lifecycle.object_alive() && !owner.lifecycle.in_limbo()
                && owner.health.current() > 0 && owner.airstrike_link() == Some(id)
                && sim.substrate.entities.get(target).is_some_and(|t| {
                    !t.lifecycle.in_limbo() && (force || !is_ally(sim, owner.owner(), t.owner()))
                })
        });
        if !valid {
            sim.airstrike_clear_target(id, rules, effects);
            return false;
        }
        !sim.fps_start_followup_strike(id, target, rules, effects)
    });
    sim.fps_sov_yuri_state.pending_boris = pending;
}

/// Boris' Left Click in `LaserAirstrike` mode: lock the aimed enemy building
/// (or a friendly one under Ctrl force-fire) for `AirstrikeClass::StartStrike`,
/// summoning the real MiGs through `create_airstrike_aircraft`. In `Rifle`
/// mode this returns `None` so the ordinary `AKM` bullet fires.
pub fn fps_boris_laser_airstrike(
    sim: &mut Simulation,
    state: &mut FpsSovYuriModeState,
    id: u64,
    aim: FpsSovYuriAim,
    rules: &RuleSet,
    _overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> Option<FpsSovYuriOutcome> {
    let upper = type_name(sim, id)?;
    if upper != "BORIS" {
        return None;
    }
    if state.boris_mode.get(&id).copied().unwrap_or_default() != FpsBorisWeaponMode::LaserAirstrike
    {
        return None;
    }
    let resolved_target = aim.target_id.or_else(|| {
        let (rx, ry) = aim.cell?;
        sim.substrate.occupancy.first_building_on_layer(
            rx,
            ry,
            crate::sim::movement::locomotor::MovementLayer::Ground,
        )
    });
    let Some(target) = resolved_target else {
        // A missed pick must not drop a live designation: the beam and tint
        // stay until `airstrike_clear_target` (R) or the target dies. Consume
        // the click silently; a repeated tutorial line is pure HUD noise.
        return Some(FpsSovYuriOutcome::silent());
    };
    let Some(target_entity) = sim.substrate.entities.get(target) else {
        return Some(FpsSovYuriOutcome::silent());
    };
    if target_entity.category() != EntityCategory::Structure
        || !target_entity.lifecycle.object_alive()
        || target_entity.health.current() <= 0
    {
        return Some(FpsSovYuriOutcome::consumed("空袭指示仅限敌方建筑"));
    }
    let Some((owner, max_laser_range)) = boris_owner_and_laser_range(sim, id, rules) else {
        return Some(FpsSovYuriOutcome::consumed("空袭单位已失效"));
    };
    if !aim.force_fire && is_ally(sim, owner, target_entity.owner()) {
        return Some(FpsSovYuriOutcome::consumed("不能对友军建筑呼叫空袭"));
    }
    if let Some(dist_cells) = entity_to_target_cells(sim, rules, id, target)
        && dist_cells > max_laser_range
    {
        return Some(FpsSovYuriOutcome::consumed(format!(
            "超出激光指示距离（{dist_cells:.1} 格）"
        )));
    }
    let linked =
        sim.substrate.entities.get(id).is_some_and(|entity| {
            entity.airstrike_link().is_some() || entity.has_airstrike_marker()
        });
    if !linked {
        return Some(FpsSovYuriOutcome::consumed("当前无法呼叫空袭"));
    }
    if state.pending_boris.get(&id).is_some_and(|&(next, _)| next == target)
        && sim.airstrike_target(id) == Some(target)
    {
        return Some(FpsSovYuriOutcome::silent());
    }
    if sim.fps_mark_returning_strike(id, target) {
        state.pending_boris.insert(id, (target, aim.force_fire));
        return Some(FpsSovYuriOutcome::consumed("已标记下一目标，机群返航后自动出击"));
    }
    state.pending_boris.remove(&id);
    sim.airstrike_detonation(id, Some(target), rules, effects);
    // The continuous beam and target tint are drawn from `airstrike`, not
    // from a one-frame FPS tracer: keep the fake straight-line flash out of
    // the world so the real designation reads cleanly.
    Some(FpsSovYuriOutcome::consumed("激光已锁定，米格即将空袭"))
}

// ---------------------------------------------------------------------------
// Spawn-manager missiles (V3, Dreadnought, Boomer)
// ---------------------------------------------------------------------------

/// Direct-fire range, including the half-cell tolerance at the aimed cell's
/// edge. Preserve the native projectile's line-of-fire and elevation checks.
pub(crate) fn fps_launcher_weapon(
    sim: &Simulation,
    id: u64,
    rules: &RuleSet,
) -> Option<WeaponType> {
    let entity = sim.substrate.entities.get(id)?;
    let object = sim.object_type(entity.type_ref(), rules)?;
    let weapon = if object.id.eq_ignore_ascii_case("BSUB") {
        combat_weapon::secondary_for_tier(object, entity.veterancy.rank())
            .and_then(|name| rules.weapon(name))
            .or_else(|| primary_weapon(entity, object, rules))
    } else {
        primary_weapon(entity, object, rules)
    }?;
    let mut weapon = weapon.clone();
    if weapon.range_leptons >= 0 {
        weapon.range_leptons = ((weapon.range_leptons as f32 + 128.) * sim.fps_range_mult())
            .round() as i32;
    }
    // Same close-range policy as the existing direct-control fire gate.
    weapon.minimum_range_leptons = 0;
    Some(weapon)
}

/// Fire a rack already selected by the direct-control weapon resolver.
///
/// The parent's `SpawnManagerState` owns the pool: the docked `ReadyDocked`
/// slots are the available rounds, the slot timers enforce
/// `SpawnReloadRate`/`SpawnRegenRate`, and the manager's `SpawnTimer` enforces
/// the inter-launch cadence. This function only hands the target to the
/// manager and asks it to run; the manager launches the real
/// `V3ROCKET`/`DMISL`/`CMISL` children in the world, so AA defenses can
/// intercept them in flight. The volley size is exactly the ready subset of
/// `slots()`, never an invented count.
pub fn fps_try_fire_spawner_missiles(
    sim: &mut Simulation,
    id: u64,
    aim: FpsSovYuriAim,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> Option<FpsSovYuriOutcome> {
    let upper = type_name(sim, id)?;
    let expected_type = match upper.as_str() {
        "V3" => "V3ROCKET",
        "DRED" | "DREAD" | "VLAD" => "DMISL",
        "BSUB" => "CMISL",
        _ => return None,
    };
    let Some(target) = aim_target_kind(&aim) else {
        // Nothing aimed: consume the trigger silently rather than firing the
        // hull gun and printing another "no target" nag line.
        return Some(FpsSovYuriOutcome::silent());
    };
    let binary_frame = sim.session.binary_frame();
    let frame = binary_frame as i32;
    let owner_busy_or_out_of_range = {
        let Some(entity) = sim.substrate.entities.get(id) else {
            return None;
        };
        let is_moving = if sim.is_network_hero(id) {
            sim.fps_is_walking(id)
        } else {
            crate::sim::movement::motion_query::is_moving(entity) == Some(true)
                || crate::sim::movement::motion_query::is_moving_now(
                    entity,
                    crate::sim::movement::SpeedRules::new(rules, &sim.interner, &sim.houses),
                    binary_frame,
                )
        };
        let max_range_cells = fps_launcher_weapon(sim, id, rules)
            .filter(|w| w.range_leptons >= 0)
            .map_or(f32::INFINITY, |w| w.range_leptons as f32 / 256.0);
        let target_xy = match target {
            crate::sim::combat::TargetKind::Entity(tid) => sim.substrate.entities.get(tid).map(|e| {
                (
                    e.position.rx() as f32 + e.position.sub_x().to_num::<f32>() / 256.0,
                    e.position.ry() as f32 + e.position.sub_y().to_num::<f32>() / 256.0,
                )
            }),
            crate::sim::combat::TargetKind::Cell(rx, ry) => {
                Some((rx as f32 + 0.5, ry as f32 + 0.5))
            }
        };
        let owner_xy = (
            entity.position.rx() as f32 + entity.position.sub_x().to_num::<f32>() / 256.0,
            entity.position.ry() as f32 + entity.position.sub_y().to_num::<f32>() / 256.0,
        );
        let out_of_range = target_xy.is_some_and(|(tx, ty)| {
            (tx - owner_xy.0).hypot(ty - owner_xy.1) > max_range_cells
        });
        is_moving || out_of_range
    };
    if owner_busy_or_out_of_range {
        // Never latch `spawn_manager.set_target` while the launcher hull is still
        // moving or the aimed point is out of weapon range, otherwise missiles
        // raise or launch unexpectedly once the hull settles. Return `consumed: false`
        // so callers do not trigger fire cooldown/animation/sound either.
        return Some(FpsSovYuriOutcome::default());
    }
    crate::sim::spawn_manager::commit_spawn_manager_pool(sim, id, rules, effects);
    let (slots_len, ready, timer_left, pool_name, mode) = {
        let entity = sim.substrate.entities.get(id)?;
        let manager = entity.spawn_manager.as_ref()?;
        let pool_name = sim
            .interner
            .resolve(manager.spawn_type())
            .to_ascii_uppercase();
        (
            manager.slots().len(),
            manager
                .slots()
                .iter()
                .filter(|slot| slot.state() == SpawnSlotState::ReadyDocked)
                .count(),
            manager.spawn_timer().remaining(frame),
            pool_name,
            manager.mode(),
        )
    };
    if !pool_name.eq_ignore_ascii_case(expected_type) {
        return None;
    }
    if ready == 0 || mode != SpawnManagerMode::Idle || timer_left > 0 {
        // A repeated click cannot redirect a live volley, spend the next
        // reload or flicker the firing animation while all slots are empty.
        return Some(FpsSovYuriOutcome::default());
    }
    if let Some(manager) = sim
        .substrate
        .entities
        .get_mut(id)
        .and_then(|entity| entity.spawn_manager.as_mut())
    {
        manager.set_target(Some(target));
        manager.trigger_ai_now(frame);
    }
    crate::sim::spawn_manager::spawn_manager_ai(sim, rules, id, effects);
    let launched_first = sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| entity.spawn_manager.as_ref())
        .is_some_and(|manager| manager.count_docked_spawns() < ready);
    if !launched_first {
        if let Some(manager) = sim
            .substrate
            .entities
            .get_mut(id)
            .and_then(|entity| entity.spawn_manager.as_mut())
        {
            manager.trigger_ai_now(frame);
        }
        crate::sim::spawn_manager::spawn_manager_ai(sim, rules, id, effects);
    }
    let after = sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| entity.spawn_manager.as_ref())
        .map_or(ready, |manager| manager.count_docked_spawns());
    let launched = ready.saturating_sub(after);
    if launched == 0 {
        return Some(FpsSovYuriOutcome::default());
    }
    let msg = format!("已发射导弹（发射 {launched}，待发 {after}/{slots_len}）");
    // The launched `V3ROCKET`/`DMISL`/`CMISL` entities are the visible
    // projectiles; a straight line from the launcher to the target would
    // draw over the real flight.
    Some(FpsSovYuriOutcome::consumed(msg))
}

// ---------------------------------------------------------------------------
// Virus toxic cloud
// ---------------------------------------------------------------------------

/// Spawn the first retail SHP animation from `warhead_anims` or `fallbacks`
/// that exists in `rules.art()` at the center of cell `(rx, ry)`.
fn fps_spawn_retail_shp_anim_at_cell(
    sim: &mut Simulation,
    rules: &RuleSet,
    rx: u16,
    ry: u16,
    warhead_anims: &[String],
    fallbacks: &[&str],
) {
    let chosen = warhead_anims
        .iter()
        .map(String::as_str)
        .chain(fallbacks.iter().copied())
        .find(|name| rules.art().anim_runtime_config(name).is_some());
    let Some(anim_name) = chosen else {
        return;
    };
    let z = sim
        .resolved_terrain
        .as_ref()
        .and_then(|t| t.cell(rx, ry))
        .map_or(0, |c| {
            i32::from(c.level as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
        });
    let coord = crate::sim::anim_class::AnimWorldCoord {
        x: i32::from(rx) * 256 + 128,
        y: i32::from(ry) * 256 + 128,
        z,
    };
    let (crx, cry, sub_x, sub_y, cz) = coord.to_cell_sub_z();
    let type_id = sim.interner.intern(anim_name);
    let descriptor =
        crate::sim::components::AnimClassSpawnDescriptor::new(type_id, crx, cry, sub_x, sub_y, cz);
    let _ = sim.spawn_anim_at_world(rules, descriptor, coord);
}

/// A `VIRUS` kill leaves a timed poison cloud at the victim's death cell.
pub fn fps_virus_on_kill_spawn_cloud(
    sim: &mut Simulation,
    state: &mut FpsSovYuriModeState,
    virus_id: u64,
    victim_id: u64,
    force_fire: bool,
    rules: &RuleSet,
) -> bool {
    if type_name(sim, virus_id).as_deref() != Some("VIRUS") {
        return false;
    }
    let (Some(virus), Some(victim)) = (
        sim.substrate.entities.get(virus_id),
        sim.substrate.entities.get(victim_id),
    ) else {
        return false;
    };
    if victim.category() != EntityCategory::Infantry
        || (victim.health.current() > 0 && victim.lifecycle.object_alive())
    {
        return false;
    }
    let Some(object) = sim.object_type(virus.type_ref(), rules) else {
        return false;
    };
    let primary = primary_weapon(virus, object, rules);
    let damage = primary.map_or(VIRUS_CLOUD_FALLBACK_DAMAGE, |weapon| weapon.damage.max(1));
    let warhead_anims = primary
        .and_then(|weapon| rules.weapon_warhead(weapon))
        .map(|wh| wh.anim_list.clone())
        .unwrap_or_default();
    let warhead = primary
        .and_then(|weapon| weapon.warhead.as_deref())
        .map(|name| sim.interner.intern(name))
        .unwrap_or_else(|| sim.interner.intern(&rules.bridge_warheads.c4_name));
    let vrx = victim.position.rx();
    let vry = victim.position.ry();
    state.virus_clouds.push(FpsVirusCloud {
        owner: virus.owner(),
        owner_id: virus_id,
        rx: vrx,
        ry: vry,
        damage,
        radius_cells: VIRUS_CLOUD_RADIUS_CELLS,
        ticks_left: VIRUS_CLOUD_TICKS,
        tick_interval: VIRUS_CLOUD_INTERVAL,
        tick_accum: 0,
        force_fire,
        warhead,
    });
    fps_spawn_retail_shp_anim_at_cell(
        sim,
        rules,
        vrx,
        vry,
        &warhead_anims,
        &["VIRUSG", "S_CLOUDS", "GASCLD"],
    );
    true
}

/// Advance every live virus cloud. Each pulse damages non-friendly (or, under
/// force-fire, all non-immune) infantry inside the cloud. Returns the number
/// of clouds still alive.
pub fn fps_step_virus_clouds(
    sim: &mut Simulation,
    state: &mut FpsSovYuriModeState,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> usize {
    let clouds = std::mem::take(&mut state.virus_clouds);
    let mut remaining = Vec::with_capacity(clouds.len());
    for mut cloud in clouds {
        cloud.ticks_left = cloud.ticks_left.saturating_sub(1);
        cloud.tick_accum = cloud.tick_accum.saturating_add(1);
        if cloud.tick_accum >= cloud.tick_interval.max(1) {
            cloud.tick_accum = 0;
            let victims: Vec<u64> = sim
                .substrate
                .entities
                .iter_sorted()
                .filter_map(|(id, entity)| {
                    if entity.category() != EntityCategory::Infantry || id == cloud.owner_id {
                        return None;
                    }
                    if !entity.lifecycle.object_alive()
                        || entity.lifecycle.in_limbo()
                        || entity.health.current() <= 0
                    {
                        return None;
                    }
                    if !cloud.force_fire && is_ally(sim, cloud.owner, entity.owner()) {
                        return None;
                    }
                    let object = sim.object_type(entity.type_ref(), rules)?;
                    if object.immune || object.immune_to_poison {
                        return None;
                    }
                    let cell = (entity.position.rx(), entity.position.ry());
                    (cell_distance_cells((cloud.rx, cloud.ry), cell) <= cloud.radius_cells)
                        .then_some(id)
                })
                .collect();
            for victim in victims {
                let event = EntityDamageEvent::direct_receiver(
                    victim,
                    cloud.damage,
                    0,
                    cloud.owner_id,
                    Some(cloud.owner),
                    cloud.warhead,
                    ReceiverCallFlags {
                        ignore_defenses: false,
                        arg6: false,
                    },
                );
                sim.commit_direct_damage_receiver(rules, overlay_registry, event, effects);
            }
        }
        if cloud.ticks_left > 0 {
            remaining.push(cloud);
        }
    }
    state.virus_clouds = remaining;
    state.virus_clouds.len()
}

// ---------------------------------------------------------------------------
// Mastermind overload
// ---------------------------------------------------------------------------

/// One FPS tick of the Mastermind overload (`CaptureManagerClass::Update
/// @ 0x00471A50`). While the captive count exceeds `OverloadCount[0]`, the
/// matching `OverloadFrames=` row gates a self-hit with `C4Warhead=`.
/// Returns the damage applied this tick (0 when no pulse fired).
pub fn fps_step_mastermind_overload(
    sim: &mut Simulation,
    mode: &mut FpsSovYuriModeState,
    mind_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> i32 {
    let Some((count, pip)) = sim
        .substrate
        .entities
        .get(mind_id)
        .and_then(|entity| entity.capture_manager.as_ref())
        .map(|manager| {
            let count = manager.count();
            (count, manager.overload_pip_state(count))
        })
    else {
        let _ = mode.mastermind_overload_tick.remove(&mind_id);
        return 0;
    };
    let Some(&first) = rules.mind_control.overload_count.first() else {
        let _ = mode.mastermind_overload_tick.remove(&mind_id);
        return 0;
    };
    if count <= first || pip.is_none() {
        let _ = mode.mastermind_overload_tick.remove(&mind_id);
        return 0;
    }
    let mut index = 0usize;
    while index + 1 < rules.mind_control.overload_count.len() {
        index += 1;
        if count <= rules.mind_control.overload_count[index] {
            break;
        }
    }
    let frames = rules
        .mind_control
        .overload_frames
        .get(index)
        .copied()
        .unwrap_or(0)
        .max(1) as u32;
    let tick = mode.mastermind_overload_tick.entry(mind_id).or_insert(0);
    *tick = tick.wrapping_add(1);
    if *tick < frames {
        return 0;
    }
    *tick = 0;
    let damage = rules
        .mind_control
        .overload_damage
        .get(index)
        .copied()
        .unwrap_or(0);
    if damage <= 0 {
        return 0;
    }
    let warhead = sim.interner.intern(&rules.bridge_warheads.c4_name);
    let event = EntityDamageEvent::direct_receiver(
        mind_id,
        damage,
        0,
        RAD_NO_ATTACKER,
        None,
        warhead,
        ReceiverCallFlags {
            ignore_defenses: true,
            arg6: false,
        },
    );
    sim.commit_direct_damage_receiver(rules, overlay_registry, event, effects);
    damage
}

// ---------------------------------------------------------------------------
// Floating Disc hover
// ---------------------------------------------------------------------------

/// A `DISK` hovering directly above a hostile (or force-fired) building
/// applies one of three effects every `DISK_HOVER_PERIOD` ticks:
///
/// - a power plant (`Power>0`) blackouts the victim house,
/// - a refinery (`Refinery=yes`) has credits siphoned to the disc owner,
/// - a building with a primary weapon has its rearm timer stunned.
pub fn fps_step_floating_disc_hover(
    sim: &mut Simulation,
    mode: &mut FpsSovYuriModeState,
    disk_id: u64,
    force_fire: bool,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsSovYuriOutcome {
    let _ = (overlay_registry, effects);
    if type_name(sim, disk_id).as_deref() != Some("DISK") {
        return FpsSovYuriOutcome::default();
    }
    let Some(disk_cell) = entity_cell(sim, disk_id) else {
        return FpsSovYuriOutcome::default();
    };
    let Some(building_id) = sim.substrate.occupancy.first_building_on_layer(
        disk_cell.0,
        disk_cell.1,
        MovementLayer::Ground,
    ) else {
        let _ = mode.disk_hover_tick.remove(&disk_id);
        return FpsSovYuriOutcome::consumed("下方没有建筑");
    };
    let (Some(disk_owner), Some(building_owner), Some(object)) = (
        sim.substrate.entities.get(disk_id).map(GameEntity::owner),
        sim.substrate
            .entities
            .get(building_id)
            .map(GameEntity::owner),
        object_of(sim, building_id, rules),
    ) else {
        return FpsSovYuriOutcome::default();
    };
    if !force_fire && is_ally(sim, disk_owner, building_owner) {
        let _ = mode.disk_hover_tick.remove(&disk_id);
        return FpsSovYuriOutcome::consumed("不能干扰友军建筑");
    }
    let tick = mode.disk_hover_tick.entry(disk_id).or_insert(0);
    *tick = tick.wrapping_add(1);
    if *tick % DISK_HOVER_PERIOD != 0 {
        return FpsSovYuriOutcome::silent();
    }
    let (is_power_plant, is_refinery) = (object.power > 0, object.refinery);
    let is_defense = !is_power_plant && !is_refinery && has_primary_weapon(sim, building_id, rules);
    let frame = sim.session.binary_frame();
    let mut outcome = FpsSovYuriOutcome::silent();
    if is_power_plant {
        sim.power_states
            .house_mut(building_owner)
            .start_blackout(frame, DISK_BLACKOUT_FRAMES);
        outcome.message = Some("悬浮飞碟切断了电力供应".to_owned());
    } else if is_refinery {
        let available = sim
            .houses
            .get(&building_owner)
            .map_or(0, |house| house.economy().credits());
        let siphon = available.clamp(0, DISK_REFINERY_SIPHON_CREDITS);
        if siphon > 0 {
            if let Some(house) = sim.houses.get_mut(&building_owner) {
                house.economy_mut().add_credits(-siphon);
            }
            if let Some(house) = sim.houses.get_mut(&disk_owner) {
                house.economy_mut().add_credits(siphon);
            }
        }
        outcome.message = Some(format!("悬浮飞碟吸取资金 +{siphon}"));
    } else if is_defense {
        if let Some(building) = sim.substrate.entities.get_mut(building_id) {
            building
                .seldom.rearm_timer
                .start(frame as i32, DISK_DEFENSE_STUN_FRAMES);
        }
        outcome.message = Some("悬浮飞碟瘫痪了防御武器".to_owned());
    } else {
        outcome.message = Some("悬浮飞碟悬浮于目标上方".to_owned());
    }
    outcome.tracer = tracer(sim, disk_id, building_id, [1.0, 0.2, 0.9], true);
    outcome
}

// ---------------------------------------------------------------------------
// Magnetron dual attack
// ---------------------------------------------------------------------------

/// `TELE` Magnetron left click. Vehicles levitate on the shared FPS magnet
/// beam; buildings cannot be lifted, so they take the direct Mag-beam weapon
/// attack instead.
pub fn fps_magnetron_dual_attack(
    sim: &mut Simulation,
    id: u64,
    target_id: u64,
    aim_world: [f32; 3],
    force_fire: bool,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> Option<FpsSovYuriOutcome> {
    if type_name(sim, id).as_deref() != Some("TELE") || !is_live(sim, target_id) {
        return None;
    }
    let (caster_owner, target_owner, target_category) = {
        let caster = sim.substrate.entities.get(id)?;
        let target = sim.substrate.entities.get(target_id)?;
        (caster.owner(), target.owner(), target.category())
    };
    if !force_fire && is_ally(sim, caster_owner, target_owner) {
        return Some(FpsSovYuriOutcome::consumed("不能对友军使用磁暴光束"));
    }
    match target_category {
        EntityCategory::Structure => fps_magnetron_building_beam(
            sim,
            id,
            target_id,
            force_fire,
            rules,
            overlay_registry,
            effects,
        ),
        EntityCategory::Unit => {
            if fps_magnetron_vehicle_beam(sim, id, target_id, aim_world) {
                let mut outcome = FpsSovYuriOutcome::consumed("磁暴光束已举起载具");
                outcome.new_attached_id = Some(target_id);
                outcome.tracer = tracer(sim, id, target_id, [0.7, 0.85, 1.0], false);
                Some(outcome)
            } else {
                Some(FpsSovYuriOutcome::consumed("无法举起该载具"))
            }
        }
        _ => Some(FpsSovYuriOutcome::consumed("磁暴光束只能作用于载具或建筑")),
    }
}

/// Levitate/pull a vehicle on the existing FPS magnet beam. Release crash
/// damage is applied by `step_fps_magnetron`/`step_fps_magnet_falling`.
pub fn fps_magnetron_vehicle_beam(
    sim: &mut Simulation,
    id: u64,
    target_id: u64,
    aim_world: [f32; 3],
) -> bool {
    if type_name(sim, id).as_deref() != Some("TELE") || !is_live(sim, target_id) {
        return false;
    }
    if sim
        .substrate
        .entities
        .get(target_id)
        .is_some_and(|target| target.category() != EntityCategory::Unit)
    {
        return false;
    }
    let _ = sim.set_fps_magnet_beam(Some((id, Some(target_id), aim_world)));
    true
}

/// A building cannot be lifted, so the Magnetron fires its Mag-beam weapon
/// directly through the shared fire transaction.
pub fn fps_magnetron_building_beam(
    sim: &mut Simulation,
    id: u64,
    target_id: u64,
    force_fire: bool,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> Option<FpsSovYuriOutcome> {
    if type_name(sim, id).as_deref() != Some("TELE") || !is_live(sim, target_id) {
        return None;
    }
    let (caster_owner, target_owner, target_category) = {
        let caster = sim.substrate.entities.get(id)?;
        let target = sim.substrate.entities.get(target_id)?;
        (caster.owner(), target.owner(), target.category())
    };
    if target_category != EntityCategory::Structure {
        return None;
    }
    if !force_fire && is_ally(sim, caster_owner, target_owner) {
        return Some(FpsSovYuriOutcome::consumed("不能对友军建筑使用磁暴光束"));
    }
    let target = TargetKind::Entity(target_id);
    let error = crate::sim::combat::fire_error_world::FireSubject {
        world: &*sim,
        rules,
        fog: None,
        firer: sim.substrate.entities.get(id)?,
        obj: object_of(sim, id, rules)?,
        target: Some(target),
        weapon_index: 0,
    }
    .fire_error(true);
    if error != crate::sim::combat::fire_error::FireError::Ok {
        return Some(FpsSovYuriOutcome::consumed("磁暴光束无法击中该建筑"));
    }
    let _ = sim.commit_fire_visit(
        crate::sim::combat::world_fire::FireVisit::Direct {
            id,
            target,
            weapon_index: 0,
        },
        rules,
        overlay_registry,
        effects,
    );
    let mut outcome = FpsSovYuriOutcome::consumed("磁暴光束轰击建筑");
    outcome.tracer = tracer(sim, id, target_id, [0.7, 0.85, 1.0], true);
    Some(outcome)
}

// ---------------------------------------------------------------------------
// Chaos Drone gas
// ---------------------------------------------------------------------------

/// `CAOS` nerve gas: every hostile infantryman/vehicle within
/// `CHAOS_GAS_RADIUS_CELLS` becomes berserk (`TechnoClass+0x298`) and attacks
/// its own side. Returns how many units were newly affected.
pub fn fps_chaos_drone_gas(
    sim: &mut Simulation,
    id: u64,
    force_fire: bool,
    rules: &RuleSet,
) -> usize {
    if type_name(sim, id).as_deref() != Some("CAOS") {
        return 0;
    }
    let Some(owner) = sim.substrate.entities.get(id).map(GameEntity::owner) else {
        return 0;
    };
    let Some(center) = entity_cell(sim, id) else {
        return 0;
    };
    let candidates: Vec<u64> = sim
        .substrate
        .entities
        .iter_sorted()
        .filter_map(|(victim, entity)| {
            if victim == id
                || !matches!(
                    entity.category(),
                    EntityCategory::Infantry | EntityCategory::Unit
                )
                || !is_live(sim, victim)
            {
                return None;
            }
            if !force_fire && is_ally(sim, owner, entity.owner()) {
                return None;
            }
            let cell = (entity.position.rx(), entity.position.ry());
            (cell_distance_cells(center, cell) <= CHAOS_GAS_RADIUS_CELLS).then_some(victim)
        })
        .collect();
    let mut affected = 0;
    for victim in candidates {
        if let Some(entity) = sim.substrate.entities.get_mut(victim)
            && entity.berserk.start(CHAOS_GAS_BERSERK_FRAMES)
        {
            affected += 1;
        }
    }
    let warhead_anims = sim
        .substrate
        .entities
        .get(id)
        .and_then(|e| sim.object_type(e.type_ref(), rules))
        .and_then(|o| {
            o.weapon_at(WEAPON_SLOT_PRIMARY)
                .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
        })
        .and_then(|wname| rules.weapon(wname))
        .and_then(|w| rules.weapon_warhead(w))
        .map(|wh| wh.anim_list.clone())
        .unwrap_or_default();
    fps_spawn_retail_shp_anim_at_cell(
        sim,
        rules,
        center.0,
        center.1,
        &warhead_anims,
        &["GASCLD", "CHEMCLD", "S_CLOUDS"],
    );
    affected
}

// ---------------------------------------------------------------------------
// Yuri / Yuri Prime
// ---------------------------------------------------------------------------

/// `YURI`/`YURIPR` deployed `PsiWave`/`SuperPsiWave` shockwave. Yuri Prime
/// strictly skips every allied entity; Yuri's wave uses the same ally filter
/// unless force-fired. Immune-to-psionics targets are skipped. Returns how
/// many entities were struck.
pub fn fps_yuri_psi_shockwave(
    sim: &mut Simulation,
    id: u64,
    force_fire: bool,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> usize {
    let Some(upper) = type_name(sim, id) else {
        return 0;
    };
    if !matches!(upper.as_str(), "YURI" | "YURIPR") {
        return 0;
    }
    let Some((owner, center)) = sim
        .substrate
        .entities
        .get(id)
        .map(|entity| (entity.owner(), (entity.position.rx(), entity.position.ry())))
    else {
        return 0;
    };
    let Some((damage, radius_cells, warhead_id)) = (|| {
        let entity = sim.substrate.entities.get(id)?;
        let object = sim.object_type(entity.type_ref(), rules)?;
        let weapon = selected_weapon(entity, object, rules)?;
        let warhead = rules.weapon_warhead(weapon)?;
        let warhead_id = weapon
            .warhead
            .as_deref()
            .map(|name| sim.interner.intern(name))?;
        Some((
            weapon.damage,
            warhead.cell_spread_f64.max(0.0) as f32,
            warhead_id,
        ))
    })() else {
        return 0;
    };
    if damage <= 0 {
        return 0;
    }
    let strict_allies = upper == "YURIPR";
    let victims: Vec<u64> = sim
        .substrate
        .entities
        .iter_sorted()
        .filter_map(|(victim, entity)| {
            if victim == id || !is_live(sim, victim) {
                return None;
            }
            let allied = is_ally(sim, owner, entity.owner());
            if allied && (strict_allies || !force_fire) {
                return None;
            }
            let object = sim.object_type(entity.type_ref(), rules)?;
            if object.immune || object.immune_to_psionic_weapons || object.immune_to_psionics {
                return None;
            }
            let cell = (entity.position.rx(), entity.position.ry());
            (cell_distance_cells(center, cell) <= radius_cells).then_some(victim)
        })
        .collect();
    let mut struck = 0;
    for victim in victims {
        let event = EntityDamageEvent::direct_receiver(
            victim,
            damage,
            0,
            id,
            Some(owner),
            warhead_id,
            ReceiverCallFlags {
                ignore_defenses: false,
                arg6: false,
            },
        );
        sim.commit_direct_damage_receiver(rules, overlay_registry, event, effects);
        struck += 1;
    }
    let warhead_anims = sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| {
            let object = sim.object_type(entity.type_ref(), rules)?;
            let weapon = selected_weapon(entity, object, rules)?;
            Some(rules.weapon_warhead(weapon)?.anim_list.clone())
        })
        .unwrap_or_default();
    fps_spawn_retail_shp_anim_at_cell(
        sim,
        rules,
        center.0,
        center.1,
        &warhead_anims,
        &["RING1", "PSIWAVE"],
    );
    let _ = strict_allies;
    struck
}

/// Whether this Yuri infantryman may mind-control `target_id`. Stock `YURI`
/// (warhead `[Controller]`) cannot capture buildings; `YURIPR` (Yuri Prime)
/// can. The shared owner carries the armour and building gates.
pub fn fps_yuri_mind_control_admits(
    sim: &Simulation,
    yuri_id: u64,
    target_id: u64,
    rules: &RuleSet,
) -> bool {
    let Some(entity) = sim.substrate.entities.get(yuri_id) else {
        return false;
    };
    let Some(object) = sim.object_type(entity.type_ref(), rules) else {
        return false;
    };
    let Some(weapon) = primary_weapon(entity, object, rules) else {
        return false;
    };
    let Some(warhead) = rules.weapon_warhead(weapon) else {
        return false;
    };
    crate::sim::world::fps_specials_b::fps_mind_control_admits(
        sim, yuri_id, target_id, warhead, rules,
    )
}

// ---------------------------------------------------------------------------
// Per-unit helper adapters
// ---------------------------------------------------------------------------

/// `DESO` deployed radiation aura step, through the shared deploy-area owner.
pub fn fps_desolator_radiation_aura_step(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> bool {
    if type_name(sim, id).as_deref() != Some("DESO") {
        return false;
    }
    if !sim
        .substrate
        .entities
        .get(id)
        .is_some_and(|entity| entity.infantry_deploy_doing())
    {
        return false;
    }
    sim.fps_fire_deploy_area_weapon(id, rules, overlay_registry, effects)
}

/// `SCHP` Siege Chopper: grounded deploy-fire is available when the type has a
/// deploy weapon and the aircraft is on the ground.
pub fn fps_siege_chopper_can_ground_attack(sim: &Simulation, id: u64, rules: &RuleSet) -> bool {
    if type_name(sim, id).as_deref() != Some("SCHP") {
        return false;
    }
    let Some(entity) = sim.substrate.entities.get(id) else {
        return false;
    };
    if !entity.is_fully_deployed() {
        return false;
    }
    let Some(object) = sim.object_type(entity.type_ref(), rules) else {
        return false;
    };
    let (_, deployed) = combat_weapon::deploy_weapon(object, entity.veterancy.rank());
    let grounded = crate::sim::movement::air_movement::current_fly_height(
        entity,
        sim.resolved_terrain.as_ref(),
    ) <= 0;
    grounded && deployed.is_some()
}

/// `GATT` spin-down when the Gattling unit is not firing. Returns true when a
/// decay step was requested.
pub fn fps_gattling_spin_down(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) -> bool {
    let Some(entity) = sim.substrate.entities.get(id) else {
        return false;
    };
    if entity.attack_target.target().is_some() || entity.gattling.value() <= 0 {
        return false;
    }
    sim.gattling_update(id, rules, 1, effects);
    true
}

/// `BRUTE` crush immunity: `OmniCrushResistant=` or an infantryman whose
/// `Crushable=` key is off.
pub fn fps_brute_immune_to_crush(object: &ObjectType) -> bool {
    object.omni_crush_resistant
        || (object.category == crate::rules::object_type::ObjectCategory::Infantry
            && !object.crushable)
}

/// `ZEP` lethal-damage crash check. A Kirov at zero health above ground enters
/// `FootClass::Crash` instead of vanishing.
pub fn fps_zeppelin_crash_on_lethal(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> bool {
    if type_name(sim, id).as_deref() != Some("ZEP") {
        return false;
    }
    let Some(entity) = sim.substrate.entities.get(id) else {
        return false;
    };
    if entity.health.current() > 0 || entity.crash.is_crashing() {
        return false;
    }
    sim.foot_crash(id, None, rules, effects)
}

/// `SLAV` liberation: when an `SMIN`/slave refinery master has died, free its
/// slaves instead of leaving them bound to a dead manager.
pub fn fps_slave_liberation_check(
    sim: &mut Simulation,
    master_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> bool {
    let Some(nodes) = sim
        .substrate
        .entities
        .get(master_id)
        .and_then(|master| master.slave_manager.as_ref())
        .map(|manager| manager.slaves().count())
    else {
        return false;
    };
    if nodes == 0 {
        return false;
    }
    let dead = sim.substrate.entities.get(master_id).is_none_or(|master| {
        !master.lifecycle.object_alive() || master.health.current() <= 0 || master.death.is_dying()
    });
    if !dead {
        return false;
    }
    sim.free_slaves(master_id, None, None, rules, overlay_registry, effects);
    true
}

/// `SQD` Squid grapple: attach the Squid to a vehicle/ship through the shared
/// parasite owner (the victim AI selects the grapple progression).
pub fn fps_squid_grapple(
    sim: &mut Simulation,
    squid_id: u64,
    target_id: u64,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) -> bool {
    if type_name(sim, squid_id).as_deref() != Some("SQD") {
        return false;
    }
    let Some(target) = sim.substrate.entities.get(target_id) else {
        return false;
    };
    if !matches!(
        target.category(),
        EntityCategory::Unit | EntityCategory::Structure
    ) || !is_live(sim, target_id)
    {
        return false;
    }
    if !sim.parasite_can_infect(squid_id, Some(target_id), rules) {
        return false;
    }
    if sim
        .substrate
        .entities
        .get(squid_id)
        .is_some_and(|squid| !squid.lifecycle.in_limbo())
    {
        sim.techno_limbo_with_context(
            squid_id,
            super::UninitContext::new(rules).with_effects(effects),
        );
    }
    sim.parasite_attach(squid_id, Some(target_id), rules, effects);
    sim.substrate
        .entities
        .get(target_id)
        .is_some_and(|target| target.parasite.eater() == Some(squid_id))
}

/// `SUB` torpedo readiness: the submarine is surfaced/unlimboed and its
/// primary torpedo weapon resolves.
pub fn fps_sub_torpedo_ready(sim: &Simulation, id: u64, rules: &RuleSet) -> bool {
    if type_name(sim, id).as_deref() != Some("SUB") {
        return false;
    }
    is_live(sim, id) && has_primary_weapon(sim, id, rules)
}

/// `DRON` removal check: a Terror Drone's host that has entered a repair bay
/// or reload bay is repaired, so the drone is expelled and destroyed.
pub fn fps_terror_drone_eject_check(
    sim: &mut Simulation,
    host_id: u64,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) -> bool {
    let Some(drone_id) = sim
        .substrate
        .entities
        .get(host_id)
        .and_then(|host| host.parasite.eater())
    else {
        return false;
    };
    if type_name(sim, drone_id).as_deref() != Some("DRON") {
        return false;
    }
    let repair_bay = sim
        .substrate
        .entities
        .get(host_id)
        .filter(|host| host.lifecycle.in_limbo())
        .and_then(|host| {
            sim.substrate.occupancy.first_building_on_layer(
                host.position.rx(),
                host.position.ry(),
                MovementLayer::Ground,
            )
        })
        .and_then(|building_id| {
            sim.substrate
                .entities
                .get(building_id)
                .and_then(|building| sim.object_type(building.type_ref(), rules))
        })
        .is_some_and(|object| object.unit_repair || object.unit_reload);
    if repair_bay {
        sim.parasite_exit_unit(drone_id, rules, effects);
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Small shared helpers used by the engine wiring
// ---------------------------------------------------------------------------

/// The weapon the FPS path should install for a `VIRUS` cloud: the killer's
/// primary warhead handle, or the stock C4 warhead when none resolves.
pub fn fps_virus_cloud_warhead(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
) -> Option<InternedId> {
    let entity = sim.substrate.entities.get(id)?;
    let object = sim.object_type(entity.type_ref(), rules)?;
    Some(
        primary_weapon(entity, object, rules)
            .and_then(|weapon| weapon.warhead.as_deref())
            .map(|name| sim.interner.intern(name))
            .unwrap_or_else(|| sim.interner.intern(&rules.bridge_warheads.c4_name)),
    )
}

/// The `EngineerDamage`/`EngineerCaptureLevel` split is owned by
/// `engineer_building_action`; this helper only exposes the repair health
/// factor a caller may use for HUD previews.
pub fn fps_engineer_repair_factor() -> f64 {
    ENGINEER_REPAIR_FACTOR
}

#[cfg(all(test, tests_sim_world_c_o))]
mod tests {
    use super::*;
    use crate::sim::capture_manager::CaptureManagerState;
    use crate::sim::house_state::HouseState;
    use crate::sim::world::entry_test_fixture;

    const SOV_YURI_RULES: &str = "\
[General]\n\
V3RocketType=V3ROCKET\n\
DMislType=DMISL\n\
CMislType=CMISL\n\
[CombatDamage]\n\
C4Warhead=SA\n\
OverloadCount=3,6,10,50\n\
OverloadDamage=0,50,100,500\n\
OverloadFrames=30,60,60,60\n\
[InfantryTypes]\n\
0=SHK\n\
1=IVAN\n\
2=CIVAN\n\
3=INIT\n\
4=ENGI\n\
5=TERROR\n\
6=BORIS\n\
7=VIRUS\n\
8=YURI\n\
9=YURIPR\n\
10=GI\n\
11=GATT\n\
12=BRUTE\n\
13=SLAV\n\
14=DRON\n\
15=SQD\n\
[VehicleTypes]\n\
0=HARV\n\
1=HTK\n\
2=SAPC\n\
3=YAPC\n\
4=V3\n\
5=DRED\n\
6=TELE\n\
7=CAOS\n\
8=DTRUCK\n\
9=MTNK\n\
10=SUB\n\
11=SMIN\n\
12=MIND\n\
13=VLAD\n\
[BuildingTypes]\n\
0=TESLA\n\
1=NAPULS\n\
2=YAREFN\n\
3=GAPILE\n\
4=REPAIRBAY\n\
5=BARRACKS\n\
[AircraftTypes]\n\
0=DISK\n\
1=ZEP\n\
2=SCHP\n\
3=BSUB\n\
4=V3ROCKET\n\
5=DMISL\n\
6=CMISL\n\
7=MIG\n\
[SHK]\n\
Strength=130\n\
Speed=4\n\
Primary=TeslaZap\n\
Secondary=TeslaZap\n\
[IVAN]\n\
Strength=100\n\
Speed=4\n\
Primary=IvanBombGun\n\
[CIVAN]\n\
Strength=100\n\
Speed=4\n\
Primary=IvanBombGun\n\
[INIT]\n\
Strength=75\n\
Speed=4\n\
Primary=M60\n\
[ENGI]\n\
Strength=75\n\
Speed=4\n\
Engineer=yes\n\
[TERROR]\n\
Strength=75\n\
Speed=6\n\
Explodes=yes\n\
Primary=TerrorBomb\n\
[BORIS]\n\
Strength=200\n\
Speed=4\n\
Primary=AKM\n\
AirstrikeTeam=2\n\
EliteAirstrikeTeam=2\n\
AirstrikeTeamType=MIG\n\
EliteAirstrikeTeamType=MIG\n\
AirstrikeRechargeTime=100\n\
EliteAirstrikeRechargeTime=100\n\
[VIRUS]\n\
Strength=125\n\
Speed=4\n\
Primary=VirusGun\n\
[YURI]\n\
Strength=100\n\
Speed=4\n\
Deployer=yes\n\
DeployFire=yes\n\
DeployFireWeapon=1\n\
Primary=MindControl\n\
Secondary=PsiWave\n\
[YURIPR]\n\
Strength=200\n\
Speed=4\n\
Deployer=yes\n\
DeployFire=yes\n\
DeployFireWeapon=1\n\
Primary=MindControl\n\
Secondary=SuperPsiWave\n\
[GI]\n\
Strength=125\n\
Speed=4\n\
Primary=M60\n\
[GATT]\n\
Strength=150\n\
Speed=4\n\
Primary=M60\n\
[BRUTE]\n\
Strength=300\n\
Armor=none\n\
Speed=4\n\
Crushable=no\n\
Primary=M60\n\
[SLAV]\n\
Strength=125\n\
Speed=4\n\
Primary=M60\n\
[DRON]\n\
Strength=100\n\
Speed=8\n\
Primary=DroneJump\n\
[SQD]\n\
Strength=100\n\
Speed=6\n\
Primary=SquidGrab\n\
[HARV]\n\
Strength=1000\n\
Armor=heavy\n\
Speed=4\n\
Harvester=yes\n\
Storage=20\n\
Dock=YAREFN\n\
Primary=M60\n\
[HTK]\n\
Strength=200\n\
Armor=light\n\
Speed=6\n\
Passengers=5\n\
[YAPC]\n\
Strength=250\n\
Armor=light\n\
Speed=5\n\
Passengers=5\n\
[V3]\n\
Strength=200\n\
Armor=light\n\
Speed=5\n\
Spawns=V3ROCKET\n\
SpawnsNumber=1\n\
SpawnRegenRate=300\n\
SpawnReloadRate=60\n\
Primary=V3Launcher\n\
[VLAD]\n\
Strength=800\n\
Armor=heavy\n\
Speed=4\n\
Spawns=DMISL\n\
SpawnsNumber=2\n\
SpawnRegenRate=300\n\
SpawnReloadRate=80\n\
Primary=Torpedo\n\
[DRED]\n\
Strength=800\n\
Armor=heavy\n\
Speed=4\n\
Spawns=DMISL\n\
SpawnsNumber=2\n\
SpawnRegenRate=300\n\
SpawnReloadRate=80\n\
Primary=Torpedo\n\
[TELE]\n\
Strength=300\n\
Armor=light\n\
Speed=6\n\
Primary=MagnetBeam\n\
[CAOS]\n\
Strength=200\n\
Armor=light\n\
Speed=8\n\
Primary=M60\n\
[DTRUCK]\n\
Strength=200\n\
Speed=4\n\
Explodes=yes\n\
Primary=DemolitionCharge\n\
[MTNK]\n\
Strength=400\n\
Armor=heavy\n\
Speed=5\n\
Primary=M60\n\
[SUB]\n\
Strength=400\n\
Armor=heavy\n\
Speed=5\n\
Primary=Torpedo\n\
[SMIN]\n\
Strength=2000\n\
Armor=heavy\n\
Speed=3\n\
Enslaves=SLAV\n\
SlavesNumber=2\n\
Primary=M60\n\
[MIND]\n\
Strength=500\n\
Armor=heavy\n\
Speed=4\n\
Primary=MultipleMindControlTank\n\
[TESLA]\n\
Strength=600\n\
Armor=steel\n\
Power=-75\n\
Overpowerable=yes\n\
Foundation=1x1\n\
Primary=TeslaZap\n\
[NAPULS]\n\
Strength=750\n\
Armor=steel\n\
Power=100\n\
Foundation=2x2\n\
[YAREFN]\n\
Strength=1000\n\
Armor=wood\n\
Refinery=yes\n\
Foundation=3x2\n\
DockUnload=yes\n\
[GAPILE]\n\
Strength=500\n\
Armor=steel\n\
Power=-50\n\
Foundation=1x1\n\
Primary=M60\n\
[REPAIRBAY]\n\
Strength=800\n\
Armor=steel\n\
UnitRepair=yes\n\
Foundation=3x3\n\
[BARRACKS]\n\
Strength=500\n\
Armor=wood\n\
CanBeOccupied=yes\n\
Foundation=2x2\n\
CanOccupyFire=yes\n\
[SAPC]\n\
Strength=250\n\
Armor=light\n\
Speed=6\n\
Passengers=12\n\
SizeLimit=6\n\
[DISK]\n\
Strength=400\n\
Armor=light\n\
Speed=10\n\
Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\n\
Primary=DiskLaser\n\
[ZEP]\n\
Strength=2000\n\
Armor=heavy\n\
Speed=4\n\
Locomotor={92612C46-F71F-11d1-AC9F-006008055BB5}\n\
JumpJet=yes\n\
BalloonHover=yes\n\
Primary=M60\n\
[SCHP]\n\
Strength=300\n\
Armor=light\n\
Speed=8\n\
Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\n\
Deployer=yes\n\
DeployFire=yes\n\
Primary=M60\n\
Secondary=M60\n\
[BSUB]\n\
Strength=800\n\
Armor=heavy\n\
Speed=4\n\
Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\n\
Spawns=CMISL\n\
SpawnsNumber=2\n\
SpawnRegenRate=300\n\
SpawnReloadRate=80\n\
Primary=Torpedo\n\
[V3ROCKET]\n\
Strength=100\n\
Armor=none\n\
Speed=12\n\
MissileSpawn=yes\n\
Locomotor={B7B49766-E576-11D3-9BD9-00104B972FE8}\n\
[DMISL]\n\
Strength=100\n\
Armor=none\n\
Speed=12\n\
MissileSpawn=yes\n\
Locomotor={B7B49766-E576-11D3-9BD9-00104B972FE8}\n\
[CMISL]\n\
Strength=100\n\
Armor=none\n\
Speed=12\n\
MissileSpawn=yes\n\
Locomotor={B7B49766-E576-11D3-9BD9-00104B972FE8}\n\
[MIG]\n\
Strength=200\n\
Armor=light\n\
Speed=14\n\
Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\n\
Primary=M60\n\
[TeslaZap]\n\
Damage=20\n\
ROF=60\n\
Range=6\n\
Projectile=Invisible\n\
Warhead=TeslaWH\n\
[IvanBombGun]\n\
Damage=0\n\
ROF=100\n\
Range=3\n\
Projectile=Invisible\n\
Warhead=IvanWH\n\
[AKM]\n\
Damage=20\n\
ROF=15\n\
Range=6\n\
Projectile=Invisible\n\
Warhead=SA\n\
[M60]\n\
Damage=15\n\
ROF=20\n\
Range=5\n\
Projectile=Invisible\n\
Warhead=SA\n\
[VirusGun]\n\
Damage=25\n\
ROF=30\n\
Range=5\n\
Projectile=Invisible\n\
Warhead=VirusWH\n\
[DroneJump]\n\
Damage=50\n\
ROF=100\n\
Range=1\n\
Projectile=Invisible\n\
Warhead=ParasiteWH\n\
[SquidGrab]\n\
Damage=50\n\
ROF=100\n\
Range=2\n\
Projectile=Invisible\n\
Warhead=ParasiteWH\n\
[MindControl]\n\
Damage=1\n\
ROF=200\n\
Range=7\n\
Projectile=Invisible\n\
Warhead=Controller\n\
[PsiWave]\n\
Damage=50\n\
ROF=50\n\
Range=1\n\
AreaFire=yes\n\
Projectile=Invisible\n\
Warhead=PsiPulse\n\
[SuperPsiWave]\n\
Damage=100\n\
ROF=50\n\
Range=1\n\
AreaFire=yes\n\
Projectile=Invisible\n\
Warhead=SuperPsiWaveWH\n\
[V3Launcher]\n\
Damage=1\n\
ROF=100\n\
Range=25\n\
Spawner=yes\n\
Projectile=Invisible\n\
Warhead=SA\n\
[Torpedo]\n\
Damage=50\n\
ROF=80\n\
Range=8\n\
Projectile=Invisible\n\
Warhead=SA\n\
[MagnetBeam]\n\
Damage=20\n\
ROF=60\n\
Range=8\n\
Projectile=Invisible\n\
Warhead=SA\n\
[MultipleMindControlTank]\n\
Damage=3\n\
ROF=10\n\
Range=6\n\
InfiniteMindControl=yes\n\
Projectile=Invisible\n\
Warhead=Controller\n\
[DemolitionCharge]\n\
Damage=400\n\
ROF=100\n\
Range=1\n\
RadLevel=500\n\
Suicide=yes\n\
Projectile=Invisible\n\
Warhead=Super\n\
[TerrorBomb]\n\
Damage=100\n\
ROF=100\n\
Range=1\n\
Speed=100\n\
Suicide=yes\n\
Projectile=Invisible\n\
Warhead=SA\n\
[DiskLaser]\n\
Damage=50\n\
ROF=60\n\
Range=8\n\
Projectile=Invisible\n\
Warhead=SA\n\
[Warheads]\n\
0=SA\n\
1=Super\n\
2=TeslaWH\n\
3=IvanWH\n\
4=VirusWH\n\
5=ParasiteWH\n\
6=Controller\n\
7=PsiPulse\n\
8=SuperPsiWaveWH\n\
[SA]\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[Super]\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[TeslaWH]\n\
ElectricAssault=yes\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[IvanWH]\n\
IvanBomb=yes\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[VirusWH]\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[ParasiteWH]\n\
Parasite=yes\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[Controller]\n\
MindControl=yes\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[PsiPulse]\n\
CellSpread=3\n\
AffectsAllies=no\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[SuperPsiWaveWH]\n\
CellSpread=3\n\
AffectsAllies=no\n\
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
[Projectiles]\n\
0=Invisible\n\
[Invisible]\n\
Inviso=yes\n\
";

    fn fixture() -> (Simulation, RuleSet) {
        let (mut sim, rules, _registry) = entry_test_fixture::fixture_with_rules(SOV_YURI_RULES);
        let owner = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(owner, 0, None, true, 10_000, 10));
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(enemy, 0, None, true, 10_000, 10));
        sim.session.set_current_house_for_test(Some(owner));
        (sim, rules)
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

    fn aim_at(target: u64) -> FpsSovYuriAim {
        FpsSovYuriAim {
            target_id: Some(target),
            ..FpsSovYuriAim::default()
        }
    }

    #[test]
    fn boris_airstrike_viewmodel_mode_follows_r_dispatch() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        assert!(!sim.fps_boris_is_airstrike_mode(boris));
        let result = sim.fps_handle_special_r(boris, None, &rules, None, &mut FrameEffects::default());
        assert!(result.consumed);
        assert!(sim.fps_boris_is_airstrike_mode(boris));
        let result = sim.fps_handle_special_r(boris, None, &rules, None, &mut FrameEffects::default());
        assert!(result.consumed);
        assert!(!sim.fps_boris_is_airstrike_mode(boris));
    }

    #[test]
    fn only_boris_changes_weapon_with_r() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        let boomer = spawn(&mut sim, &rules, "BSUB", "Russians", 12, 10);
        let mut state = FpsSovYuriModeState::default();

        let out = fps_sov_yuri_special_r(
            &mut sim,
            &mut state,
            boris,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(out.consumed);
        assert_eq!(
            state.boris_mode.get(&boris),
            Some(&FpsBorisWeaponMode::LaserAirstrike)
        );
        assert!(out.message.as_deref().unwrap().contains("激光"));

        let out = fps_sov_yuri_special_r(
            &mut sim,
            &mut state,
            boomer,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(!out.consumed);
        assert!(out.message.is_none());
    }

    #[test]
    fn ivan_plants_a_bomb_on_a_friendly_tank() {
        let (mut sim, rules) = fixture();
        let ivan = spawn(&mut sim, &rules, "IVAN", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 11, 10);
        let mut state = FpsSovYuriModeState::default();

        let out = fps_sov_yuri_interact_f(
            &mut sim,
            &mut state,
            ivan,
            aim_at(tank),
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(out.consumed, "F is owned by the Ivan interaction");
        assert_eq!(out.new_attached_id, Some(tank));
        assert!(sim.bomb_carriers().contains(&tank));
        assert!(sim.substrate.entities.get(tank).unwrap().bomb.is_some());
    }

    #[test]
    fn tesla_trooper_charges_an_adjacent_owned_coil() {
        let (mut sim, rules) = fixture();
        let _power = spawn(&mut sim, &rules, "NAPULS", "Americans", 14, 10);
        let shocked = spawn(&mut sim, &rules, "SHK", "Americans", 10, 10);
        let coil = spawn(&mut sim, &rules, "TESLA", "Americans", 11, 10);
        let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        let mut state = FpsSovYuriModeState::default();

        let out = fps_sov_yuri_interact_f(
            &mut sim,
            &mut state,
            shocked,
            FpsSovYuriAim::default(),
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(out.consumed);
        assert_eq!(out.new_attached_id, Some(coil));
        let building = sim.substrate.entities.get(coil).unwrap();
        assert!(building.building.tesla_charge.chargers().contains(&shocked));
        assert!(building.building.tesla_charge.is_overpowered());
    }

    #[test]
    fn transport_f_boards_a_nearby_friendly_gi() {
        let (mut sim, rules) = fixture();
        let apc = spawn(&mut sim, &rules, "SAPC", "Americans", 10, 10);
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 11, 10);
        let mut state = FpsSovYuriModeState::default();

        let out = fps_sov_yuri_interact_f(
            &mut sim,
            &mut state,
            apc,
            FpsSovYuriAim::default(),
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(out.consumed);
        assert_eq!(out.new_attached_id, None);
        assert!(sim.substrate.entities.get(gi).unwrap().lifecycle.in_limbo(), "{out:?}");
        let miss = fps_sov_yuri_interact_f(
            &mut sim, &mut state, apc, FpsSovYuriAim::default(), &rules, None,
            &mut FrameEffects::default(),
        );
        assert!(miss.consumed);
        assert!(sim.substrate.entities.get(gi).unwrap().lifecycle.in_limbo());
        assert_eq!(
            sim.substrate
                .entities
                .get(apc)
                .unwrap()
                .passenger_role()
                .passenger_count(),
            1
        );
    }

    #[test]
    fn terrorist_f_self_destructs() {
        let (mut sim, rules) = fixture();
        let terror = spawn(&mut sim, &rules, "TERROR", "Americans", 10, 10);
        let mut state = FpsSovYuriModeState::default();
        let out = fps_sov_yuri_interact_f(
            &mut sim,
            &mut state,
            terror,
            FpsSovYuriAim::default(),
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(out.consumed);
        assert!(
            sim.substrate
                .entities
                .get(terror)
                .is_none_or(|entity| entity.health.current() <= 0)
        );
    }

    #[test]
    fn mastermind_overload_damages_after_four_captives() {
        let (mut sim, rules) = fixture();
        let mind = spawn(&mut sim, &rules, "MIND", "Americans", 10, 10);
        {
            let entity = sim.substrate.entities.get_mut(mind).unwrap();
            entity.capture_manager = Some(Box::new(CaptureManagerState::with_victims_for_test(
                3,
                true,
                &[1, 2, 3, 4],
            )));
        }
        let before = sim.substrate.entities.get(mind).unwrap().health.current();
        let mut state = FpsSovYuriModeState::default();
        let mut total = 0;
        for _ in 0..61 {
            total += fps_step_mastermind_overload(
                &mut sim,
                &mut state,
                mind,
                &rules,
                None,
                &mut FrameEffects::default(),
            );
        }
        assert!(total > 0, "a damaging overload row must fire");
        assert!(sim.substrate.entities.get(mind).unwrap().health.current() < before);
    }

    #[test]
    fn floating_disc_blackouts_a_power_plant_below_it() {
        let (mut sim, rules) = fixture();
        let plant = spawn(&mut sim, &rules, "NAPULS", "Americans", 10, 10);
        let disk = spawn(&mut sim, &rules, "DISK", "Russians", 10, 10);
        let mut state = FpsSovYuriModeState::default();
        state.disk_hover_tick.insert(disk, DISK_HOVER_PERIOD - 1);
        let out = fps_step_floating_disc_hover(
            &mut sim,
            &mut state,
            disk,
            false,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(out.message.as_deref().unwrap().contains("电力"));
        let owner = sim.interner.intern("Americans");
        let frame = sim.session.binary_frame();
        assert!(
            sim.power_states
                .get(&owner)
                .is_some_and(|power| power.blackout_remaining(frame) > 0)
        );
        assert!(sim.substrate.entities.get(plant).is_some());
    }

    #[test]
    fn virus_kill_cloud_poisons_enemy_infantry() {
        let (mut sim, rules) = fixture();
        let virus = spawn(&mut sim, &rules, "VIRUS", "Americans", 10, 10);
        let victim = spawn(&mut sim, &rules, "GI", "Russians", 10, 11);
        let walker = spawn(&mut sim, &rules, "GI", "Russians", 11, 11);
        sim.substrate
            .entities
            .get_mut(victim)
            .unwrap()
            .health
            .set(0);
        let mut state = FpsSovYuriModeState::default();
        assert!(fps_virus_on_kill_spawn_cloud(
            &mut sim, &mut state, virus, victim, false, &rules
        ));
        assert_eq!(state.virus_clouds.len(), 1);
        let before = sim.substrate.entities.get(walker).unwrap().health.current();
        for _ in 0..12 {
            fps_step_virus_clouds(&mut sim, &mut state, &rules, None, &mut FrameEffects::default());
        }
        assert!(sim.substrate.entities.get(walker).unwrap().health.current() < before);
    }

    #[test]
    fn yuri_prime_shockwave_spares_allies_while_yuri_cannot_capture_buildings() {
        let (mut sim, rules) = fixture();
        let prime = spawn(&mut sim, &rules, "YURIPR", "Americans", 10, 10);
        let ally = spawn(&mut sim, &rules, "GI", "Americans", 11, 10);
        let foe = spawn(&mut sim, &rules, "GI", "Russians", 10, 11);
        let ally_before = sim.substrate.entities.get(ally).unwrap().health.current();
        let foe_before = sim.substrate.entities.get(foe).unwrap().health.current();
        let struck =
            fps_yuri_psi_shockwave(&mut sim, prime, true, &rules, None, &mut FrameEffects::default());
        assert!(struck >= 1);
        assert_eq!(
            sim.substrate.entities.get(ally).unwrap().health.current(),
            ally_before,
            "Yuri Prime strictly skips allied entities even under force-fire"
        );
        assert!(sim.substrate.entities.get(foe).unwrap().health.current() < foe_before);

        let barracks = spawn(&mut sim, &rules, "BARRACKS", "Russians", 14, 14);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 13, 14);
        assert!(!fps_yuri_mind_control_admits(&sim, yuri, barracks, &rules));
        assert!(fps_yuri_mind_control_admits(&sim, prime, barracks, &rules));
    }

    #[test]
    fn spawner_volley_counts_the_ready_docked_slots() {
        let (mut sim, rules) = fixture();
        let dread = spawn(&mut sim, &rules, "DRED", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "MTNK", "Russians", 12, 10);
        let slots = sim
            .substrate
            .entities
            .get(dread)
            .unwrap()
            .spawn_manager
            .as_ref()
            .expect("Dreadnought has a spawn manager")
            .slots()
            .len();
        assert_eq!(slots, 2);
        let out = fps_try_fire_spawner_missiles(
            &mut sim,
            dread,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("a Dreadnought missile volley is handled");
        assert!(out.consumed);
        let message = out.message.expect("HUD feedback");
        assert!(
            message.contains(&format!("/{slots}")),
            "volley size must match slots(): {message}"
        );
    }

    #[test]
    fn boris_airstrike_is_rifle_until_the_mode_toggles() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "BARRACKS", "Russians", 12, 10);
        let mut state = FpsSovYuriModeState::default();
        assert!(
            fps_boris_laser_airstrike(
                &mut sim,
                &mut state,
                boris,
                aim_at(target),
                &rules,
                None,
                &mut FrameEffects::default()
            )
            .is_none(),
            "Rifle mode falls through to the AKM bullet"
        );
        state
            .boris_mode
            .insert(boris, FpsBorisWeaponMode::LaserAirstrike);
        let out = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("LaserAirstrike mode owns the click");
        assert!(out.consumed);
        assert_eq!(out.new_attached_id, None);
        assert!(
            out.tracer.is_none(),
            "the real designation beam/tint draws the laser; no fake FPS tracer"
        );
    }

    #[test]
    fn boris_airstrike_clears_designation_when_leaving_range() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "BARRACKS", "Russians", 12, 10);
        let mut state = FpsSovYuriModeState::default();
        state
            .boris_mode
            .insert(boris, FpsBorisWeaponMode::LaserAirstrike);
        let out = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("LaserAirstrike locks in range");
        assert!(out.consumed);
        assert_eq!(sim.substrate.airstrike_target(boris), Some(target));
        assert_eq!(
            sim.substrate.entities.get(target).unwrap().airstrike_link(),
            Some(boris)
        );
        assert!(sim.substrate.airstrike_tint_active(target));

        // Walk Boris far beyond laser designation range and step range check.
        if let Some(ent) = sim.substrate.entities.get_mut(boris) {
            ent.position.set_rx_for_test(60);
            ent.position.set_ry_for_test(60);
        }
        assert!(fps_step_boris_airstrike_range(
            &mut sim,
            boris,
            &rules,
            &mut FrameEffects::default(),
        ));
        assert_eq!(sim.substrate.airstrike_target(boris), None);
        assert_eq!(
            sim.substrate.entities.get(target).unwrap().airstrike_link(),
            None
        );
        assert!(!sim.substrate.airstrike_tint_active(target));
    }

    #[test]
    fn spawner_click_while_moving_or_out_of_range_does_not_queue_launch() {
        let (mut sim, rules) = fixture();
        let dread = spawn(&mut sim, &rules, "DRED", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "MTNK", "Russians", 12, 10);
        // Move far outside Dreadnought's range so clicking target refuses silently.
        if let Some(ent) = sim.substrate.entities.get_mut(target) {
            ent.position.set_rx_for_test(90);
            ent.position.set_ry_for_test(90);
        }
        let out = fps_try_fire_spawner_missiles(
            &mut sim,
            dread,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("consumed silently when out of range");
        assert!(!out.consumed);
        assert_eq!(
            sim.substrate
                .entities
                .get(dread)
                .unwrap()
                .spawn_manager
                .as_ref()
                .unwrap()
                .current_target(),
            None
        );
    }

    #[test]
    fn chaos_drone_gas_berserks_enemy_units() {
        let (mut sim, rules) = fixture();
        let drone = spawn(&mut sim, &rules, "CAOS", "Americans", 10, 10);
        let foe = spawn(&mut sim, &rules, "GI", "Russians", 11, 10);
        let affected = fps_chaos_drone_gas(&mut sim, drone, false, &rules);
        assert_eq!(affected, 1);
        assert!(sim.substrate.entities.get(foe).unwrap().berserk.is_active());
    }

    #[test]
    fn helper_adapters_are_crisp() {
        let (_sim, rules) = fixture();
        let brute = rules.object("BRUTE").expect("BRUTE");
        assert!(fps_brute_immune_to_crush(brute));
        let gi = rules.object("GI").expect("GI");
        assert!(!fps_brute_immune_to_crush(gi));

        let (mut sim, rules) = fixture();
        let mine = spawn(&mut sim, &rules, "SMIN", "Americans", 10, 10);
        {
            let entity = sim.substrate.entities.get_mut(mine).unwrap();
            entity.health.set(0);
        }
        assert!(fps_slave_liberation_check(
            &mut sim,
            mine,
            &rules,
            None,
            &mut FrameEffects::default()
        ));
    }

    #[test]
    fn boris_laser_mode_consumes_non_building_clicks_marks_one_and_r_clears() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        let b1 = spawn(&mut sim, &rules, "NAPULS", "Russians", 14, 10);
        let b2 = spawn(&mut sim, &rules, "NAPULS", "Russians", 18, 10);
        let tank = spawn(&mut sim, &rules, "MTNK", "Russians", 12, 10);
        let mut state = FpsSovYuriModeState::default();

        // R switches Rifle -> LaserAirstrike.
        let r1 = fps_sov_yuri_special_r(
            &mut sim,
            &mut state,
            boris,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(r1.consumed);
        assert_eq!(
            state.boris_mode.get(&boris),
            Some(&FpsBorisWeaponMode::LaserAirstrike)
        );

        // Clicking a tank or blank ground in LaserAirstrike mode NEVER falls through to gun.
        let click_unit = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim_at(tank),
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(click_unit.is_some_and(|o| o.consumed));
        let click_blank = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            FpsSovYuriAim::default(),
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(click_blank.is_some_and(|o| o.consumed));

        // Marking b1 then b2 keeps ONLY b2 marked (b1 link cleared).
        assert!(
            fps_boris_laser_airstrike(
                &mut sim,
                &mut state,
                boris,
                aim_at(b1),
                &rules,
                None,
                &mut FrameEffects::default(),
            )
            .is_some_and(|o| o.consumed)
        );
        assert_eq!(
            sim.substrate.entities.get(b1).unwrap().airstrike_link(),
            Some(boris)
        );
        assert!(
            fps_boris_laser_airstrike(
                &mut sim,
                &mut state,
                boris,
                aim_at(b2),
                &rules,
                None,
                &mut FrameEffects::default(),
            )
            .is_some_and(|o| o.consumed)
        );
        assert_eq!(
            sim.substrate.entities.get(b1).unwrap().airstrike_link(),
            None
        );
        assert_eq!(
            sim.substrate.entities.get(b2).unwrap().airstrike_link(),
            Some(boris)
        );

        // R back to Rifle clears active airstrike designation immediately.
        let r2 = fps_sov_yuri_special_r(
            &mut sim,
            &mut state,
            boris,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(r2.consumed);
        assert_eq!(
            state.boris_mode.get(&boris),
            Some(&FpsBorisWeaponMode::Rifle)
        );
        assert_eq!(
            sim.substrate.entities.get(b2).unwrap().airstrike_link(),
            None
        );
    }

    #[test]
    fn v3_launches_docked_spawn_missile_without_conjuring_fake_bullet() {
        let (mut sim, rules) = fixture();
        let v3 = spawn(&mut sim, &rules, "V3", "Russians", 10, 10);
        let foe = spawn(&mut sim, &rules, "NAPULS", "Americans", 22, 10);
        crate::sim::spawn_manager::commit_spawn_manager_pool(
            &mut sim,
            v3,
            &rules,
            &mut FrameEffects::default(),
        );
        let docked_before = sim
            .substrate
            .entities
            .get(v3)
            .unwrap()
            .spawn_manager
            .as_ref()
            .unwrap()
            .count_docked_spawns();
        assert_eq!(docked_before, 1);

        sim.set_fps_controlled_entity(Some(v3));
        let fired = sim.spawn_fps_bullet_with_target(
            v3,
            Some(foe),
            [10.5, 0.8, 10.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.7, 0.2],
            false,
        );
        assert!(fired.is_some());
        assert!(
            sim.fps_bullets().is_empty(),
            "V3 must launch real SpawnManager rocket instead of conjuring a phantom FpsBullet"
        );
        let docked_after = sim
            .substrate
            .entities
            .get(v3)
            .unwrap()
            .spawn_manager
            .as_ref()
            .unwrap()
            .count_docked_spawns();
        assert_eq!(docked_after, 0, "docked V3ROCKET left its launcher bay");
    }

    #[test]
    fn lan_missile_stationary_gate_uses_pilot_motion_and_scaled_reach() {
        use crate::sim::command::FpsInput;
        use crate::sim::scenario_session::ScenarioGameMode;
        let (mut sim, rules) = fixture();
        let owner = sim.interner.get("Americans").unwrap();
        sim.session.set_game_mode(ScenarioGameMode::Lan);
        sim.session.install_shared_house_sources(vec![0], Some(0));
        let mut launch = crate::headless_scenario::battle_session("crew.map", &[]);
        launch.humans[0].name = "Americans".into();
        launch.assign_crew(0, 0, true).unwrap();
        let slots = crate::sim::scenario_bootstrap::normalized_launch_slots(&launch);
        sim.install_network_crew(&launch, &slots);
        let id = spawn(&mut sim, &rules, "V3", "Americans", 3, 3);
        assert!(sim.apply_network_possession(0, owner, Some(id)));
        let issue = |s: &mut Simulation, input| {
            s.apply_network_input(0, id, input, &rules, None, &mut FrameEffects::default())
        };
        let movement = |x| FpsInput::Move { x, z: 0.0, facing: 16384 };
        // The 25-cell fixture launcher needs the room's 2x multiplier.
        let trigger = FpsInput::Fire { target: None, point: [26.5, 0., 20.5], force: false };
        assert!(issue(&mut sim, movement(1.0)));
        assert!(!issue(&mut sim, trigger));
        assert!(issue(&mut sim, movement(0.0)));
        assert!(issue(&mut sim, trigger));
        let (_, child) = first_launched_child(&sim, id);
        assert!(!sim.substrate.entities.get(child).unwrap().lifecycle.in_limbo());
        assert!(sim.fps_bullets().is_empty());
    }

    /// The first launched slot of a spawner parent and its docked child.
    fn first_launched_child(sim: &Simulation, parent: u64) -> (usize, u64) {
        sim.substrate
            .entities
            .get(parent)
            .and_then(|entity| entity.spawn_manager.as_ref())
            .and_then(|manager| {
                manager
                    .slots()
                    .iter()
                    .enumerate()
                    .find_map(|(index, slot)| {
                        matches!(
                            slot.state(),
                            SpawnSlotState::InFlight | SpawnSlotState::KamikazeWait
                        )
                        .then(|| slot.spawn().map(|child| (index, child)))
                        .flatten()
                    })
            })
            .expect("the manager launched a rail missile")
    }

    fn rocket_of(
        sim: &Simulation,
        id: u64,
    ) -> &crate::sim::movement::rocket_movement::RocketRuntime {
        sim.substrate
            .entities
            .get(id)
            .and_then(|entity| entity.locomotor.as_ref())
            .and_then(|locomotor| locomotor.rocket_runtime())
            .expect("the missile flies on a Rocket locomotor")
    }

    /// Moving before liftoff cancels the pending V3/Dreadnought/Boomer volley:
    /// the rail missile goes back to `ReadyDocked` with a fresh rocket so the
    /// next click launches it again, instead of spending `SpawnRegenRate`.
    #[test]
    fn fps_spawner_move_before_liftoff_returns_the_rail_missile() {
        for kind in ["V3", "DRED", "VLAD", "BSUB"] {
            let (mut sim, rules) = fixture();
            let parent = spawn(&mut sim, &rules, kind, "Russians", 10, 10);
            let target = spawn(&mut sim, &rules, "NAPULS", "Americans", 14, 10);
            let outcome = fps_try_fire_spawner_missiles(
                &mut sim,
                parent,
                aim_at(target),
                &rules,
                None,
                &mut FrameEffects::default(),
            )
            .unwrap_or_else(|| panic!("{kind} owns a missile volley"));
            assert!(outcome.consumed, "{kind}");
            let (slot_index, child) = first_launched_child(&sim, parent);
            assert!(
                !sim.substrate
                    .entities
                    .get(child)
                    .unwrap()
                    .lifecycle
                    .in_limbo(),
                "{kind}: the rocket left the dock"
            );
            assert!(
                rocket_of(&sim, child).is_prelaunch(),
                "{kind}: the launch starts in pause/tilt/raise"
            );

            assert!(
                sim.fps_spawner_abort_prelaunch(parent, &rules, &mut FrameEffects::default()),
                "{kind}: moving before liftoff cancels the volley"
            );
            assert!(
                sim.substrate
                    .entities
                    .get(child)
                    .unwrap()
                    .lifecycle
                    .in_limbo(),
                "{kind}: the rail missile is docked again"
            );
            let manager = sim
                .substrate
                .entities
                .get(parent)
                .unwrap()
                .spawn_manager
                .as_ref()
                .unwrap();
            let slot = &manager.slots()[slot_index];
            assert_eq!(slot.state(), SpawnSlotState::ReadyDocked, "{kind}");
            assert_eq!(slot.spawn(), Some(child), "{kind}");
            assert_eq!(manager.mode(), SpawnManagerMode::Idle, "{kind}");
            assert!(
                manager.current_target().is_none() && manager.queued_target().is_none(),
                "{kind}: the target is dropped"
            );
            assert!(
                rocket_of(&sim, child).is_prelaunch(),
                "{kind}: rocket reset"
            );

            // The reset destination lets the same child launch on the next
            // click rather than waiting for regeneration.
            let again = fps_try_fire_spawner_missiles(
                &mut sim,
                parent,
                aim_at(target),
                &rules,
                None,
                &mut FrameEffects::default(),
            )
            .expect("the cancelled volley fires again");
            assert!(again.consumed, "{kind}");
            let (_, relaunched) = first_launched_child(&sim, parent);
            assert_eq!(relaunched, child, "{kind}: the same rocket relaunches");
            assert!(
                !sim.substrate
                    .entities
                    .get(child)
                    .unwrap()
                    .lifecycle
                    .in_limbo(),
                "{kind}: the fresh Move_To launched it"
            );
        }
    }

    /// Moving after liftoff never recalls the missile: once the rocket is in
    /// `Climb`/`Cruise`/`Dive` the helper leaves the volley untouched.
    #[test]
    fn fps_spawner_move_after_liftoff_keeps_the_missile_flying() {
        let (mut sim, rules) = fixture();
        let v3 = spawn(&mut sim, &rules, "V3", "Russians", 10, 10);
        let target = spawn(&mut sim, &rules, "NAPULS", "Americans", 14, 10);
        fps_try_fire_spawner_missiles(
            &mut sim,
            v3,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("V3 owns a missile volley");
        let (_, child) = first_launched_child(&sim, v3);
        let destination = rocket_of(&sim, child).destination();
        sim.substrate
            .entities
            .get_mut(child)
            .and_then(|entity| entity.locomotor.as_mut())
            .and_then(|locomotor| locomotor.rocket_runtime_mut())
            .unwrap()
            .set_mission_state_for_test(3);

        assert!(
            !sim.fps_spawner_abort_prelaunch(v3, &rules, &mut FrameEffects::default()),
            "a lifted-off missile is never recalled"
        );
        let entity = sim.substrate.entities.get(child).unwrap();
        assert!(
            !entity.lifecycle.in_limbo(),
            "the missile stays in the world"
        );
        let rocket = rocket_of(&sim, child);
        assert_eq!(rocket.mission_state_for_test(), 3, "Climb is left alone");
        assert_eq!(rocket.destination(), destination, "the target is kept");
    }

    /// Boris' designation and target tint persist from the click through the
    /// sortie: a missed/unqualified re-click no longer clears them, a same
    /// target re-click does not summon another wing, and R (the explicit
    /// `airstrike_clear_target`) ends the beam.
    #[test]
    fn boris_designation_and_tint_persist_until_cancel() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        let building = spawn(&mut sim, &rules, "NAPULS", "Russians", 12, 10);
        let tank = spawn(&mut sim, &rules, "MTNK", "Russians", 11, 11);
        let mut state = FpsSovYuriModeState::default();
        state
            .boris_mode
            .insert(boris, FpsBorisWeaponMode::LaserAirstrike);

        let out = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim_at(building),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("Laser mode claims the click");
        assert!(out.consumed);
        assert!(out.tracer.is_none(), "no one-frame fake laser tracer");
        assert!(
            sim.airstrike_designation_coordinates(boris, &rules)
                .is_some(),
            "the real beam is drawn from the designation"
        );
        assert!(sim.airstrike_tint_active(building), "the target glows");
        let aircraft = sim.airstrike_aircraft(boris);
        assert_eq!(aircraft.len(), 2, "one MiG wing");

        // A same-target re-click is a no-op for the live wing.
        fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim_at(building),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("re-click is consumed");
        let still_live = sim.airstrike_aircraft(boris);
        assert_eq!(still_live, aircraft, "the same target never resets MiGs");
        assert!(
            sim.airstrike_designation_coordinates(boris, &rules)
                .is_some()
        );
        assert!(sim.airstrike_tint_active(building));

        // A missed pick and an unqualified unit pick leave the designation.
        for aim in [FpsSovYuriAim::default(), aim_at(tank)] {
            let out = fps_boris_laser_airstrike(
                &mut sim,
                &mut state,
                boris,
                aim,
                &rules,
                None,
                &mut FrameEffects::default(),
            )
            .expect("Laser mode owns every click");
            assert!(out.consumed);
            assert!(
                sim.airstrike_designation_coordinates(boris, &rules)
                    .is_some(),
                "the beam survives a missed/ignored pick"
            );
            assert!(sim.airstrike_tint_active(building));
        }

        // R is the explicit cancel: `airstrike_clear_target` stops both.
        let cancel = fps_sov_yuri_special_r(
            &mut sim,
            &mut state,
            boris,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(cancel.consumed);
        assert!(
            sim.airstrike_designation_coordinates(boris, &rules)
                .is_none(),
            "cancel ends the beam"
        );
        assert!(!sim.airstrike_tint_active(building), "cancel ends the glow");
    }

    #[test]
    fn boris_laser_enforces_weapon_range_and_updates_feedback() {
        let range_ini = "\
            [General]\n\
            [InfantryTypes]\n0=BORIS\n\
            [BuildingTypes]\n0=BARRACKS\n\
            [BORIS]\nStrength=200\nArmor=none\nSpeed=5\nPrimary=AKM\nSecondary=Flare\nCanC4=no\nAmmo=-1\nDeployTime=.022\nTurret=no\nSight=7\nLocomotor={4A582744-9839-11D1-B709-00A024DDAFD1}\n\
            [BARRACKS]\nStrength=800\nArmor=wood\nFoundation=2x2\nCanC4=yes\n\
            [AKM]\nDamage=50\nROF=15\nRange=7\nProjectile=Invisible\nWarhead=SA\n\
            [Flare]\nDamage=1\nROF=120\nRange=8\nProjectile=Invisible\nWarhead=SA\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=SA\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
        ";
        let (mut sim, rules, _registry) = entry_test_fixture::fixture_with_rules(range_ini);
        let owner = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(owner, 0, None, true, 10_000, 10));
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(enemy, 0, None, true, 10_000, 10));
        sim.session.set_current_house_for_test(Some(owner));
        sim.fps_range_percent = 100;
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 12, 15);
        let far_bldg = spawn(&mut sim, &rules, "BARRACKS", "Russians", 22, 15);
        let mut state = FpsSovYuriModeState::default();
        state
            .boris_mode
            .insert(boris, FpsBorisWeaponMode::LaserAirstrike);
        let out = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim_at(far_bldg),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("Laser mode consumes click");
        assert!(out.consumed);
        assert!(
            out.message
                .as_deref()
                .is_some_and(|m| m.contains("超出激光指示距离")),
            "distant building must be rejected by Boris range: {out:?}"
        );
    }

    #[test]
    fn bfrt_ggi_deployed_missile_converges_autofires_and_g_unloads() {
        let bfrt_ini = "\
            [General]\nOpenToppedRangeBonus=2\n\
            [InfantryTypes]\n0=GGI\n\
            [VehicleTypes]\n0=BFRT\n\
            [BuildingTypes]\n\
            [GGI]\nStrength=100\nArmor=none\nSpeed=4\nPrimary=MP5\nSecondary=RedEye2\nDeployer=yes\nDeployFire=yes\nOpenTransportWeapon=1\nSize=1\nLocomotor={4A582744-9839-11D1-B709-00A024DDAFD1}\n\
            [BFRT]\nStrength=600\nArmor=heavy\nSpeed=5\nOpenTopped=yes\nPassengers=5\nSizeLimit=2\nLocomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n\
            [MP5]\nDamage=20\nROF=20\nRange=4\nProjectile=Invisible\nWarhead=SA\n\
            [RedEye2]\nDamage=60\nROF=30\nRange=7\nProjectile=AAHeatSeeker\nWarhead=AP\n\
            [Projectiles]\n0=Invisible\n1=AAHeatSeeker\n\
            [Invisible]\nInviso=yes\n\
            [AAHeatSeeker]\nAA=yes\nAG=yes\n\
            [Warheads]\n0=SA\n1=AP\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
        ";
        let (mut sim, rules, _registry) = entry_test_fixture::fixture_with_rules(bfrt_ini);
        let owner = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(owner, 0, None, true, 10_000, 10));
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(enemy, 0, None, false, 10_000, 10));
        sim.session.set_current_house_for_test(Some(owner));
        let bfrt = spawn(&mut sim, &rules, "BFRT", "Americans", 14, 14);
        let ggi1 = spawn(&mut sim, &rules, "GGI", "Americans", 15, 14);
        let ggi2 = spawn(&mut sim, &rules, "GGI", "Americans", 16, 14);
        assert!(crate::sim::passenger::board_passenger(
            &mut sim,
            &rules,
            ggi1,
            bfrt,
            crate::sim::passenger::BoardingArm::InfantryTransport,
            None,
            &mut FrameEffects::default(),
        ));
        assert!(crate::sim::passenger::board_passenger(
            &mut sim,
            &rules,
            ggi2,
            bfrt,
            crate::sim::passenger::BoardingArm::InfantryTransport,
            None,
            &mut FrameEffects::default(),
        ));
        let shots = crate::sim::world::fps_specials_b::fps_open_topped_passenger_shots(
            &sim, bfrt, false, &rules,
        );
        assert_eq!(shots.len(), 2);
        assert!(
            shots.iter().all(|s| s.weapon_name == "RedEye2"),
            "GGI inside BFRT must fire deployed missile weapon (RedEye2), not MG: {shots:?}"
        );

        // Converging fire toward a fixed aim_world_hint target point
        sim.set_fps_controlled_entity(Some(bfrt));
        sim.set_fps_aim_world_hint(Some([20.0, 0.5, 14.5]));
        let _ = sim.spawn_fps_bullet_with_target(
            bfrt,
            None,
            [14.5, 0.5, 14.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.8, 0.2],
            false,
        );
        let manual_bullets = std::mem::take(&mut sim.fps_bullets);
        assert_eq!(manual_bullets.len(), 2);
        // The first two calibrated ports can be on the same side of the
        // crosshair. Both forward rays must pass through its exact 3D point.
        assert_ne!(manual_bullets[0].start_pos, manual_bullets[1].start_pos);
        assert_ne!(manual_bullets[0].vel, manual_bullets[1].vel);
        let aim = glam::Vec3::new(20.0, 0.5, 14.5);
        for bullet in &manual_bullets {
            let origin = glam::Vec3::from_array(bullet.start_pos);
            let velocity = glam::Vec3::from_array(bullet.vel);
            let time = (aim - origin).dot(velocity) / velocity.length_squared();
            assert!(time > 0.0);
            assert!((origin + velocity * time).distance(aim) < 0.001);
        }

        // Clear cooldowns and verify automatic passenger fire when driver is idle (`!fps_firing_held`)
        sim.fps_passenger_cooldowns.clear();
        sim.set_fps_firing_held(false);
        let _foe = spawn(&mut sim, &rules, "BFRT", "Russians", 19, 14);
        sim.advance_tick(&[], Some(&rules), None, None, 15);
        assert!(
            !sim.fps_bullets.is_empty(),
            "BFRT passengers must auto-fire on enemies in range when driver does not manually fire"
        );

        // Pressing G on BFRT unloads passengers instead of deploying
        let deploy_res = sim.toggle_fps_deploy(&rules, None);
        assert_eq!(deploy_res, Ok(true));
        assert_eq!(
            sim.substrate
                .entities
                .get(bfrt)
                .and_then(|e| e.passenger_role().cargo())
                .map_or(0, |c| c.count()),
            0,
            "pressing G on BFRT must unload all embarked passengers"
        );
    }

    #[test]
    fn siege_chopper_g_deploys_to_ground_and_undeploys_back_into_flight() {
        let schp_ini = "\
            [General]\n\
            [VehicleTypes]\n0=SCHP\n\
            [BuildingTypes]\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=SA\n1=HE\n\
            [SA]\nVerses=100%,50%,25%,100%,100%,100%,50%,50%,50%,100%,100%\n\
            [HE]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [M60]\nDamage=15\nROF=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n\
            [155mm]\nDamage=120\nROF=80\nRange=10\nWarhead=HE\nProjectile=Invisible\n\
            [SCHP]\nStrength=300\nArmor=light\nSpeed=8\nJumpJet=yes\nIsSimpleDeployer=yes\nDeployToLand=yes\nPrimary=M60\nSecondary=155mm\nLocomotor={92612C46-F71F-11d1-AC9F-006008055BB5}\n\
        ";
        let (mut sim, rules, _) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(schp_ini);
        let russians = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(russians, 0, None, true, 10_000, 10));
        let schp = spawn(&mut sim, &rules, "SCHP", "Russians", 12, 12);
        if let Some(ent) = sim.substrate.entities.get_mut(schp) {
            ent.position.put_z(620);
        }
        sim.set_fps_controlled_entity(Some(schp));

        assert!(!fps_siege_chopper_can_ground_attack(&sim, schp, &rules));

        // The centre is flat but the rotor straddles a ledge. No landing
        // request or deployment animation may be armed by a failed G.
        let edge = |sim: &mut Simulation, level| {
            sim.resolved_terrain.as_mut().unwrap()
                .cell_mut_for_test(13, 12).unwrap().level = level;
        };
        edge(&mut sim, 1);
        assert!(sim.toggle_fps_deploy(&rules, None).is_err());
        let unit = sim.substrate.entities.get(schp).unwrap();
        assert!(!sim.fps_air_landed() && !unit.landing_for_deploy());
        assert!(!unit.unit_deploying() && unit.deploy_anim().is_none());
        edge(&mut sim, 0);

        // Pressing G initiates landing-for-deploy and sets fps_air_landed.
        assert_eq!(sim.toggle_fps_deploy(&rules, None), Ok(true));
        assert!(sim.fps_air_landed());

        for _ in 0..45 {
            let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        let ent = sim.substrate.entities.get(schp).unwrap();
        let fly_h = crate::sim::movement::air_movement::current_fly_height(
            ent,
            sim.resolved_terrain.as_ref(),
        );
        assert!(
            fly_h <= 16,
            "G deploy must descend Siege Chopper to ground instead of freezing midair: fly_h={fly_h}"
        );
        assert!(
            !ent.landing_for_deploy(),
            "landing_for_deploy clears at touchdown"
        );
        assert!(
            ent.is_fully_deployed(),
            "Siege Chopper enters deployed cannon stance"
        );
        assert!(
            fps_siege_chopper_can_ground_attack(&sim, schp, &rules),
            "deployed & grounded SCHP enables siege ground attack"
        );

        // Pressing G again undeploys and climbs back into flight.
        assert_eq!(sim.toggle_fps_deploy(&rules, None), Ok(false));
        assert!(!sim.fps_air_landed());
        for _ in 0..45 {
            let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        let ent_after = sim.substrate.entities.get(schp).unwrap();
        let climb_h = crate::sim::movement::air_movement::current_fly_height(
            ent_after,
            sim.resolved_terrain.as_ref(),
        );
        assert!(!ent_after.is_fully_deployed());
        assert!(
            climb_h >= 400,
            "undeploying SCHP lifts it back into flight: climb_h={climb_h}"
        );
    }

    #[test]
    fn boris_airstrike_cell_fallback_and_v3_range_mult() {
        let (mut sim, rules) = fixture();
        let boris = spawn(&mut sim, &rules, "BORIS", "Americans", 10, 10);
        let bld = spawn(&mut sim, &rules, "NAPULS", "Russians", 14, 14);
        let mut state = FpsSovYuriModeState::default();
        state
            .boris_mode
            .insert(boris, FpsBorisWeaponMode::LaserAirstrike);
        let aim = FpsSovYuriAim {
            target_id: None,
            cell: Some((14, 14)),
            world: None,
            force_fire: false,
        };
        let boris_out = fps_boris_laser_airstrike(
            &mut sim,
            &mut state,
            boris,
            aim,
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert!(
            boris_out.is_some_and(|o| o.consumed)
                && sim.airstrike_designation_coordinates(boris, &rules).is_some()
                && sim.airstrike_tint_active(bld),
            "Boris airstrike must resolve structure on aim.cell when target_id is None"
        );

        let v3 = spawn(&mut sim, &rules, "V3", "Russians", 3, 3);
        let target = spawn(&mut sim, &rules, "NAPULS", "Americans", 26, 20);
        sim.set_fps_controlled_entity(Some(v3));
        // V3Launcher has vanilla Range=25; target at (3,3)->(26,20) is ~28.6 cells (>25, <=37.5 at 150%).
        sim.set_fps_combat_scales(100, 100);
        let out_unscaled = fps_try_fire_spawner_missiles(
            &mut sim,
            v3,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("V3 claim at 100% range");
        assert!(
            !out_unscaled.consumed,
            "at 100% scale V3 should reject 28.6-cell target (Range=25): {out_unscaled:?}"
        );

        sim.set_fps_combat_scales(100, 150);
        let out_scaled = fps_try_fire_spawner_missiles(
            &mut sim,
            v3,
            aim_at(target),
            &rules,
            None,
            &mut FrameEffects::default(),
        )
        .expect("V3 claim at 150% range");
        assert!(
            out_scaled.consumed
                && sim.substrate.entities.get(v3).unwrap().spawn_manager.as_ref()
                    .unwrap().count_docked_spawns() == 0,
            "at 150% fps_range_mult() V3 must fire at 28.6-cell target: {out_scaled:?}"
        );
    }
}
