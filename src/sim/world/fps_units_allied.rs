//! FPS interaction adapters for the Allied special units (Allied track C/O).
//!
//! The standalone 3D FPS controller bypasses the RTS command path: a key
//! press has to turn into the same owner calls the mission/command systems
//! make, without a walk-in. This module is that adapter layer. It owns no
//! game state of its own: every effect goes through an existing owner
//! (`production::engineer_repair`, `change_owner_with_rules`,
//! `bridge_orchestrator::repair_from_engineer`, `spy_infiltration`,
//! `c4_plant`, `passenger::board_passenger`, `miner` and `spawn_manager`).
//!
//! The entry points are:
//! - [`fps_allied_interact_f`] — the F (interact/board/garrison) dispatcher;
//! - [`fps_allied_special_r`] — the R (special/RTB/unload) dispatcher;
//! - the per-unit helpers used by the FPS camera and weapon path:
//!   [`fps_allied_aircraft_check_and_consume_ammo`],
//!   [`fps_step_mirage_disguise`], [`fps_robot_tank_operational`],
//!   [`fps_allied_crush_resistance`], [`fps_step_vehicle_crush`],
//!   [`fps_carrier_or_dest_sync_spawns`] and
//!   [`fps_allied_mcv_toggle_deploy`].
//!
//! Wiring (the shared entry agent applies this; this module does not modify
//! `camera_3d.rs`, `world/mod.rs` or `dispatch.rs`):
//! - `camera_3d::handle_fps_interact` calls [`fps_allied_interact_f`] and
//!   consumes the key when `outcome.consumed`;
//! - the FPS special/RTB key calls [`fps_allied_special_r`];
//! - `spawn_fps_bullet` calls [`fps_allied_aircraft_check_and_consume_ammo`]
//!   for `Ammo=` aircraft before firing;
//! - the FPS ground step calls [`fps_step_vehicle_crush`] for a piloted
//!   crusher and [`fps_step_mirage_disguise`] for a piloted Mirage;
//! - a piloted Destroyer/Carrier fire calls
//!   [`fps_carrier_or_dest_sync_spawns`] ahead of the deck cannon;
//! - `handle_fps_deploy` may delegate the MCV branch to
//!   [`fps_allied_mcv_toggle_deploy`] to get the successor id.
//!
//! Native references live on the owners reached below. This file only
//! reproduces the FPS-specific entry (a key press with no walk) and never
//! invents type-name-only game rules where a retail key exists.

#![allow(dead_code)]

use crate::map::entities::EntityCategory;
use crate::rules::locomotor_type::MovementZone;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::combat::{
    EntityDamageEvent, KillCallback, KillSource, RAD_NO_ATTACKER, ReceiverCallFlags, TargetKind,
};
use crate::sim::components::NavTargetRef;
use crate::sim::find_nearby_cell::{NearbyArgs, NearbyFootprint, PassabilityArgs};
use crate::sim::game_entity::GameEntity;
use crate::sim::lifecycle_request::{LifecycleRequest, UninitReason};
use crate::sim::miner::pay_refinery_owner;
use crate::sim::mission::authority::LiveReadyInputProvider;
use crate::sim::mission::{MissionId, MissionType};
use crate::sim::movement::ground_pose;
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::passenger::{
    BoardingArm, DepartureFailure, DepartureRoute, add_garrison_occupant, board_passenger,
    can_enter_transport, depart_cargo_head, exit_cell_position, reveal_unloaded_passenger,
};
use crate::sim::world::{
    EngineerBuildingAction, FrameEffects, PlacementEvidence, Simulation, UninitContext,
};

/// The shared result of one FPS interaction key press.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FpsUnitActionOutcome {
    /// The key was handled; the caller must not fall through to the generic
    /// action.
    pub consumed: bool,
    /// Player-facing feedback, shown in the selection/message line.
    pub message: Option<String>,
    /// Optional `(start, end, colour, hit)` tracer in world units.
    pub tracer: Option<([f32; 3], [f32; 3], [f32; 3], bool)>,
    /// A replacement entity the camera should attach to (deploy/undeploy).
    pub new_attached_id: Option<u64>,
    /// `(victim, damage, lethal)` for a direct FPS hit resolved here.
    pub target_damage: Option<(u64, i32, bool)>,
}

impl FpsUnitActionOutcome {
    fn noop() -> Self {
        Self::default()
    }

    fn done(message: impl Into<String>) -> Self {
        Self {
            consumed: true,
            message: Some(message.into()),
            ..Self::default()
        }
    }

    fn with_tracer(mut self, tracer: Option<([f32; 3], [f32; 3], [f32; 3], bool)>) -> Self {
        self.tracer = tracer;
        self
    }
}

/// Tracer colour used by the interaction adapters.
const TRACER_COLOUR: [f32; 3] = [1.0, 0.82, 0.18];

/// Reach constants, in leptons (1 cell = 256).
const REACH_2_0_CELLS_SQ: i64 = 512 * 512;
const REACH_2_5_CELLS_SQ: i64 = 640 * 640;
const REACH_3_0_CELLS_SQ: i64 = 768 * 768;
const REACH_3_5_CELLS_SQ: i64 = 896 * 896;
const REACH_4_0_CELLS_SQ: i64 = 1024 * 1024;
const REACH_5_0_CELLS_SQ: i64 = 1280 * 1280;

/// Damage a Dolphin's rescue pulse deals to the entangled squid.
const SONIC_RESCUE_DAMAGE: i32 = 100;

/// Interact `F` with friendly special facilities (`YAPOWR` Bio Reactor
/// infantry garrison/eject and `YAGRND` Grinder unit recycling) ahead of
/// faction-specific unit handlers so every faction's infantry and vehicles can
/// use them in FPS mode.
pub(crate) fn fps_special_facility_interact_f(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    aim_cell: Option<(u16, u16)>,
    force_fire: bool,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    if force_fire {
        return FpsUnitActionOutcome::noop();
    }
    let Some((unit_cat, unit_owner, is_engineer)) =
        sim.substrate.entities.get(unit_id).and_then(|e| {
            if !entity_is_usable(e) {
                return None;
            }
            let obj = sim.object_type(e.type_ref(), rules)?;
            // A transport's F is reserved for boarding. A nearby grinder must
            // never recycle the carrier or eject its occupants on a missed aim.
            if matches!(e.category(), EntityCategory::Unit | EntityCategory::Aircraft)
                && obj.passengers > 0
            {
                return None;
            }
            Some((e.category(), e.owner(), obj.engineer))
        })
    else {
        return FpsUnitActionOutcome::noop();
    };

    // 1. Piloting a Bio Reactor (`InfantryAbsorb=yes`): pressing F ejects one
    // absorbed infantryman cleanly back onto the field.
    if unit_cat == EntityCategory::Structure {
        let is_absorber = sim
            .substrate
            .entities
            .get(unit_id)
            .and_then(|e| sim.object_type(e.type_ref(), rules))
            .is_some_and(|o| o.infantry_absorb);
        if is_absorber {
            let ejected = crate::sim::transport_unload::building_mission_unload_absorber(
                sim,
                rules,
                unit_id,
                effects,
            );
            return if ejected > 0 {
                FpsUnitActionOutcome::done("已从生化反应炉释放 1 名驻扎步兵")
            } else {
                FpsUnitActionOutcome {
                    consumed: true,
                    message: None,
                    ..FpsUnitActionOutcome::default()
                }
            };
        }
        return FpsUnitActionOutcome::noop();
    }

    // Also allow an infantryman currently absorbed inside a Bio Reactor to eject on F.
    let reactor_holding = sim
        .substrate
        .entities
        .values()
        .find(|b| {
            b.category() == EntityCategory::Structure
                && entity_is_usable(b)
                && sim
                    .object_type(b.type_ref(), rules)
                    .is_some_and(|o| o.infantry_absorb)
                && b.passenger_role()
                    .cargo()
                    .is_some_and(|c| c.passengers().contains(&unit_id))
        })
        .map(GameEntity::stable_id);
    if let Some(reactor_id) = reactor_holding {
        let ejected = crate::sim::transport_unload::building_mission_unload_absorber(
            sim,
            rules,
            reactor_id,
            effects,
        );
        return if ejected > 0 {
            FpsUnitActionOutcome::done("步兵已撤离生化反应炉")
        } else {
            FpsUnitActionOutcome::done("步兵暂时无法撤离生化反应炉")
        };
    }

    let resolved_target = resolve_target(sim, target_id, aim_cell);
    // Never redirect a deliberate disguise or boarding aim to a nearby grinder or reactor.
    if resolved_target
        .and_then(|id| sim.substrate.entities.get(id))
        .is_some_and(|target| target.category() == EntityCategory::Infantry)
        && sim
            .substrate
            .entities
            .get(unit_id)
            .and_then(|e| sim.object_type(e.type_ref(), rules))
            .is_some_and(|o| o.agent)
    {
        return FpsUnitActionOutcome::noop();
    }
    if resolved_target.is_some_and(|tid| is_allied_mobile_transport(sim, rules, unit_id, tid)) {
        return FpsUnitActionOutcome::noop();
    }
    let is_friendly_facility = |sim_ref: &Simulation, bid: u64| -> Option<(bool, bool, bool)> {
        let b = sim_ref.substrate.entities.get(bid)?;
        if b.category() != EntityCategory::Structure || !entity_is_usable(b) {
            return None;
        }
        if !crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim_ref.house_alliances),
            &sim_ref.interner,
            unit_owner,
            b.owner(),
        ) {
            return None;
        }
        let obj = sim_ref.object_type(b.type_ref(), rules)?;
        let damaged = b.health.current() < obj.strength;
        Some((obj.infantry_absorb, obj.grinding, damaged))
    };

    let facility = resolved_target
        .filter(|&bid| {
            is_friendly_facility(sim, bid).is_some_and(|(absorbs, grinds, _)| {
                (absorbs && unit_cat == EntityCategory::Infantry) || grinds
            })
        })
        .or_else(|| {
            sim.substrate
                .entities
                .values()
                .filter(|b| {
                    let bid = b.stable_id();
                    is_friendly_facility(sim, bid).is_some_and(|(absorbs, grinds, _)| {
                        (absorbs && unit_cat == EntityCategory::Infantry) || grinds
                    }) && within_reach(sim, rules, unit_id, bid, REACH_2_5_CELLS_SQ)
                })
                .min_by_key(|b| {
                    (
                        footprint_distance_sq_leptons(sim, rules, unit_id, b.stable_id())
                            .unwrap_or(i64::MAX),
                        b.stable_id(),
                    )
                })
                .map(GameEntity::stable_id)
        });

    let Some(facility_id) = facility else {
        return FpsUnitActionOutcome::noop();
    };
    let Some((absorbs, grinds, facility_damaged)) = is_friendly_facility(sim, facility_id) else {
        return FpsUnitActionOutcome::noop();
    };

    // 2. Friendly Bio Reactor (`InfantryAbsorb=yes`): Infantry enters to generate extra power.
    if absorbs && unit_cat == EntityCategory::Infantry {
        if !within_reach(sim, rules, unit_id, facility_id, REACH_3_0_CELLS_SQ) {
            return FpsUnitActionOutcome::done("距离生化反应炉太远");
        }
        let roger = crate::sim::radio::transmit(
            sim,
            unit_id,
            facility_id,
            crate::sim::radio::RadioMessage::CanEnter,
            crate::sim::radio::RadioPayload::default(),
            rules,
            effects,
        ) == crate::sim::radio::RadioResponse::Roger;
        if !roger {
            return FpsUnitActionOutcome::done("生化反应炉驻扎席位已满或无法进入");
        }
        let tracer = entity_tracer(sim, unit_id, facility_id);
        let Some(cell) = nearest_foundation_cell(sim, rules, unit_id, facility_id) else {
            return FpsUnitActionOutcome::done("找不到反应炉入口");
        };
        move_to_cell(sim, unit_id, cell);
        let _ = sim.assign_destination_represented(
            unit_id,
            Some(NavTargetRef::object(facility_id)),
            rules, effects,
        );
        let _ = sim.mission_queue_exact(
            unit_id,
            MissionId::from_known(MissionType::Enter),
            0,
            sim.session.binary_frame(),
            &LiveReadyInputProvider { rules },
        );
        if board_passenger(
            sim,
            rules,
            unit_id,
            facility_id,
            BoardingArm::InfantryBuilding,
            overlay_registry,
            effects,
        ) {
            let mut out = FpsUnitActionOutcome::done("步兵已入驻生化反应炉");
            out.new_attached_id = Some(facility_id);
            return out.with_tracer(tracer);
        }
        return FpsUnitActionOutcome::done("进入生化反应炉失败");
    }

    // 3. Friendly Grinder (`Grinding=yes`): non-aircraft units/infantry recycle themselves
    // into house credits. (A damaged Grinder prioritizes an Engineer's repair first.)
    if grinds && matches!(unit_cat, EntityCategory::Infantry | EntityCategory::Unit) {
        if is_engineer && facility_damaged {
            return FpsUnitActionOutcome::noop();
        }
        if !within_reach(sim, rules, unit_id, facility_id, REACH_3_0_CELLS_SQ) {
            return FpsUnitActionOutcome::done("距离回收厂太远");
        }
        let facility_owner = sim
            .substrate
            .entities
            .get(facility_id)
            .map_or(unit_owner, GameEntity::owner);
        let credits_before =
            crate::sim::credit_income::available_money(&sim.houses, facility_owner);
        let tracer = entity_tracer(sim, unit_id, facility_id);
        let Some(cell) = nearest_foundation_cell(sim, rules, unit_id, facility_id) else {
            return FpsUnitActionOutcome::done("找不到回收厂入口");
        };
        move_to_cell(sim, unit_id, cell);
        let _ = sim.assign_destination_represented(
            unit_id,
            Some(NavTargetRef::object(facility_id)),
            rules, effects,
        );
        let frame = sim.session.binary_frame();
        let _ = sim.mission_queue_exact(
            unit_id,
            MissionId::from_known(MissionType::Eaten),
            0,
            frame,
            &LiveReadyInputProvider { rules },
        );
        let _ = sim.substrate.mission_commence_exact(unit_id, frame);
        if sim.foot_per_cell_eaten(unit_id, rules, overlay_registry, effects) {
            let credits_after =
                crate::sim::credit_income::available_money(&sim.houses, facility_owner);
            let gained = credits_after.saturating_sub(credits_before);
            sim.set_fps_controlled_entity(None);
            return FpsUnitActionOutcome::done(format!(
                "单位已投入回收厂变卖（+{gained} 资金，视角已释放）"
            ))
            .with_tracer(tracer);
        }
        return FpsUnitActionOutcome::done("回收厂无法处理该单位");
    }

    FpsUnitActionOutcome::noop()
}

/// F interaction: engineer repair/capture, spy infiltration/disguise, C4,
/// garrison, passenger boarding, chrono-miner harvest and Dolphin rescue.
///
/// `target_id` is the entity under the FPS crosshair; `aim_cell` is the
/// terrain cell under it when no entity was picked (used to resolve a
/// building the player is looking at).
pub fn fps_allied_interact_f(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    aim_cell: Option<(u16, u16)>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(entity) = sim.substrate.entities.get(unit_id) else {
        return FpsUnitActionOutcome::noop();
    };
    if !entity_is_usable(entity) {
        return FpsUnitActionOutcome::noop();
    }
    let Some(object) = sim.object_type(entity.type_ref(), rules) else {
        return FpsUnitActionOutcome::noop();
    };
    let type_name = sim.interner.resolve(entity.type_ref()).to_ascii_uppercase();
    let category = entity.category();
    let is_engineer = object.engineer;
    let is_spy = object.agent && object.infiltrate;
    let has_c4 = super::fps_specials_b::has_c4(entity, object, rules);
    let is_occupier = object.occupier;
    let passengers = object.passengers;
    let is_chrono_harvester = object.teleporter && object.harvester;
    let target = resolve_target(sim, target_id, aim_cell);

    let is_transport = passengers > 0 && category.is_foot_or_air() && !object.is_simple_deployer;
    if is_transport {
        return transport_interact(
            sim,
            unit_id,
            target,
            rules,
            overlay_registry,
            effects,
        );
    }
    // Any non-transport vehicle or infantry aiming directly at a friendly mobile
    // transport (`Passengers > 0` in the active map rules) can press F to board it
    // whenever map rules (`Size <= SizeLimit`, capacity, etc.) allow.
    // Leave Crazy Ivan (`IVAN`/`CIVAN`) free to plant bombs on friendly transports
    // and Dolphin (`DLPH`) free to rescue squid-entangled allies.
    if !matches!(type_name.as_str(), "IVAN" | "CIVAN")
        && let Some(tid) = target
        && is_allied_mobile_transport(sim, rules, unit_id, tid)
        && !(type_name == "DLPH" && victim_is_friendly_entangled(sim, entity.owner(), tid))
    {
        return board_aimed_transport(sim, unit_id, tid, rules, overlay_registry, effects);
    }
    if type_name == "ENGI" || is_engineer {
        return engineer_interact(sim, unit_id, target, rules, overlay_registry, effects);
    }
    if type_name == "SPY" || is_spy {
        return spy_interact(sim, unit_id, target, rules, overlay_registry, effects);
    }
    if matches!(type_name.as_str(), "SEAL" | "TANY" | "E7") || has_c4 {
        return c4_interact(
            sim,
            unit_id,
            target,
            &type_name,
            rules,
            overlay_registry,
            effects,
        );
    }
    if type_name == "GI" || is_occupier {
        return garrison_interact(sim, unit_id, target, rules, overlay_registry, effects);
    }
    if type_name == "CMIN" || is_chrono_harvester {
        return match crate::sim::world::fps_specials_a::fps_harvest_ore_step(
            sim,
            unit_id,
            rules,
            overlay_registry,
            effects,
        ) {
            Ok((gained, stored)) => {
                FpsUnitActionOutcome::done(format!("已采集矿石 +{gained}（矿舱 {stored}）"))
            }
            Err(message) => FpsUnitActionOutcome {
                consumed: true,
                message: Some(message.to_string()),
                ..FpsUnitActionOutcome::default()
            },
        };
    }
    if type_name == "DLPH" {
        return dolphin_interact(sim, unit_id, target, rules, overlay_registry, effects);
    }
    FpsUnitActionOutcome::noop()
}

/// R interaction: Chrono Miner unconditional return, aircraft RTB/rearm and
/// transport Unload-All.
pub fn fps_allied_special_r(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(entity) = sim.substrate.entities.get(unit_id) else {
        return FpsUnitActionOutcome::noop();
    };
    if !entity_is_usable(entity) {
        return FpsUnitActionOutcome::noop();
    }
    let Some(object) = sim.object_type(entity.type_ref(), rules) else {
        return FpsUnitActionOutcome::noop();
    };
    let type_name = sim.interner.resolve(entity.type_ref()).to_ascii_uppercase();
    let category = entity.category();
    let is_chrono_harvester = object.teleporter && object.harvester;
    let passengers = object.passengers;

    if type_name == "CMIN" || is_chrono_harvester {
        return chrono_miner_return(sim, unit_id, rules, effects);
    }
    if passengers > 0 && category.is_foot_or_air() && !object.is_simple_deployer {
        let unloaded = transport_unload_all(sim, unit_id, rules, overlay_registry, effects);
        return if unloaded > 0 {
            FpsUnitActionOutcome::done(format!("已卸载 {unloaded} 名乘客"))
        } else {
            FpsUnitActionOutcome {
                consumed: true,
                message: None,
                ..FpsUnitActionOutcome::default()
            }
        };
    }
    if category == EntityCategory::Aircraft || matches!(type_name.as_str(), "ORCA" | "BEAG") {
        return aircraft_rtb(sim, unit_id, rules, overlay_registry, effects);
    }
    let _ = target_id;
    FpsUnitActionOutcome::noop()
}

// ---------------------------------------------------------------------------
// Engineer
// ---------------------------------------------------------------------------

/// Direct-control equivalent of the BombDisarm warhead. Resolve contact
/// at the target footprint so even a large building can be serviced from its edge.
/// No fallback projectile and no ownership change on a failed disarm.
pub fn fps_engineer_disarm(
    sim: &mut Simulation,
    actor: u64,
    target: Option<u64>,
    rules: &RuleSet,
) -> Option<super::FpsInteractResult> {
    let victim = target?;
    let engineer = sim.substrate.entities.get(actor)?;
    let ty = sim.object_type(engineer.type_ref(), rules)?;
    if !ty.engineer || !entity_is_usable(engineer) || actor == victim
        || !sim.bomb_carriers().contains(&victim)
    {
        return None;
    }
    let weapon = ty.primary().and_then(|name| rules.weapon(name))
        .filter(|w| rules.weapon_warhead(w).is_some_and(|wh| wh.bomb_disarm))?;
    let reach = i64::from(weapon.range_leptons.max(0));
    let message = if !sim.bomb_detachable(victim, rules) {
        "无法拆除此炸弹"
    } else if !within_reach(sim, rules, actor, victim, reach * reach) {
        "靠近目标后再拆弹"
    } else {
        Simulation::bomb_defuse(&mut sim.substrate, &mut sim.bombs, &mut sim.sound_events, victim);
        sim.fps_pending_infantry_fire = Some(actor);
        "炸弹已拆除"
    };
    Some(super::FpsInteractResult {
        consumed: true,
        message: Some(message.to_string()),
        ..Default::default()
    })
}

fn engineer_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some((target_owner, target_category, target_name)) =
        sim.substrate.entities.get(target_id).map(|target| {
            (
                target.owner(),
                target.category(),
                sim.interner.resolve(target.type_ref()).to_ascii_uppercase(),
            )
        })
    else {
        return FpsUnitActionOutcome::noop();
    };
    let actor_owner = sim
        .substrate
        .entities
        .get(unit_id)
        .map(GameEntity::owner)
        .unwrap_or(target_owner);
    let allied = crate::sim::combat::combat_weapon::is_ally_by_object(
        Some(&sim.house_alliances),
        &sim.interner,
        actor_owner,
        target_owner,
    );

    // Engineer into an allied IFV: the gunner slot becomes the Repair IFV.
    if target_category == EntityCategory::Unit
        && target_name == "FV"
        && allied
        && within_reach(sim, rules, unit_id, target_id, REACH_3_0_CELLS_SQ)
    {
        if !can_enter_transport(sim, rules, unit_id, target_id) {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("多功能步兵车无法装载工程师".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        if board_passenger(
            sim,
            rules,
            unit_id,
            target_id,
            BoardingArm::InfantryTransport,
            overlay_registry,
            effects,
        ) {
            return FpsUnitActionOutcome::done("工程师已进入多功能步兵车");
        }
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("进入多功能步兵车失败".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }

    if target_category != EntityCategory::Structure {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("工程师只能作用于建筑或多功能步兵车".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !within_reach(sim, rules, unit_id, target_id, REACH_3_0_CELLS_SQ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("距离目标太远".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }

    // with_driver already verified this peer's pilot and owner. The local RTS
    // command grant differs between peers, especially with an AI commander.
    let action = if sim.network_crew_active() {
        if sim.fps_controlled_entity() != Some(unit_id) || sim.fps_viewer_house != Some(actor_owner) {
            return FpsUnitActionOutcome::noop();
        }
        sim.engineer_action_for_authorized_actor(unit_id, target_id, rules)
    } else {
        sim.engineer_building_action(unit_id, target_id, rules)
    };
    let Some(action) = action else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑无法由工程师处理".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    match action {
        EngineerBuildingAction::Repair(true)
        | EngineerBuildingAction::Capture
        | EngineerBuildingAction::Damage => {
            let Some(target) = sim.substrate.entities.get(target_id) else {
                return FpsUnitActionOutcome::noop();
            };
            if sim
                .object_type(target.type_ref(), rules)
                .is_some_and(|object| object.bridge_repair_hut)
            {
                // A hut's repair is anchored to the engineer's actual cell.
                return match crate::sim::world::bridge_orchestrator::repair_from_engineer(
                    sim,
                    rules,
                    unit_id,
                    effects,
                ) {
                    Ok(true) => {
                        consume_entity(sim, unit_id, rules, overlay_registry, effects);
                        FpsUnitActionOutcome::done("工程师已修复桥梁")
                    }
                    Ok(false) => FpsUnitActionOutcome::done("桥梁无需维修"),
                    Err(_) => FpsUnitActionOutcome::done("桥梁修复失败"),
                };
            }

            // F replaces walking to the foundation, not the building's Entered
            // event (0x519B53) or its synchronous ownership changes.
            let before = target.health.current();
            if sim
                .infantry_enter_admitted_building(
                    unit_id,
                    target_id,
                    rules,
                    overlay_registry,
                    effects,
                )
                .is_err()
            {
                return FpsUnitActionOutcome::done("工程师进入建筑失败");
            }
            let target = sim.substrate.entities.get(target_id);
            if let Some(target) = target {
                if target.owner() == actor_owner && target_owner != actor_owner {
                    return FpsUnitActionOutcome::done(if target.health.current() > before {
                        "工程师已修复并接管建筑"
                    } else {
                        "工程师已占领建筑"
                    });
                }
                if target.health.current() > before {
                    return FpsUnitActionOutcome::done("工程师已修复建筑");
                }
            }
            let after = target.map_or(0, |building| building.health.current());
            if after < before && action == EngineerBuildingAction::Damage {
                return FpsUnitActionOutcome {
                    target_damage: Some((target_id, before - after, after <= 0)),
                    ..FpsUnitActionOutcome::done("工程师已破坏建筑")
                };
            }
            FpsUnitActionOutcome::done("工程师行动结束")
        }
        EngineerBuildingAction::Repair(false) => FpsUnitActionOutcome::done("建筑无需维修"),
        EngineerBuildingAction::NoEnter => FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑当前无法进入".to_string()),
            ..FpsUnitActionOutcome::default()
        },
        EngineerBuildingAction::EnterHospital | EngineerBuildingAction::EnterGrinder => {
            FpsUnitActionOutcome {
                consumed: true,
                message: Some("该建筑需要特殊进入方式".to_string()),
                ..FpsUnitActionOutcome::default()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Spy
// ---------------------------------------------------------------------------

fn spy_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some((target_owner, target_category, target_spyable)) =
        sim.substrate.entities.get(target_id).map(|target| {
            (
                target.owner(),
                target.category(),
                sim.object_type(target.type_ref(), rules)
                    .is_some_and(|object| object.spyable),
            )
        })
    else {
        return FpsUnitActionOutcome::noop();
    };
    let spy_owner = sim
        .substrate
        .entities
        .get(unit_id)
        .map(GameEntity::owner)
        .unwrap_or(target_owner);
    let allied = crate::sim::combat::combat_weapon::is_ally_by_object(
        Some(&sim.house_alliances),
        &sim.interner,
        spy_owner,
        target_owner,
    );

    if target_category == EntityCategory::Structure {
        if allied {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("不能渗透己方建筑".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        if !target_spyable {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("该建筑不可渗透".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        if !within_reach(sim, rules, unit_id, target_id, REACH_4_0_CELLS_SQ) {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("距离目标太远".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        let tracer = entity_tracer(sim, unit_id, target_id);
        sim.infiltrate_building(target_id, spy_owner, rules);
        consume_entity(sim, unit_id, rules, overlay_registry, effects);
        return FpsUnitActionOutcome::done("间谍渗透成功").with_tracer(tracer);
    }

    if target_category == EntityCategory::Infantry {
        // The worn uniform follows the chosen infantryman's actual or apparent
        // house. Only building infiltration above is restricted to enemies.
        if unit_id == target_id || !sim.substrate.entities.get(target_id).is_some_and(entity_is_usable) {
            return FpsUnitActionOutcome::done("请选择另一名存活的步兵");
        }
        // MakeupKit Range=-2 applies across the map. The camera already
        // checks the viewer's fog when picking the infantryman. Only the
        // building branch above requires physical proximity.
        // `InfantryClass::DisguiseAs @ 0x00522700`: the spy wears the
        // target infantryman's own disguise (or its type and owner).
        sim.disguise_as(unit_id, Some(target_id), true, rules);
        let disguised = sim
            .substrate
            .entities
            .get(unit_id)
            .and_then(|spy| spy.seldom.disguise.as_ref())
            .is_some_and(|disguise| disguise.is_disguised());
        return if disguised {
            FpsUnitActionOutcome::done("间谍已取得伪装")
        } else {
            FpsUnitActionOutcome {
                consumed: true,
                message: Some("无法伪装成该目标".to_string()),
                ..FpsUnitActionOutcome::default()
            }
        };
    }

    FpsUnitActionOutcome {
        consumed: true,
        message: Some("间谍无法作用于该目标".to_string()),
        ..FpsUnitActionOutcome::default()
    }
}

// ---------------------------------------------------------------------------
// SEAL / Tanya
// ---------------------------------------------------------------------------

pub(super) fn c4_in_reach(sim: &Simulation, rules: &RuleSet, actor: u64, building: u64) -> bool {
    within_reach(sim, rules, actor, building, REACH_2_5_CELLS_SQ)
}

fn c4_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    type_name: &str,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let saboteur_owner = sim
        .substrate
        .entities
        .get(unit_id)
        .map(GameEntity::owner);
    let target_id = target_id.or_else(|| {
        let sab_owner = saboteur_owner?;
        let is_tanya = matches!(type_name, "TANY" | "E7");
        crate::sim::world::fps_units_sov_yuri::nearest_live_in_range(
            sim,
            rules,
            unit_id,
            2.5,
            |ent| {
                let tid = ent.stable_id();
                if is_tanya && ent.category() == EntityCategory::Unit {
                    return !crate::sim::combat::combat_weapon::is_ally_by_object(
                        Some(&sim.house_alliances),
                        &sim.interner,
                        sab_owner,
                        ent.owner(),
                    );
                }
                ent.category() == EntityCategory::Structure
                    && crate::sim::world::fps_specials_b::fps_c4_target_admits(
                        sim, unit_id, tid, rules,
                    )
            },
        )
    });
    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some((target_owner, target_category, target_naval, target_strength)) =
        sim.substrate.entities.get(target_id).map(|target| {
            let object = sim.object_type(target.type_ref(), rules);
            (
                target.owner(),
                target.category(),
                object.is_some_and(|object| object.naval),
                object.map_or(0, |object| object.strength),
            )
        })
    else {
        return FpsUnitActionOutcome::noop();
    };
    let saboteur_owner = sim
        .substrate
        .entities
        .get(unit_id)
        .map(GameEntity::owner)
        .unwrap_or(target_owner);

    // Tanya / E7 can C4-destroy any non-allied enemy vehicle/naval vessel at close range.
    if matches!(type_name, "TANY" | "E7")
        && target_category == EntityCategory::Unit
        && !crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim.house_alliances),
            &sim.interner,
            saboteur_owner,
            target_owner,
        )
        && within_reach(sim, rules, unit_id, target_id, REACH_2_5_CELLS_SQ)
    {
        let strength = target_strength.max(1);
        let tracer = entity_tracer(sim, unit_id, target_id);
        apply_c4_damage(
            sim,
            unit_id,
            target_id,
            strength,
            rules,
            overlay_registry,
            effects,
        );
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some(if target_naval {
                "已炸毁敌方舰船".to_string()
            } else {
                "已用 C4 炸毁敌方坦克/载具".to_string()
            }),
            tracer,
            new_attached_id: None,
            target_damage: Some((target_id, strength, true)),
        };
    }

    if target_category != EntityCategory::Structure {
        return FpsUnitActionOutcome {
            consumed: true,
            message: if matches!(type_name, "TANY" | "E7") {
                None
            } else {
                Some("C4 只能安放在建筑或 Tanya 的敌方载具上".to_string())
            },
            ..FpsUnitActionOutcome::default()
        };
    }
    if !crate::sim::world::fps_specials_b::fps_c4_target_admits(sim, unit_id, target_id, rules) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑无法安放 C4".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !c4_in_reach(sim, rules, unit_id, target_id) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("距离目标太远".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    // Native planters walk onto the foundation; a Chrono Commando stays
    // outside. Let the shared plant path choose the appropriate arrival.
    if sim.fps_plant_c4(unit_id, target_id, rules, overlay_registry, effects) {
        FpsUnitActionOutcome::done("C4 已安放").with_tracer(entity_tracer(sim, unit_id, target_id))
    } else {
        FpsUnitActionOutcome {
            consumed: true,
            message: Some("C4 安放失败".to_string()),
            ..FpsUnitActionOutcome::default()
        }
    }
}

// ---------------------------------------------------------------------------
// GI / garrison
// ---------------------------------------------------------------------------

fn garrison_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    // Already inside a garrison: eject the occupants (Release mode).
    let holding = sim
        .substrate
        .entities
        .values()
        .find(|candidate| {
            candidate.category() == EntityCategory::Structure
                && candidate
                    .passenger_role()
                    .occupants()
                    .ids()
                    .contains(&unit_id)
        })
        .map(GameEntity::stable_id);
    if let Some(building) = holding {
        let ejected = crate::sim::passenger::garrison_eject::sell_building_occupants(
            sim,
            rules,
            overlay_registry,
            building,
            crate::sim::passenger::garrison_eject::GarrisonEjectMode::Release,
            effects,
        );
        return if ejected > 0 {
            FpsUnitActionOutcome::done("驻军已撤离建筑")
        } else {
            FpsUnitActionOutcome {
                consumed: true,
                message: Some("驻军无法撤离".to_string()),
                ..FpsUnitActionOutcome::default()
            }
        };
    }

    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some(can_be_occupied) = sim
        .substrate
        .entities
        .get(target_id)
        .and_then(|target| sim.object_type(target.type_ref(), rules))
        .map(|object| object.can_be_occupied)
    else {
        return FpsUnitActionOutcome::noop();
    };
    if !can_be_occupied {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑不可驻守".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !within_reach(sim, rules, unit_id, target_id, REACH_2_5_CELLS_SQ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("距离目标太远".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !crate::sim::passenger::building_can_be_occupied_by(sim, rules, target_id, unit_id) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("当前无法进入该建筑".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    let tracer = entity_tracer(sim, unit_id, target_id);
    match add_garrison_occupant(sim, rules, unit_id, target_id, overlay_registry, effects) {
        Ok(true) => FpsUnitActionOutcome::done("步兵已进入建筑驻守").with_tracer(tracer),
        _ => FpsUnitActionOutcome {
            consumed: true,
            message: Some("进入建筑失败".to_string()),
            ..FpsUnitActionOutcome::default()
        },
    }
}

// ---------------------------------------------------------------------------
// Transports
// ---------------------------------------------------------------------------

fn is_mobile_transport_object(
    category: EntityCategory,
    object: &crate::rules::object_type::ObjectType,
) -> bool {
    matches!(category, EntityCategory::Unit | EntityCategory::Aircraft)
        && object.passengers > 0
        && !object.is_simple_deployer
}

fn is_allied_mobile_transport(
    sim: &Simulation,
    rules: &RuleSet,
    actor_id: u64,
    target_id: u64,
) -> bool {
    if actor_id == target_id {
        return false;
    }
    let Some(actor) = sim.substrate.entities.get(actor_id) else {
        return false;
    };
    let Some(target) = sim.substrate.entities.get(target_id) else {
        return false;
    };
    if !entity_is_usable(target) {
        return false;
    }
    let Some(target_obj) = sim.object_type(target.type_ref(), rules) else {
        return false;
    };
    is_mobile_transport_object(target.category(), target_obj)
        && crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim.house_alliances),
            &sim.interner,
            actor.owner(),
            target.owner(),
        )
}

fn board_aimed_transport(
    sim: &mut Simulation,
    passenger_id: u64,
    carrier_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    if !eligible_passenger(sim, rules, carrier_id, passenger_id, false) {
        return FpsUnitActionOutcome::done("目标载具无法装载当前单位");
    }
    if !within_reach(sim, rules, passenger_id, carrier_id, REACH_4_0_CELLS_SQ) {
        return FpsUnitActionOutcome::done("请靠近载具后再登车");
    }
    let arm = if sim
        .substrate
        .entities
        .get(passenger_id)
        .is_some_and(|pax| pax.category() == EntityCategory::Infantry)
    {
        BoardingArm::InfantryTransport
    } else {
        BoardingArm::UnitTransport
    };
    let tracer = entity_tracer(sim, passenger_id, carrier_id);
    if board_passenger(
        sim,
        rules,
        passenger_id,
        carrier_id,
        arm,
        overlay_registry,
        effects,
    ) {
        return FpsUnitActionOutcome::done("已登上载具").with_tracer(tracer);
    }
    FpsUnitActionOutcome::done("登车载具失败")
}

fn transport_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some((category, passengers_cap, ares_by_size)) = sim
        .substrate
        .entities
        .get(unit_id)
        .and_then(|e| {
            let obj = sim.object_type(e.type_ref(), rules)?;
            Some((e.category(), obj.passengers, obj.ares_passengers_by_size))
        })
    else {
        return FpsUnitActionOutcome::noop();
    };
    // Air transports keep the existing landing / untargeted takeoff control.
    // An attempted pickup (even if it fails) leaves a grounded craft in place.
    let helicopter = category == EntityCategory::Aircraft;
    if helicopter && !sim.fps_air_landed() {
        sim.set_fps_air_landed(true);
        return FpsUnitActionOutcome::done("运输直升机已降落");
    }
    let cargo = sim
        .substrate
        .entities
        .get(unit_id)
        .and_then(|e| e.passenger_role().cargo());
    let loaded = cargo.is_some_and(|c| c.count() > 0);
    let full = cargo.is_some_and(|c| {
        if rules.ares_form() && !ares_by_size {
            c.count() as i32 >= passengers_cap
        } else {
            c.total_size() >= passengers_cap
        }
    });
    let candidate = if let Some(target) = target_id {
        if target != unit_id && eligible_passenger(sim, rules, unit_id, target, true) {
            if !within_reach(sim, rules, unit_id, target, REACH_4_0_CELLS_SQ) {
                return FpsUnitActionOutcome::done("请靠近乘客后再装载");
            }
            Some(target)
        } else if is_allied_mobile_transport(sim, rules, unit_id, target)
            && eligible_passenger(sim, rules, target, unit_id, false)
        {
            // Piloting a smaller transport (e.g. IFV / modded Battle Fortress)
            // aimed at a larger friendly transport that can carry it: board it!
            return board_aimed_transport(sim, unit_id, target, rules, overlay_registry, effects);
        } else if full {
            return FpsUnitActionOutcome::done("载具已满");
        } else {
            return FpsUnitActionOutcome::done("目标无法登车");
        }
    } else if helicopter && loaded {
        None
    } else if full {
        return FpsUnitActionOutcome::done("载具已满");
    } else {
        nearest_eligible_passenger(sim, rules, unit_id, REACH_3_5_CELLS_SQ)
    };
    if let Some(passenger) = candidate {
        let arm = if sim
            .substrate
            .entities
            .get(passenger)
            .is_some_and(|pax| pax.category() == EntityCategory::Infantry)
        {
            BoardingArm::InfantryTransport
        } else {
            BoardingArm::UnitTransport
        };
        let tracer = entity_tracer(sim, unit_id, passenger);
        if board_passenger(
            sim,
            rules,
            passenger,
            unit_id,
            arm,
            overlay_registry,
            effects,
        ) {
            return FpsUnitActionOutcome::done("已装载乘客").with_tracer(tracer);
        }
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("装载乘客失败".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }

    if helicopter {
        sim.set_fps_air_landed(false);
        return FpsUnitActionOutcome::done("运输直升机已升空");
    }
    // F never routes to unload, including an occupied hold with no candidate.
    FpsUnitActionOutcome::done("附近没有可装载的乘客")
}

fn eligible_passenger(
    sim: &Simulation,
    rules: &RuleSet,
    carrier_id: u64,
    passenger_id: u64,
    reject_network_hero: bool,
) -> bool {
    if carrier_id == passenger_id {
        return false;
    }
    let Some(carrier) = sim.substrate.entities.get(carrier_id) else {
        return false;
    };
    let Some(passenger) = sim.substrate.entities.get(passenger_id) else {
        return false;
    };
    let Some(carrier_obj) = sim.object_type(carrier.type_ref(), rules) else {
        return false;
    };
    let Some(passenger_obj) = sim.object_type(passenger.type_ref(), rules) else {
        return false;
    };
    if !is_mobile_transport_object(carrier.category(), carrier_obj) {
        return false;
    }
    if rules.ares() && carrier_obj.techno_combat().movement().no_manual_enter() {
        return false;
    }
    if !entity_is_usable(passenger)
        || (reject_network_hero && sim.is_network_hero(passenger_id))
        || passenger.passenger_role().is_inside_transport()
    {
        return false;
    }
    if !matches!(
        passenger.category(),
        EntityCategory::Infantry | EntityCategory::Unit
    ) {
        return false;
    }
    if passenger.category() == EntityCategory::Infantry && passenger_obj.balloon_hover {
        return false;
    }
    // AircraftClass::Receive_Radio only checks passenger count; enforce the
    // map's SizeLimit= here so vanilla air transports stay infantry-only while
    // custom maps raising SizeLimit= can load vehicles too.
    if carrier.category() == EntityCategory::Aircraft {
        if carrier_obj.size_limit > 0.0 {
            if !crate::sim::passenger::PassengerCargo::size_within_limit(
                passenger_obj.size,
                carrier_obj.size_limit,
            ) {
                return false;
            }
        } else if passenger.category() != EntityCategory::Infantry {
            return false;
        }
    }
    if !crate::sim::combat::combat_weapon::is_ally_by_object(
        Some(&sim.house_alliances),
        &sim.interner,
        carrier.owner(),
        passenger.owner(),
    ) {
        return false;
    }
    can_enter_transport(sim, rules, passenger_id, carrier_id)
}

fn nearest_eligible_passenger(
    sim: &Simulation,
    rules: &RuleSet,
    carrier_id: u64,
    reach_sq: i64,
) -> Option<u64> {
    let carrier_position = sim
        .substrate
        .entities
        .get(carrier_id)
        .map(|entity| ground_pose::position_world_coord(&entity.position))?;
    sim.substrate
        .entities
        .values()
        .filter_map(|candidate| {
            let id = candidate.stable_id();
            if id == carrier_id || !eligible_passenger(sim, rules, carrier_id, id, true) {
                return None;
            }
            let position = ground_pose::position_world_coord(&candidate.position);
            let dx = i64::from(position.x) - i64::from(carrier_position.x);
            let dy = i64::from(position.y) - i64::from(carrier_position.y);
            let distance = dx * dx + dy * dy;
            (distance <= reach_sq).then_some((distance, id))
        })
        .min_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)))
        .map(|(_, id)| id)
}

pub(crate) fn transport_unload_all(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> u32 {
    let mut unloaded = 0;
    while unloaded < 64 {
        let remaining = sim
            .substrate
            .entities
            .get(unit_id)
            .and_then(|carrier| carrier.passenger_role().cargo())
            .map_or(0, |cargo| cargo.count());
        if remaining == 0 {
            break;
        }
        if !unload_one_passenger(sim, unit_id, rules, overlay_registry, effects) {
            break;
        }
        unloaded += 1;
    }
    unloaded
}

fn unload_one_passenger(
    sim: &mut Simulation,
    transport_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> bool {
    let Some(transport) = sim.substrate.entities.get(transport_id) else {
        return false;
    };
    let route = if transport.category() == EntityCategory::Aircraft {
        DepartureRoute::LandedAircraft
    } else {
        DepartureRoute::Vehicle
    };
    let transport_cell = (transport.position.rx(), transport.position.ry());
    depart_cargo_head(
        sim,
        rules,
        transport_id,
        route,
        |sim, passenger_id, effects| {
            let Some(position) = find_exit_cell(sim, rules, passenger_id, transport_cell) else {
                return Err(DepartureFailure::Placement);
            };
            let reveal = exit_cell_position(sim, passenger_id, position.0, position.1, position.2);
            reveal_unloaded_passenger(
                sim,
                rules,
                transport_id,
                passenger_id,
                reveal,
                PlacementEvidence::MarkSucceeded,
                None,
                effects,
            )?;
            sim.queue_order_mission(passenger_id, MissionType::Move, rules);
            Ok(())
        },
        effects,
    )
    .is_ok()
}

fn find_exit_cell(
    sim: &Simulation,
    rules: &RuleSet,
    passenger_id: u64,
    carrier_cell: (u16, u16),
) -> Option<(u16, u16, u8)> {
    let passenger = sim.substrate.entities.get(passenger_id)?;
    let object = sim.object_type(passenger.type_ref(), rules)?;
    let speed_type = object.speed_type;
    for (dx, dy) in crate::util::direction::DIRECTION_DELTAS {
        let x = i32::from(carrier_cell.0) + dx;
        let y = i32::from(carrier_cell.1) + dy;
        if x < 0 || y < 0 || x > i32::from(u16::MAX) || y > i32::from(u16::MAX) {
            continue;
        }
        let cell = (x as u16, y as u16);
        if let Some(terrain) = sim.resolved_terrain.as_ref()
            && terrain.cell(cell.0, cell.1).is_some_and(|cell| {
                matches!(
                    cell.land_type,
                    value
                        if value == crate::rules::terrain_rules::LandType::Water.as_index()
                            || value == crate::rules::terrain_rules::LandType::Rock.as_index()
                            || value == crate::rules::terrain_rules::LandType::Wall.as_index()
                )
            })
        {
            continue;
        }
        let Some(found) = sim.nearby_passable_cell(
            (x, y),
            NearbyArgs::plain(
                PassabilityArgs {
                    speed_type,
                    required_zone_id: None,
                    movement_zone: MovementZone::Normal,
                    bridge_aware_zone: false,
                },
                NearbyFootprint::SINGLE,
            ),
        ) else {
            continue;
        };
        let offset = (i32::from(found.0) - x, i32::from(found.1) - y);
        if offset.0.abs() > 1 || offset.1.abs() > 1 {
            continue;
        }
        let level = sim
            .resolved_terrain
            .as_ref()
            .and_then(|terrain| terrain.cell(found.0, found.1))
            .map_or(0, |cell| cell.level);
        return Some((found.0, found.1, level));
    }
    None
}

// ---------------------------------------------------------------------------
// Dolphin
// ---------------------------------------------------------------------------

fn dolphin_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let dolphin_owner = sim
        .substrate
        .entities
        .get(unit_id)
        .map(GameEntity::owner)
        .unwrap_or_else(|| sim.interner.intern(""));
    let victim = target_id
        .filter(|&target| {
            victim_is_friendly_entangled(sim, dolphin_owner, target)
                && within_reach(sim, rules, unit_id, target, REACH_5_0_CELLS_SQ)
        })
        .or_else(|| nearest_entangled_friend(sim, dolphin_owner, unit_id, REACH_5_0_CELLS_SQ));
    let Some(victim) = victim else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some(squid) = sim
        .substrate
        .entities
        .get(victim)
        .and_then(|vessel| vessel.parasite.eater())
    else {
        return FpsUnitActionOutcome::noop();
    };
    apply_c4_damage(
        sim,
        unit_id,
        squid,
        SONIC_RESCUE_DAMAGE,
        rules,
        overlay_registry,
        effects,
    );
    // Forced release (ExitUnit `0x0062A4A0`) frees the victim.
    sim.parasite_force_release(squid, 0, rules, effects);
    FpsUnitActionOutcome {
        consumed: true,
        message: Some("声呐脉冲已解救友舰".to_string()),
        tracer: entity_tracer(sim, unit_id, victim),
        new_attached_id: None,
        target_damage: Some((squid, SONIC_RESCUE_DAMAGE, false)),
    }
}

fn victim_is_friendly_entangled(
    sim: &Simulation,
    dolphin_owner: crate::sim::intern::InternedId,
    victim_id: u64,
) -> bool {
    let Some(victim) = sim.substrate.entities.get(victim_id) else {
        return false;
    };
    entity_is_usable(victim)
        && victim.parasite.eater().is_some()
        && crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim.house_alliances),
            &sim.interner,
            dolphin_owner,
            victim.owner(),
        )
}

fn nearest_entangled_friend(
    sim: &Simulation,
    dolphin_owner: crate::sim::intern::InternedId,
    dolphin_id: u64,
    reach_sq: i64,
) -> Option<u64> {
    let dolphin_position = sim
        .substrate
        .entities
        .get(dolphin_id)
        .map(|entity| ground_pose::position_world_coord(&entity.position))?;
    sim.substrate
        .entities
        .values()
        .filter_map(|candidate| {
            let id = candidate.stable_id();
            if !victim_is_friendly_entangled(sim, dolphin_owner, id) {
                return None;
            }
            let position = ground_pose::position_world_coord(&candidate.position);
            let dx = i64::from(position.x) - i64::from(dolphin_position.x);
            let dy = i64::from(position.y) - i64::from(dolphin_position.y);
            let distance = dx * dx + dy * dy;
            (distance <= reach_sq).then_some((distance, id))
        })
        .min_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)))
        .map(|(_, id)| id)
}

// ---------------------------------------------------------------------------
// Chrono Miner
// ---------------------------------------------------------------------------

/// One FPS harvest tick for a Chrono Miner, delegating to the stream-A owner
/// [`fps_specials_a::fps_harvest_ore_step`], which scans the miner's own cell
/// and the eight neighbours and stores one bale through the production
/// `Harvest_Ore_Tick` kernel.
///
/// [`fps_specials_a::fps_harvest_ore_step`]: crate::sim::world::fps_specials_a::fps_harvest_ore_step
pub fn fps_harvest_ore_step(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
) -> bool {
    crate::sim::world::fps_specials_a::fps_harvest_ore_step(
        sim,
        unit_id,
        rules,
        overlay_registry,
        &mut FrameEffects::default(),
    )
    .is_ok()
}

fn chrono_miner_return(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(dock_types) = sim
        .substrate
        .entities
        .get(unit_id)
        .and_then(|entity| sim.object_type(entity.type_ref(), rules))
        .map(|object| object.dock.clone())
    else {
        return FpsUnitActionOutcome::noop();
    };
    if dock_types.is_empty() {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("该采矿车没有可用的精炼厂".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    // The stream-A owner resolves the destination unconditionally (a partial
    // or empty Chrono Miner may still return home on the FPS R key).
    let cell =
        crate::sim::world::fps_specials_a::fps_chrono_return_destination(sim, unit_id, rules);
    let Some((rx, ry)) = cell else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("找不到可返回的精炼厂".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    let bay = crate::sim::miner::miner_system::find_docking_bay(
        sim,
        rules,
        unit_id,
        &dock_types,
        false,
        false,
        effects,
    );
    let teleported = sim
        .fps_chrono_teleport_to(unit_id, f32::from(rx), f32::from(ry), rules, effects)
        .is_ok();
    // The FPS R action promises the return even when the chrono jump is on
    // cooldown or the locomotor runtime is absent: fall back to the direct
    // FPS relocation owner so the auto-unload still runs at home.
    if !teleported {
        move_to_cell(sim, unit_id, (rx, ry));
    }
    let bales = bay.map_or(0, |bay| unload_cargo_to_refinery(sim, rules, bay, unit_id));
    let message = if teleported {
        if bales > 0 {
            format!("超时空返航，已卸载 {bales} 单位矿石")
        } else {
            "超时空返航完成".to_string()
        }
    } else if bales > 0 {
        format!("已返回精炼厂并卸载 {bales} 单位矿石")
    } else {
        "已返回精炼厂".to_string()
    };
    FpsUnitActionOutcome {
        consumed: true,
        message: Some(message),
        tracer: Some((
            entity_world(sim, unit_id),
            cell_world(rx, ry, 0.5),
            TRACER_COLOUR,
            teleported,
        )),
        ..FpsUnitActionOutcome::default()
    }
}

fn unload_cargo_to_refinery(
    sim: &mut Simulation,
    rules: &RuleSet,
    refinery: u64,
    miner_id: u64,
) -> u32 {
    // Group the hold by native Tiberium slot, in slot order, then pay through
    // the shared refinery owner. The FPS return is treated as an arrival at
    // the staging cell, so the hold is emptied through the same Miner
    // constructor rather than a native dump animation.
    let mut slots: std::collections::BTreeMap<crate::rules::tiberium_type::TiberiumTypeId, i32> =
        std::collections::BTreeMap::new();
    let Some(miner) = sim
        .substrate
        .entities
        .get(miner_id)
        .and_then(|entity| entity.miner.as_deref())
    else {
        return 0;
    };
    for bale in miner.cargo() {
        *slots.entry(bale.tiberium_type).or_insert(0) += 1;
    }
    let mut total = 0u32;
    for (slot, bales) in slots {
        if bales > 0 {
            pay_refinery_owner(sim, rules, refinery, slot, bales);
            total = total.saturating_add(bales as u32);
        }
    }
    if let Some(entity) = sim.substrate.entities.get_mut(miner_id)
        && let Some((kind, capacity)) = entity
            .miner
            .as_deref()
            .map(|miner| (miner.kind(), miner.capacity_bales()))
    {
        entity.miner = Some(Box::new(crate::sim::miner::Miner::new(
            kind,
            &crate::sim::miner::MinerConfig::default(),
            capacity,
        )));
    }
    total
}

// ---------------------------------------------------------------------------
// Aircraft
// ---------------------------------------------------------------------------

/// ORCA/Black Eagle ammo gate for the FPS fire path.
///
/// A type with `Ammo=` above zero must have a live ammo counter: an empty
/// counter refuses the shot through the localized R-key hint, otherwise one
/// round is spent and the remaining count returned. `Ok(-1)` means the type
/// does not use the ammo gate (negative/unlimited `Ammo=`).
pub fn fps_allied_aircraft_check_and_consume_ammo(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
) -> Result<i32, &'static str> {
    let Some((category, type_name, object_ammo)) =
        sim.substrate.entities.get(id).and_then(|entity| {
            let object = sim.object_type(entity.type_ref(), rules)?;
            Some((
                entity.category(),
                sim.interner.resolve(entity.type_ref()).to_ascii_uppercase(),
                object.ammo,
            ))
        })
    else {
        return Err("当前单位已失效");
    };
    if category != EntityCategory::Aircraft && !matches!(type_name.as_str(), "ORCA" | "BEAG") {
        return Ok(-1);
    }
    if object_ammo <= 0 {
        return Ok(-1);
    }
    let Some(entity) = sim.substrate.entities.get_mut(id) else {
        return Err("当前单位已失效");
    };
    let Some(ammo) = entity.ammo_mut() else {
        return Err("弹药系统未初始化");
    };
    if ammo.current() == 0 {
        return Err("弹药已耗尽");
    }
    ammo.decrease_by(1);
    Ok(ammo.current())
}

fn aircraft_rtb(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let (unit_owner, dock_types) = match sim.substrate.entities.get(unit_id) {
        Some(e) => (
            e.owner(),
            sim.object_type(e.type_ref(), rules)
                .map(|o| o.dock.clone())
                .unwrap_or_default(),
        ),
        None => return FpsUnitActionOutcome::noop(),
    };
    let dock = sim
        .aircraft_find_docking_bay(unit_id, rules, effects)
        .or_else(|| {
            let own_pos = sim
                .substrate
                .entities
                .get(unit_id)
                .map(|e| (e.position.rx() as i32, e.position.ry() as i32))?;
            sim.substrate
                .entities
                .values()
                .filter(|b| {
                    b.category() == EntityCategory::Structure
                        && b.lifecycle.object_alive()
                        && !b.lifecycle.in_limbo()
                        && b.health.current() > 0
                        && b.owner() == unit_owner
                        && sim.object_type(b.type_ref(), rules).is_some_and(|bo| {
                            let bname = sim.interner.resolve(b.type_ref());
                            dock_types.iter().any(|d| d.eq_ignore_ascii_case(bname)) || bo.helipad
                        })
                })
                .min_by_key(|b| {
                    let dx = i32::from(b.position.rx()) - own_pos.0;
                    let dy = i32::from(b.position.ry()) - own_pos.1;
                    (dx * dx + dy * dy, b.stable_id())
                })
                .map(GameEntity::stable_id)
        });
    let Some(airfield_id) = dock else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        };
    };
    let cell = sim.aircraft_find_nearest_friendly_airfield(unit_id, rules);
    let (target_cell, target_xy) = sim
        .substrate
        .entities
        .get(airfield_id)
        .and_then(|b| {
            let object = sim.object_type(b.type_ref(), rules)?;
            let center = ground_pose::object_get_coords(b, sim.resolved_terrain.as_ref());
            let dock_cap = object.number_of_docks.max(1) as usize;
            let assigned_slot = b
                .seldom.radio_contacts
                .find_slot(unit_id)
                .or_else(|| (0..dock_cap).find(|&s| b.seldom.radio_contacts.slot(s).is_none()));
            let offset = assigned_slot
                .and_then(|slot| object.pads.get(slot))
                .map_or((0, 0, 0), |pad| pad.lepton_offset);
            let px = center.x.wrapping_add(offset.0);
            let py = center.y.wrapping_add(offset.1);
            let cell_x = (px / 256).max(0) as u16;
            let cell_y = (py / 256).max(0) as u16;
            Some(((cell_x, cell_y), [px, py]))
        })
        .unwrap_or_else(|| {
            let cx = cell.0.max(0) as u16;
            let cy = cell.1.max(0) as u16;
            (
                (cx, cy),
                [i32::from(cx) * 256 + 128, i32::from(cy) * 256 + 128],
            )
        });
    let (cur_ammo, max_ammo, cur_xy) = sim
        .substrate
        .entities
        .get(unit_id)
        .map(|e| {
            let (cur, max) = e.ammo().map_or((0, 0), |a| (a.current(), a.max()));
            let xy = ground_pose::position_world_xy(&e.position);
            (cur, max, xy)
        })
        .unwrap_or((0, 0, [0, 0]));
    if max_ammo > 0 && cur_ammo >= max_ammo {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some(format!("弹药已满（{cur_ammo}/{max_ammo}）")),
            ..FpsUnitActionOutcome::default()
        };
    }
    let dx = (target_xy[0] as f32 / 256.0) - (cur_xy[0] as f32 / 256.0);
    let dy = (target_xy[1] as f32 / 256.0) - (cur_xy[1] as f32 / 256.0);
    let dist_cells = dx.hypot(dy);
    let reload_interval_ticks = ((rules.general.reload_rate * 900.0).round() as i32).clamp(20, 600);
    sim.substrate.set_aircraft_dock(unit_id, Some(airfield_id));
    let _ = sim.assign_destination_represented(
        unit_id,
        Some(NavTargetRef::cell(target_cell.0, target_cell.1)),
        rules,
        effects,
    );
    let _ = sim.mission_queue_exact(
        unit_id,
        MissionId::from_known(MissionType::Enter),
        0,
        sim.session.binary_frame(),
        &LiveReadyInputProvider { rules },
    );
    let _ = sim
        .substrate
        .mission_commence_exact(unit_id, sim.session.binary_frame());
    let already_at_pad = dist_cells <= 0.45;
    sim.set_fps_air_landed(already_at_pad);
    sim.fps_aircraft_rtb = Some(crate::sim::world::FpsAircraftRtbState {
        aircraft_id: unit_id,
        airfield_id,
        target_cell,
        target_xy,
        reload_cooldown_ticks: reload_interval_ticks,
        reload_interval_ticks,
    });
    let message = if already_at_pad {
        format!("已在机场降落，正在冷却补弹（{cur_ammo}/{max_ammo}）")
    } else {
        format!("正在飞回机场降落补弹（当前 {cur_ammo}/{max_ammo}）")
    };
    FpsUnitActionOutcome {
        consumed: true,
        message: Some(message),
        ..FpsUnitActionOutcome::default()
    }
}

// ---------------------------------------------------------------------------
// Mirage Tank
// ---------------------------------------------------------------------------

/// Maintain the Mirage Tank's `DisguiseWhenStill=` camouflage for the FPS
/// driver: stationary and not firing acquires a `DefaultMirageDisguises`
/// tree, moving or firing clears it (the same state `UpdateDisguise7468C0`
/// writes for the RTS path).
pub fn fps_step_mirage_disguise(
    sim: &mut Simulation,
    unit_id: u64,
    is_moving: bool,
    is_firing: bool,
    rules: &RuleSet,
) {
    // Share the RTS tree pick, reveal timer and adjacent-infantry checks.
    // A second independent pick bypasses the timer and changes trees every
    // tick while the RTS pass is trying to keep the vehicle exposed.
    if let Err(cause) = sim.update_unit_disguise_with_pilot(
        unit_id, rules, Some(is_moving || is_firing),
    ) {
        log::debug!("Piloted Unit {unit_id} could not update camouflage: {cause}");
    }
}

// ---------------------------------------------------------------------------
// Robot Tank
// ---------------------------------------------------------------------------

/// Robot Tank (`ROBO`) control gate: requires enough house power and a live
/// `CAROBO`/`PowersUnit=` control centre. Robot tanks ignore mind control and
/// hover over water, so neither is a gate here.
pub fn fps_robot_tank_operational(
    sim: &Simulation,
    unit_id: u64,
    rules: &RuleSet,
) -> Result<(), &'static str> {
    let Some(entity) = sim.substrate.entities.get(unit_id) else {
        return Err("机器人坦克已失效");
    };
    if !entity_is_usable(entity) {
        return Err("机器人坦克已失效");
    }
    let Some(object) = sim.object_type(entity.type_ref(), rules) else {
        return Err("无法读取机器人坦克配置");
    };
    let owner = entity.owner();
    let type_name = sim.interner.resolve(entity.type_ref()).to_ascii_uppercase();
    let needs_center = type_name == "ROBO" || object.powered_unit;
    if !needs_center {
        return Ok(());
    }
    if sim
        .power_states()
        .get(&owner)
        .is_some_and(crate::sim::power_system::PowerState::is_low_power)
    {
        return Err("基地电力不足，机器人坦克离线");
    }
    let mut found_center = None;
    if let Some(house) = sim.houses.get(&owner) {
        for &building in house.base_projection().buildings() {
            let Some(center) = sim.substrate.entities.get(building) else {
                continue;
            };
            let Some(center_object) = sim.object_type(center.type_ref(), rules) else {
                continue;
            };
            let is_robot_center = sim
                .interner
                .resolve(center.type_ref())
                .eq_ignore_ascii_case("CAROBO")
                || center_object.powers_unit.as_deref().is_some_and(|name| {
                    sim.interner
                        .resolve(entity.type_ref())
                        .eq_ignore_ascii_case(name)
                });
            if is_robot_center {
                found_center = Some(building);
                break;
            }
        }
    }
    let Some(center) = found_center else {
        return Err("缺少机器人控制中心");
    };
    if sim.building_operational_state(center, rules) != Some(true) {
        return Err("机器人控制中心离线");
    }
    if !sim.ares_is_powered(center, rules) {
        return Err("机器人控制中心断电");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Crush
// ---------------------------------------------------------------------------

/// Whether `victim_id` resists a crush from `crusher_is_omni`.
///
/// A deployed Guardian GI carries the native deploy crush-immunity byte
/// (`DeployedCrushable=no`), so a normal `Crusher=` cannot flatten it; an
/// `OmniCrusher=` (Battle Fortress) still can unless the victim is
/// `OmniCrushResistant=`. A `Crushable=no` victim (the Brute) resists the
/// ordinary path the same way.
pub fn fps_allied_crush_resistance(
    sim: &Simulation,
    victim_id: u64,
    crusher_is_omni: bool,
    rules: &RuleSet,
) -> bool {
    let Some(victim) = sim.substrate.entities.get(victim_id) else {
        return false;
    };
    let Some(object) = sim.object_type(victim.type_ref(), rules) else {
        return false;
    };
    if crusher_is_omni {
        object.omni_crush_resistant
    } else {
        victim.native_crush_immunity() != 0 || !object.crushable
    }
}

/// Crush the enemies overlapping an FPS-driven `Crusher=`/`OmniCrusher=`
/// vehicle. Respects allies, `Crushable=`, the deployed-GGI crush byte, the
/// Brute's `Crushable=no` and Iron Curtain through the shared
/// [`select_crush_victims`](crate::sim::movement::bump_crush::select_crush_victims)
/// owner. Returns the number crushed.
pub fn fps_step_vehicle_crush(
    sim: &mut Simulation,
    vehicle_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> u32 {
    let Some((cell, layer, capability)) = sim.substrate.entities.get(vehicle_id).map(|vehicle| {
        (
            (vehicle.position.rx(), vehicle.position.ry()),
            if vehicle.on_bridge() {
                MovementLayer::Bridge
            } else {
                MovementLayer::Ground
            },
            crate::sim::movement::bump_crush::CrushCapability::new(
                vehicle.mover_facts.regular_crusher(),
                vehicle.mover_facts.omni_crusher(),
            ),
        )
    }) else {
        return 0;
    };
    if !capability.can_crush_units() {
        return 0;
    }
    let mut occupants = Vec::new();
    let mut cursor = sim
        .substrate
        .occupancy
        .get(cell.0, cell.1)
        .and_then(|list| list.first_on_layer(layer));
    while let Some(victim) = cursor {
        cursor = sim
            .substrate
            .occupancy
            .get(cell.0, cell.1)
            .and_then(|list| list.next_on_layer(layer, victim));
        if victim != vehicle_id {
            occupants.push(victim);
        }
    }
    let coord = sim
        .substrate
        .entities
        .get(vehicle_id)
        .map(|vehicle| ground_pose::position_world_coord(&vehicle.position))
        .unwrap_or(crate::sim::components::DriveCoord { x: 0, y: 0, z: 0 });
    let frame = sim.session.binary_frame();
    let mut crushed = 0u32;
    for victim in occupants {
        if fps_allied_crush_resistance(sim, victim, capability.omni_crusher, rules) {
            continue;
        }
        if !crate::sim::movement::bump_crush::crushes(
            victim,
            &sim.substrate.entities,
            vehicle_id,
            &sim.house_alliances,
            &sim.interner,
            (coord.x, coord.y),
            capability,
            frame,
        ) {
            continue;
        }
        let crusher_location =
            sim.substrate.entities.get(vehicle_id).map(|vehicle| {
                ground_pose::object_location(vehicle, sim.resolved_terrain.as_ref())
            });
        if let (Some(entity), Some(location)) =
            (sim.substrate.entities.get(victim), crusher_location)
        {
            crate::sim::movement::bump_crush::emit_crush_kill_sounds_at(
                entity,
                location,
                rules,
                &mut sim.interner,
                &mut sim.sound_events,
            );
        }
        if sim
            .substrate
            .entities
            .get(victim)
            .is_some_and(|entity| entity.category() == EntityCategory::Unit)
        {
            sim.unit_death_explosion(rules, victim, &mut Vec::new(), overlay_registry, effects);
        }
        sim.free_all_captures(victim, rules, overlay_registry, effects);
        sim.record_the_kill(
            victim,
            KillSource::Techno(Some(vehicle_id)),
            KillCallback::Terminal,
            UninitContext::new(rules).with_effects(effects),
        );
        sim.apply_lifecycle_request(
            LifecycleRequest::Uninit {
                stable_id: victim,
                reason: UninitReason::Crush,
            },
            rules,
            effects,
        );
        crushed += 1;
    }
    if crushed > 0
        && let Some(vehicle) = sim.substrate.entities.get_mut(vehicle_id)
    {
        vehicle.rocking_mut().tilt_after_unit_crush();
    }
    crushed
}

// ---------------------------------------------------------------------------
// Carrier / Destroyer spawner
// ---------------------------------------------------------------------------

/// Launch the docked spawns of a Carrier or the ASW Osprey of a Destroyer
/// through the shared `spawn_manager` owner.
///
/// Carrier: launches every docked Hornet that the pool's `SpawnTimer` and
/// reload CD allow. Destroyer: returns `None` unless the aim is underwater
/// and the target is an `Underwater=` submarine, so a surface target keeps
/// the deck cannon. The manager owns slot count, reload and rearm timing.
pub fn fps_carrier_or_dest_sync_spawns(
    sim: &mut Simulation,
    ship_id: u64,
    target_id: Option<u64>,
    aim_cell: Option<(u16, u16)>,
    aim_underwater: bool,
    force_fire: bool,
    rules: &RuleSet,
    effects: &mut FrameEffects<'_>,
) -> Option<FpsUnitActionOutcome> {
    let (type_name, has_manager) = sim.substrate.entities.get(ship_id).map(|ship| {
        (
            sim.interner.resolve(ship.type_ref()).to_ascii_uppercase(),
            ship.spawn_manager.is_some(),
        )
    })?;
    let carrier = type_name == "CARRIER";
    let destroyer = type_name == "DEST";
    if !carrier && !destroyer {
        return None;
    }
    if !has_manager {
        return None;
    }
    if destroyer {
        if !aim_underwater {
            return None;
        }
        let underwater = target_id
            .and_then(|target| sim.substrate.entities.get(target))
            .and_then(|target| {
                let object = sim.object_type(target.type_ref(), rules)?;
                let tname = sim.interner.resolve(target.type_ref());
                Some(
                    object.underwater
                        || tname.eq_ignore_ascii_case("SUB")
                        || tname.eq_ignore_ascii_case("BSUB")
                        || tname.eq_ignore_ascii_case("SQD"),
                )
            })
            .unwrap_or(false);
        if !underwater {
            return None;
        }
    }
    let target = target_id
        .map(TargetKind::Entity)
        .or_else(|| aim_cell.map(|(rx, ry)| TargetKind::Cell(rx, ry)));
    if target.is_none() && !force_fire {
        // Clicking empty water/air is not an error worth a HUD line; just
        // swallow the trigger.
        return Some(FpsUnitActionOutcome {
            consumed: true,
            message: None,
            ..FpsUnitActionOutcome::default()
        });
    }
    crate::sim::spawn_manager::commit_spawn_manager_pool(sim, ship_id, rules, effects);
    let (before, prev_mode, timer_expired) = sim
        .substrate
        .entities
        .get(ship_id)
        .and_then(|ship| ship.spawn_manager.as_ref())
        .map_or(
            (0, crate::sim::spawn_manager::SpawnManagerMode::Idle, false),
            |m| {
                (
                    m.count_docked_spawns(),
                    m.mode(),
                    m.spawn_timer().expired(sim.session.binary_frame() as i32),
                )
            },
        );
    let frame = sim.session.binary_frame() as i32;
    if let Some(manager) = sim
        .substrate
        .entities
        .get_mut(ship_id)
        .and_then(|ship| ship.spawn_manager.as_mut())
    {
        manager.set_target(target);
        if before > 0 && timer_expired {
            manager.trigger_ai_now(frame);
        }
    }
    if before > 0 {
        crate::sim::spawn_manager::spawn_manager_ai(
            sim,
            rules,
            ship_id,
            effects,
        );
        if prev_mode == crate::sim::spawn_manager::SpawnManagerMode::Idle && timer_expired {
            if let Some(manager) = sim
                .substrate
                .entities
                .get_mut(ship_id)
                .and_then(|ship| ship.spawn_manager.as_mut())
            {
                manager.trigger_ai_now(frame);
            }
            crate::sim::spawn_manager::spawn_manager_ai(
                sim,
                rules,
                ship_id,
                effects,
            );
        }
    }
    let after = sim
        .substrate
        .entities
        .get(ship_id)
        .and_then(|ship| ship.spawn_manager.as_ref())
        .map_or(0, |manager| manager.count_docked_spawns());
    let launched = before.saturating_sub(after);
    let message = if launched > 0 {
        if destroyer {
            format!("已起飞反潜机（{launched}）")
        } else {
            format!("已起飞舰载机（{launched}）")
        }
    } else {
        // Rearming: stay quiet instead of narrating the reload timer.
        String::new()
    };
    // The Hornets / ASW Ospreys are real aircraft entities in the world, so
    // no straight-line tracer is queued across the map.
    Some(FpsUnitActionOutcome {
        consumed: launched > 0,
        message: (!message.is_empty()).then_some(message),
        tracer: None,
        new_attached_id: None,
        target_damage: None,
    })
}

// ---------------------------------------------------------------------------
// MCV deploy / pack
// ---------------------------------------------------------------------------

/// `G` deploy/pack bridge for an Allied MCV (`AMCV`) or its Construction
/// Yard. Returns the successor id when the conversion is already visible;
/// the mission-driven deploy itself is asynchronous, so `None` is normal on
/// the deploy frame.
pub fn fps_allied_mcv_toggle_deploy(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some((category, object_undeploys_into, cell, is_mcv)) =
        sim.substrate.entities.get(unit_id).and_then(|entity| {
            let object = sim.object_type(entity.type_ref(), rules)?;
            Some((
                entity.category(),
                object.undeploys_into.clone(),
                (entity.position.rx(), entity.position.ry()),
                crate::sim::mcv_deploy::is_mcv(sim, entity, rules),
            ))
        })
    else {
        return FpsUnitActionOutcome::noop();
    };

    if category == EntityCategory::Unit && is_mcv {
        if !crate::sim::deploy::issue_order(sim, unit_id, rules, effects) {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("当前地形或状态无法展开基地车".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        let _ = sim
            .substrate
            .mission_commence_exact(unit_id, sim.session.binary_frame());
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("基地车展开中".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }

    if category == EntityCategory::Structure {
        let Some(target_name) = object_undeploys_into else {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("该建筑无法收起".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        };
        if !sim.undeploy_building(unit_id, false, rules, overlay_registry, effects) {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("当前建筑无法收起".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        let successor = find_successor_near(sim, unit_id, &target_name, cell, 8);
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some(if successor.is_some() {
                "已收起基地".to_string()
            } else {
                "已下达收起命令".to_string()
            }),
            new_attached_id: successor,
            ..FpsUnitActionOutcome::default()
        };
    }

    FpsUnitActionOutcome::noop()
}

fn find_successor_near(
    sim: &Simulation,
    source_id: u64,
    target_type: &str,
    cell: (u16, u16),
    radius: i32,
) -> Option<u64> {
    sim.substrate
        .entities
        .values()
        .filter(|candidate| candidate.stable_id() != source_id)
        .filter(|candidate| entity_is_usable(candidate))
        .find(|candidate| {
            sim.interner
                .resolve(candidate.type_ref())
                .eq_ignore_ascii_case(target_type)
                && (i32::from(candidate.position.rx()) - i32::from(cell.0)).abs() <= radius
                && (i32::from(candidate.position.ry()) - i32::from(cell.1)).abs() <= radius
        })
        .map(GameEntity::stable_id)
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn entity_is_usable(entity: &GameEntity) -> bool {
    entity.lifecycle.object_alive()
        && !entity.lifecycle.in_limbo()
        && entity.health.current() > 0
        && !entity.death.is_dying()
}

fn resolve_target(
    sim: &Simulation,
    target_id: Option<u64>,
    aim_cell: Option<(u16, u16)>,
) -> Option<u64> {
    target_id.or_else(|| {
        let (rx, ry) = aim_cell?;
        sim.substrate
            .occupancy
            .first_building_on_layer(rx, ry, MovementLayer::Ground)
    })
}

/// Compute the squared horizontal distance in leptons between entity `a` and
/// entity `b`, measuring against the nearest edge of any `Structure`
/// `Foundation=WxH` rectangle so large buildings are equally reachable from
/// every side.
pub(crate) fn footprint_distance_sq_leptons(
    sim: &Simulation,
    rules: &RuleSet,
    a: u64,
    b: u64,
) -> Option<i64> {
    let (a, b) = sim
        .substrate
        .entities
        .get(a)
        .zip(sim.substrate.entities.get(b))?;
    let a_pos = ground_pose::position_world_coord(&a.position);
    let b_pos = ground_pose::position_world_coord(&b.position);

    let (ax, ay) = if b.category() == EntityCategory::Structure {
        (i64::from(a_pos.x), i64::from(a_pos.y))
    } else if a.category() == EntityCategory::Structure {
        let (fw, fh) = sim
            .object_type(a.type_ref(), rules)
            .map_or((1, 1), |o| o.foundation.dimensions());
        let min_x = i64::from(a.position.rx()) * 256;
        let min_y = i64::from(a.position.ry()) * 256;
        let max_x = i64::from(a.position.rx().saturating_add(fw.max(1))) * 256;
        let max_y = i64::from(a.position.ry().saturating_add(fh.max(1))) * 256;
        let clamped_x = min_x.max(max_x.min(i64::from(b_pos.x)));
        let clamped_y = min_y.max(max_y.min(i64::from(b_pos.y)));
        let dx = i64::from(b_pos.x) - clamped_x;
        let dy = i64::from(b_pos.y) - clamped_y;
        return Some(dx * dx + dy * dy);
    } else {
        let dx = i64::from(a_pos.x) - i64::from(b_pos.x);
        let dy = i64::from(a_pos.y) - i64::from(b_pos.y);
        return Some(dx * dx + dy * dy);
    };

    let (fw, fh) = sim
        .object_type(b.type_ref(), rules)
        .map_or((1, 1), |o| o.foundation.dimensions());
    let min_x = i64::from(b.position.rx()) * 256;
    let min_y = i64::from(b.position.ry()) * 256;
    let max_x = i64::from(b.position.rx().saturating_add(fw.max(1))) * 256;
    let max_y = i64::from(b.position.ry().saturating_add(fh.max(1))) * 256;
    let clamped_x = ax.clamp(min_x, max_x);
    let clamped_y = ay.clamp(min_y, max_y);
    let dx = ax - clamped_x;
    let dy = ay - clamped_y;
    Some(dx * dx + dy * dy)
}

fn within_reach(sim: &Simulation, rules: &RuleSet, a: u64, b: u64, reach_sq: i64) -> bool {
    footprint_distance_sq_leptons(sim, rules, a, b).is_some_and(|dist_sq| dist_sq <= reach_sq)
}

/// If `attacker` is `TANY` or `E7` aiming at a non-allied live `Unit` within
/// close C4 reach (`<= 2.5` cells), detonate it with C4 immediately.
#[allow(dead_code)]
pub(crate) fn fps_tanya_c4_unit_if_close(
    sim: &mut Simulation,
    attacker_id: u64,
    target_id: u64,
    force_fire: bool,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) -> Option<FpsUnitActionOutcome> {
    let (
        attacker_type,
        attacker_owner,
        target_owner,
        target_category,
        target_strength,
        target_naval,
    ) = {
        let attacker = sim.substrate.entities.get(attacker_id)?;
        if !entity_is_usable(attacker) {
            return None;
        }
        let target = sim.substrate.entities.get(target_id)?;
        if !entity_is_usable(target) {
            return None;
        }
        let obj = sim.object_type(target.type_ref(), rules)?;
        (
            sim.interner
                .resolve(attacker.type_ref())
                .to_ascii_uppercase(),
            attacker.owner(),
            target.owner(),
            target.category(),
            obj.strength,
            obj.naval,
        )
    };
    if !matches!(attacker_type.as_str(), "TANY" | "E7") || target_category != EntityCategory::Unit {
        return None;
    }
    if !force_fire
        && crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim.house_alliances),
            &sim.interner,
            attacker_owner,
            target_owner,
        )
    {
        return None;
    }
    if !within_reach(sim, rules, attacker_id, target_id, REACH_2_5_CELLS_SQ) {
        return None;
    }
    let strength = target_strength.max(1);
    let tracer = entity_tracer(sim, attacker_id, target_id);
    apply_c4_damage(
        sim,
        attacker_id,
        target_id,
        strength,
        rules,
        overlay_registry,
        effects,
    );
    Some(FpsUnitActionOutcome {
        consumed: true,
        message: Some(if target_naval {
            "已炸毁敌方舰船".to_string()
        } else {
            "已用 C4 炸毁敌方坦克/载具".to_string()
        }),
        tracer,
        new_attached_id: None,
        target_damage: Some((target_id, strength, true)),
    })
}

fn consume_entity(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) {
    sim.dispatch_object_tag_event(
        id,
        48,
        Some(id),
        None,
        UninitContext::new(rules).with_effects(effects),
    );
    sim.uninit_with_context(id, UninitContext::new(rules).with_effects(effects));
}

fn apply_c4_damage(
    sim: &mut Simulation,
    attacker: u64,
    target: u64,
    damage: i32,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: &mut FrameEffects<'_>,
) {
    if damage <= 0 {
        return;
    }
    let warhead = sim.interner.intern(&rules.bridge_warheads.c4_name);
    let event = EntityDamageEvent::direct_receiver(
        target,
        damage,
        0,
        attacker.max(RAD_NO_ATTACKER),
        None,
        warhead,
        ReceiverCallFlags {
            ignore_defenses: true,
            arg6: false,
        },
    );
    sim.commit_direct_damage_receiver(rules, overlay_registry, event, effects);
}

pub(crate) fn nearest_foundation_cell(
    sim: &Simulation,
    rules: &RuleSet,
    unit_id: u64,
    building_id: u64,
) -> Option<(u16, u16)> {
    let unit = sim.substrate.entities.get(unit_id)?;
    let building = sim.substrate.entities.get(building_id)?;
    let object = sim.object_type(building.type_ref(), rules)?;
    let (width, height) = object.foundation.dimensions();
    let origin = (building.position.rx(), building.position.ry());
    let from = (unit.position.rx(), unit.position.ry());
    let mut best: Option<(i64, u16, u16)> = None;
    for dy in 0..height.max(1) {
        for dx in 0..width.max(1) {
            let Some(x) = origin.0.checked_add(dx) else {
                continue;
            };
            let Some(y) = origin.1.checked_add(dy) else {
                continue;
            };
            let ddx = i64::from(x) - i64::from(from.0);
            let ddy = i64::from(y) - i64::from(from.1);
            let distance = ddx * ddx + ddy * ddy;
            if best.is_none_or(|(best_distance, _, _)| distance < best_distance) {
                best = Some((distance, x, y));
            }
        }
    }
    best.map(|(_, x, y)| (x, y))
}

pub(crate) fn move_to_cell(sim: &mut Simulation, unit_id: u64, cell: (u16, u16)) {
    let Some(old) = sim
        .substrate
        .entities
        .get(unit_id)
        .map(|entity| (entity.position.rx(), entity.position.ry()))
    else {
        return;
    };
    if let Some(entity) = sim.substrate.entities.get_mut(unit_id) {
        entity
            .position
            .put_world_xy([i32::from(cell.0) * 256 + 128, i32::from(cell.1) * 256 + 128]);
    }
    // Keep the cell lists consistent: the FPS direct-position owner is the
    // same helper the walk/takeoff/teleport code uses.
    sim.sync_fps_entity_occupancy(unit_id, old.0, old.1);
}

fn entity_world(sim: &Simulation, id: u64) -> [f32; 3] {
    sim.substrate
        .entities
        .get(id)
        .map(|entity| {
            let coordinate = ground_pose::position_world_coord(&entity.position);
            [
                coordinate.x as f32 / 256.0,
                coordinate.z as f32 / 256.0 + 0.5,
                coordinate.y as f32 / 256.0,
            ]
        })
        .unwrap_or([0.0, 0.0, 0.0])
}

fn cell_world(rx: u16, ry: u16, height: f32) -> [f32; 3] {
    [f32::from(rx) + 0.5, height, f32::from(ry) + 0.5]
}

fn entity_tracer(
    sim: &Simulation,
    from: u64,
    to: u64,
) -> Option<([f32; 3], [f32; 3], [f32; 3], bool)> {
    if sim.substrate.entities.get(from).is_none() || sim.substrate.entities.get(to).is_none() {
        return None;
    }
    Some((
        entity_world(sim, from),
        entity_world(sim, to),
        TRACER_COLOUR,
        true,
    ))
}

/// Small category helper kept local so the dispatch reads naturally.
trait EntityCategoryExt {
    fn is_foot_or_air(self) -> bool;
}

impl EntityCategoryExt for EntityCategory {
    fn is_foot_or_air(self) -> bool {
        matches!(
            self,
            EntityCategory::Infantry | EntityCategory::Unit | EntityCategory::Aircraft
        )
    }
}

#[cfg(all(test, tests_sim_world_c_o))]
mod tests {
    use super::*;
    use crate::sim::house_state::HouseState;
    use crate::sim::miner::CargoBale;

    const ALLIED_FPS_RULES: &str = r#"
[General]
DefaultMirageDisguises=TREE01,TREE02
SpyMoneyStealPercent=0.5
EngineerCaptureLevel=0.5
[CombatDamage]
C4Warhead=Super
[Tiberiums]
0=Riparius
[Riparius]
Image=1
Value=25
[InfantryTypes]
0=ENGI
1=SPY
2=SEAL
3=TANY
4=GI
5=GGI
[VehicleTypes]
0=FV
1=LCRF
2=CMIN
3=MTNK
4=ROBO
5=SUB
6=DLPH
7=SQD
8=DEST
9=CARRIER
10=AMCV
11=MGTK
12=BFRT
[AircraftTypes]
0=ORCA
1=HORNET
2=ASW
[BuildingTypes]
0=GAPOWR
1=GAREFN
2=GAAIRC
3=CAROBO
4=GAPILE
5=CAOILD
6=GACNST
[ENGI]
Strength=75
Armor=none
Speed=4
Engineer=yes
IFVMode=5
[SPY]
Strength=100
Armor=none
Speed=4
Agent=yes
Infiltrate=yes
[SEAL]
Strength=125
Armor=none
Speed=4
C4=yes
Size=1
[TANY]
Strength=200
Armor=none
Speed=4
C4=yes
Size=1
[GI]
Strength=125
Armor=none
Speed=4
Primary=M60
Occupier=yes
Size=1
[GGI]
Strength=120
Armor=none
Speed=4
DeployedCrushable=no
Primary=M60
Size=1
[FV]
Strength=200
Armor=light
Speed=6
Passengers=1
SizeLimit=1
Gunner=yes
[BFRT]
Strength=600
Speed=4
Passengers=5
SizeLimit=2
OpenTopped=yes
[LCRF]
Strength=400
Armor=light
Speed=5
Passengers=5
SizeLimit=1
[CMIN]
Strength=1000
Armor=heavy
Speed=4
Harvester=yes
Teleporter=yes
Storage=20
Dock=GAREFN
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
[MTNK]
Strength=300
Armor=heavy
Speed=6
Crusher=yes
[ROBO]
Strength=300
Armor=heavy
Speed=6
PoweredUnit=yes
[SUB]
Strength=200
Armor=heavy
Speed=4
Naval=yes
Underwater=yes
Parasiteable=yes
[DLPH]
Strength=150
Armor=none
Speed=8
Naval=yes
Primary=Sonic
[SQD]
Strength=1000
Armor=heavy
Speed=3
Primary=Squid
[DEST]
Strength=600
Armor=heavy
Speed=4
Naval=yes
Parasiteable=yes
Primary=155mm
Secondary=ASWLauncher
Spawns=ASW
SpawnsNumber=1
[CARRIER]
Strength=800
Armor=heavy
Speed=4
Naval=yes
Primary=HornetLauncher
Spawns=HORNET
SpawnsNumber=2
[AMCV]
Strength=1000
Armor=heavy
Speed=4
DeploysInto=GACNST
[MGTK]
Strength=200
Armor=light
Speed=6
CanDisguise=yes
DisguiseWhenStill=yes
Primary=M60
[ORCA]
Strength=200
Armor=light
Speed=10
Ammo=2
InitialAmmo=2
Dock=GAAIRC
[HORNET]
Strength=100
Armor=light
Speed=12
Ammo=2
Locomotor={4A582746-9839-11d1-B709-00A024DDAFD1}
[ASW]
Strength=80
Armor=light
Speed=10
Ammo=1
Locomotor={4A582746-9839-11d1-B709-00A024DDAFD1}
[GAPOWR]
Strength=750
Armor=wood
Foundation=2x2
Repairable=yes
CanC4=yes
Power=200
[GAREFN]
Strength=1000
Armor=wood
Foundation=3x2
Storage=2000
Spyable=yes
Refinery=yes
DockUnload=yes
QueueingCell=-1,-1
[GAAIRC]
Strength=1000
Armor=wood
Foundation=2x2
Helipad=yes
Dock=ORCA
[CAROBO]
Strength=600
Armor=wood
Foundation=2x2
PowersUnit=ROBO
[GAPILE]
Strength=1000
Armor=wood
Foundation=2x2
CanBeOccupied=yes
MaxNumberOccupants=5
[CAOILD]
Strength=1000
Armor=wood
Foundation=2x2
Capturable=yes
Repairable=yes
[GACNST]
Strength=1500
Armor=heavy
Foundation=3x3
UndeploysInto=AMCV
[Projectiles]
0=Invisible
[Invisible]
Inviso=yes
[Warheads]
0=SA
1=Super
2=SquidWH
[SA]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[Super]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[SquidWH]
Parasite=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[M60]
Damage=15
ROF=20
Range=5
Projectile=Invisible
Warhead=SA
[Sonic]
Damage=4
AmbientDamage=10
IsSonic=yes
ROF=60
Range=6
Projectile=Invisible
Warhead=SA
[Squid]
Damage=10
ROF=60
Range=3
Projectile=Invisible
Warhead=SquidWH
[HornetLauncher]
Damage=1
ROF=10
Range=25
Spawner=yes
Projectile=Invisible
Warhead=SA
[155mm]
Damage=60
ROF=50
Range=8
Projectile=Invisible
Warhead=SA
[ASWLauncher]
Damage=1
ROF=10
Range=25
Spawner=yes
Projectile=Invisible
Warhead=SA
"#;

    fn scene() -> (Simulation, RuleSet, OverlayTypeRegistry) {
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(ALLIED_FPS_RULES);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let russians = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(russians, 0, None, false, 10_000, 10));
        sim.session.set_current_house_for_test(Some(americans));
        (sim, rules, registry)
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

    fn set_health(sim: &mut Simulation, id: u64, health: i32) {
        sim.substrate
            .entities
            .get_mut(id)
            .expect("live entity")
            .health
            .set_for_test(health);
    }

    fn is_consumed(sim: &Simulation, id: u64) -> bool {
        sim.substrate.entities.get(id).is_none_or(|entity| {
            !entity.is_object_alive() || entity.in_limbo() || entity.health.current() <= 0
        })
    }

    fn add_bale(sim: &mut Simulation, id: u64, bales: usize) {
        let miner = sim
            .substrate
            .entities
            .get_mut(id)
            .and_then(|entity| entity.miner.as_deref_mut())
            .expect("miner component");
        miner.set_cargo_for_test(
            (0..bales)
                .map(|_| CargoBale {
                    tiberium_type: crate::rules::tiberium_type::TiberiumTypeId(0),
                    resource_type: crate::sim::miner::ResourceType::Ore,
                    value: 25,
                })
                .collect(),
        );
    }

    #[test]
    fn engineer_repairs_an_allied_building_and_is_consumed() {
        let (mut sim, rules, registry) = scene();
        let engineer = spawn(&mut sim, &rules, "ENGI", "Americans", 10, 10);
        let power = spawn(&mut sim, &rules, "GAPOWR", "Americans", 11, 10);
        set_health(&mut sim, power, 100);
        let outcome = fps_allied_interact_f(
            &mut sim,
            engineer,
            Some(power),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert_eq!(
            sim.substrate.entities.get(power).unwrap().health.current(),
            750
        );
        assert!(is_consumed(&sim, engineer));
    }

    #[test]
    fn engineer_captures_an_enemy_capturable_building() {
        let (mut sim, rules, registry) = scene();
        let engineer = spawn(&mut sim, &rules, "ENGI", "Americans", 10, 10);
        let oil = spawn(&mut sim, &rules, "CAOILD", "Russians", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            engineer,
            Some(oil),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        let american = sim.interner.intern("Americans");
        assert_eq!(
            sim.substrate.entities.get(oil).unwrap().owner(),
            american,
            "the engineer takes the derrick"
        );
        assert!(is_consumed(&sim, engineer));
    }

    #[test]
    fn engineer_boards_an_ifv_and_selects_the_repair_gunner() {
        let (mut sim, rules, registry) = scene();
        let engineer = spawn(&mut sim, &rules, "ENGI", "Americans", 10, 10);
        let ifv = spawn(&mut sim, &rules, "FV", "Americans", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            engineer,
            Some(ifv),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        let transport = sim.substrate.entities.get(ifv).unwrap();
        assert_eq!(
            transport
                .passenger_role()
                .cargo()
                .map_or(0, |cargo| cargo.count()),
            1
        );
        assert_eq!(transport.current_weapon_number(), 5);
        assert!(is_consumed(&sim, engineer));
    }

    #[test]
    fn spy_infiltrates_a_refinery_and_is_consumed() {
        let (mut sim, rules, registry) = scene();
        let spy = spawn(&mut sim, &rules, "SPY", "Americans", 10, 10);
        let refinery = spawn(&mut sim, &rules, "GAREFN", "Russians", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            spy,
            Some(refinery),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert!(is_consumed(&sim, spy), "a spy is spent on infiltration");
    }

    #[test]
    fn spy_can_copy_friendly_infantry_without_entering_a_friendly_building() {
        let (mut sim, rules, registry) = scene();
        let spy = spawn(&mut sim, &rules, "SPY", "Americans", 10, 10);
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 12, 10);
        let response = sim.fps_handle_interact_f(spy, Some(gi), None, false, &rules,
            Some(&registry), &mut FrameEffects::default());
        assert!(response.consumed && response.tracer.is_none());
        let mask = sim.substrate.entities.get(spy).unwrap().seldom.disguise.as_ref().unwrap();
        assert_eq!(mask.type_id(), Some(sim.substrate.entities.get(gi).unwrap().type_ref()));
        assert_eq!(mask.house(), Some(sim.substrate.entities.get(gi).unwrap().owner()));
        let refinery = spawn(&mut sim, &rules, "GAREFN", "Americans", 11, 12);
        sim.fps_handle_interact_f(spy, Some(refinery), None, false, &rules, Some(&registry),
            &mut FrameEffects::default());
        assert!(!is_consumed(&sim, spy));
    }

    #[test]
    fn spy_copies_distant_infantry_but_cannot_infiltrate_at_that_distance() {
        let (mut sim, rules, registry) = scene();
        let spy = spawn(&mut sim, &rules, "SPY", "Americans", 10, 10);
        let foe = spawn(&mut sim, &rules, "GI", "Russians", 24, 19);
        let refinery = spawn(&mut sim, &rules, "GAREFN", "Russians", 22, 22);
        let act = |sim: &mut Simulation, tid| {
            sim.fps_handle_interact_f(
                spy, Some(tid), None, false, &rules, Some(&registry), &mut FrameEffects::default(),
            )
        };
        assert!(act(&mut sim, foe).consumed);
        let mask = sim.entities().get(spy).unwrap().seldom.disguise.as_ref().unwrap();
        assert_eq!(mask.type_id(), Some(sim.entities().get(foe).unwrap().type_ref()));
        assert_eq!(mask.house(), Some(sim.entities().get(foe).unwrap().owner()));
        assert!(act(&mut sim, refinery).consumed);
        assert!(!is_consumed(&sim, spy));
    }

    #[test]
    fn spy_takes_an_enemy_infantrymans_disguise() {
        let (mut sim, rules, registry) = scene();
        let spy = spawn(&mut sim, &rules, "SPY", "Americans", 10, 10);
        let foe = spawn(&mut sim, &rules, "GI", "Russians", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            spy,
            Some(foe),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert!(outcome.tracer.is_none());
        sim.set_fps_controlled_entity(Some(spy));
        sim.set_fps_direct_move(Some((0.12, 0.0, 0)));
        sim.set_fps_direct_move(None);
        let russian = sim.interner.intern("Russians");
        let spy = sim.substrate.entities.get(spy).expect("spy survives");
        assert!(
            spy.seldom.disguise
                .as_ref()
                .is_some_and(|disguise| disguise.is_disguised()),
            "the spy wears the target's look"
        );
        assert_eq!(
            spy.seldom.disguise.as_ref().and_then(|disguise| disguise.house()),
            Some(russian)
        );
    }

    #[test]
    fn seal_plants_c4_on_a_can_c4_building() {
        let (mut sim, rules, registry) = scene();
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 10, 10);
        let power = spawn(&mut sim, &rules, "GAPOWR", "Russians", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            seal,
            Some(power),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert!(
            sim.substrate
                .entities
                .get(power)
                .unwrap()
                .building
                .pending_c4_detonation
                .pending()
                .is_some(),
            "the charge is ticking"
        );
    }

    #[test]
    fn tanya_destroys_an_enemy_naval_vessel_at_close_range() {
        let (mut sim, rules, registry) = scene();
        let tanya = spawn(&mut sim, &rules, "TANY", "Americans", 10, 10);
        let sub = spawn(&mut sim, &rules, "SUB", "Russians", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            tanya,
            Some(sub),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert_eq!(outcome.target_damage.map(|hit| hit.0), Some(sub));
        assert!(is_consumed(&sim, sub), "the vessel is scuttled");
    }

    #[test]
    fn gi_enters_a_can_be_occupied_building() {
        let (mut sim, rules, registry) = scene();
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 10, 10);
        let bunker = spawn(&mut sim, &rules, "GAPILE", "Americans", 11, 10);
        let outcome = fps_allied_interact_f(
            &mut sim,
            gi,
            Some(bunker),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert_eq!(
            sim.substrate
                .entities
                .get(bunker)
                .unwrap()
                .passenger_role()
                .occupants()
                .count(),
            1
        );
        assert!(is_consumed(&sim, gi));
    }

    #[test]
    fn transport_f_keeps_the_first_four_when_a_fifth_is_far_or_the_hold_is_full() {
        for kind in ["BFRT", "LCRF"] {
            let (mut sim, rules, registry) = scene();
            let carrier = spawn(&mut sim, &rules, kind, "Americans", 10, 10);
            sim.set_fps_controlled_entity(Some(carrier));
            let load = |sim: &mut Simulation, target| {
                let out = sim.fps_handle_interact_f(
                    carrier, target, None, false, &rules, Some(&registry),
                    &mut FrameEffects::default(),
                );
                assert!(out.consumed && out.new_attached_id.is_none(), "{kind}: {out:?}");
            };
            let cargo = |sim: &Simulation| {
                sim.substrate.entities.get(carrier).unwrap()
                    .passenger_role().cargo().unwrap().passengers().to_vec()
            };
            for x in 9..13 {
                let pax = spawn(&mut sim, &rules, "GI", "Americans", x, 11);
                load(&mut sim, Some(pax));
            }
            let four = cargo(&sim);
            assert_eq!(four.len(), 4);
            let fifth = spawn(&mut sim, &rules, "GI", "Americans", 20, 10);
            load(&mut sim, Some(fifth));
            load(&mut sim, None);
            assert_eq!(cargo(&sim), four, "{kind}");
            move_to_cell(&mut sim, fifth, (11, 10));
            load(&mut sim, Some(fifth));
            let five = cargo(&sim);
            assert_eq!(five.len(), 5);
            let extra = spawn(&mut sim, &rules, "GI", "Americans", 9, 10);
            load(&mut sim, Some(extra));
            load(&mut sim, None);
            assert_eq!(cargo(&sim), five, "{kind}");
            assert!(!is_consumed(&sim, extra));
            assert_eq!(sim.toggle_fps_deploy(&rules, Some(&registry)), Ok(true));
            assert!(cargo(&sim).is_empty());
        }
    }

    #[test]
    fn transport_loads_a_nearby_infantryman_and_r_unloads_it() {
        let (mut sim, rules, registry) = scene();
        let ifv = spawn(&mut sim, &rules, "FV", "Americans", 10, 10);
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 10, 11);
        let loaded = fps_allied_interact_f(
            &mut sim,
            ifv,
            Some(gi),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(loaded.consumed, "{loaded:?}");
        assert_eq!(
            sim.substrate
                .entities
                .get(ifv)
                .unwrap()
                .passenger_role()
                .cargo()
                .map_or(0, |cargo| cargo.count()),
            1
        );
        assert!(is_consumed(&sim, gi));
        let unloaded = fps_allied_special_r(
            &mut sim,
            ifv,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(unloaded.consumed, "{unloaded:?}");
        assert_eq!(
            sim.substrate
                .entities
                .get(ifv)
                .unwrap()
                .passenger_role()
                .cargo()
                .map_or(0, |cargo| cargo.count()),
            0
        );
        assert!(
            sim.substrate
                .entities
                .get(gi)
                .is_some_and(|entity| entity.is_object_alive() && !entity.in_limbo()),
            "the passenger is placed back on the map"
        );
    }

    #[test]
    fn chrono_miner_r_returns_even_when_not_full_and_pays_credits() {
        let (mut sim, rules, registry) = scene();
        let miner = spawn(&mut sim, &rules, "CMIN", "Americans", 10, 10);
        let _refinery = spawn(&mut sim, &rules, "GAREFN", "Americans", 14, 10);
        add_bale(&mut sim, miner, 3);
        let american = sim.interner.intern("Americans");
        let before = crate::sim::credit_income::available_money(&sim.houses, american);
        let outcome = fps_allied_special_r(
            &mut sim,
            miner,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert_eq!(
            sim.substrate
                .entities
                .get(miner)
                .and_then(|entity| entity.miner.as_deref())
                .map_or(0, |miner| miner.cargo().len()),
            0,
            "the hold is emptied"
        );
        assert!(
            crate::sim::credit_income::available_money(&sim.houses, american) > before,
            "the returned ore is paid"
        );
    }

    #[test]
    fn harvest_step_refuses_a_non_tiberium_cell() {
        let (mut sim, rules, registry) = scene();
        let miner = spawn(&mut sim, &rules, "CMIN", "Americans", 10, 10);
        assert!(!fps_harvest_ore_step(
            &mut sim,
            miner,
            &rules,
            Some(&registry)
        ));
    }

    #[test]
    fn aircraft_ammo_gate_consumes_rounds_and_refuses_empty() {
        let (mut sim, rules, _registry) = scene();
        let orca = spawn(&mut sim, &rules, "ORCA", "Americans", 10, 10);
        assert_eq!(
            fps_allied_aircraft_check_and_consume_ammo(&mut sim, orca, &rules),
            Ok(1)
        );
        assert_eq!(
            fps_allied_aircraft_check_and_consume_ammo(&mut sim, orca, &rules),
            Ok(0)
        );
        assert_eq!(
            fps_allied_aircraft_check_and_consume_ammo(&mut sim, orca, &rules),
            Err("弹药已耗尽")
        );
    }

    #[test]
    fn mirage_disguise_tracks_stationary_and_moving_states() {
        let (mut sim, rules, _registry) = scene();
        let mirage = spawn(&mut sim, &rules, "MGTK", "Americans", 10, 10);
        fps_step_mirage_disguise(&mut sim, mirage, false, false, &rules);
        assert!(
            sim.substrate
                .entities
                .get(mirage)
                .unwrap()
                .seldom.disguise
                .as_ref()
                .is_some_and(|disguise| disguise.is_disguised())
        );
        fps_step_mirage_disguise(&mut sim, mirage, true, false, &rules);
        assert!(
            !sim.substrate
                .entities
                .get(mirage)
                .unwrap()
                .seldom.disguise
                .as_ref()
                .is_some_and(|disguise| disguise.is_disguised())
        );
    }

    #[test]
    fn robot_tank_needs_a_control_centre() {
        let (mut sim, rules, _registry) = scene();
        let robot = spawn(&mut sim, &rules, "ROBO", "Americans", 10, 10);
        assert!(
            fps_robot_tank_operational(&sim, robot, &rules).is_err(),
            "a Robot Tank without a control centre is offline"
        );
        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 12, 10);
        assert_eq!(fps_robot_tank_operational(&sim, tank, &rules), Ok(()));
    }

    #[test]
    fn crush_resistance_holds_for_deployed_ggi_against_normal_crushers() {
        let (mut sim, rules, _registry) = scene();
        let ggi = spawn(&mut sim, &rules, "GGI", "Americans", 10, 10);
        sim.substrate
            .entities
            .get_mut(ggi)
            .unwrap()
            .set_infantry_deploy_crush_immunity(1);
        assert!(fps_allied_crush_resistance(&sim, ggi, false, &rules));
        assert!(!fps_allied_crush_resistance(&sim, ggi, true, &rules));
    }

    #[test]
    fn fps_crushing_kills_plain_infantry_but_not_a_deployed_ggi() {
        let (mut sim, rules, registry) = scene();
        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 10, 10);
        let gi = spawn(&mut sim, &rules, "GI", "Russians", 11, 10);
        move_to_cell(&mut sim, tank, (11, 10));
        assert_eq!(
            fps_step_vehicle_crush(
                &mut sim,
                tank,
                &rules,
                Some(&registry),
                &mut FrameEffects::default()
            ),
            1
        );
        assert!(is_consumed(&sim, gi));

        let shielded_tank = spawn(&mut sim, &rules, "MTNK", "Americans", 12, 12);
        let ggi = spawn(&mut sim, &rules, "GGI", "Russians", 13, 12);
        sim.substrate
            .entities
            .get_mut(ggi)
            .unwrap()
            .set_infantry_deploy_crush_immunity(1);
        move_to_cell(&mut sim, shielded_tank, (13, 12));
        assert_eq!(
            fps_step_vehicle_crush(
                &mut sim,
                shielded_tank,
                &rules,
                Some(&registry),
                &mut FrameEffects::default()
            ),
            0
        );
        assert!(!is_consumed(&sim, ggi));
    }

    #[test]
    fn destroyer_uses_asw_spawns_only_against_underwater_targets() {
        let (mut sim, rules, _registry) = scene();
        let destroyer = spawn(&mut sim, &rules, "DEST", "Americans", 10, 10);
        let sub = spawn(&mut sim, &rules, "SUB", "Russians", 12, 10);
        for _ in 0..30 {
            let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        assert!(
            fps_carrier_or_dest_sync_spawns(
                &mut sim,
                destroyer,
                Some(sub),
                None,
                false,
                false,
                &rules,
                &mut FrameEffects::default(),
            )
            .is_none(),
            "a surface aim keeps the deck cannon"
        );
        assert!(
            fps_carrier_or_dest_sync_spawns(
                &mut sim,
                destroyer,
                Some(sub),
                None,
                true,
                false,
                &rules,
                &mut FrameEffects::default(),
            )
            .is_some(),
            "underwater aim launches the ASW spawn"
        );
    }

    #[test]
    fn carrier_launches_a_docked_spawn_at_a_target() {
        let (mut sim, rules, _registry) = scene();
        let carrier = spawn(&mut sim, &rules, "CARRIER", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "MTNK", "Russians", 12, 10);
        for _ in 0..30 {
            let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        let outcome = fps_carrier_or_dest_sync_spawns(
            &mut sim,
            carrier,
            Some(target),
            None,
            false,
            false,
            &rules,
            &mut FrameEffects::default(),
        )
        .expect("Carrier is a spawner");
        let manager = sim
            .substrate
            .entities
            .get(carrier)
            .and_then(|ship| ship.spawn_manager.as_deref())
            .expect("spawn manager");
        assert!(
            outcome.consumed
                || manager.current_target() == Some(TargetKind::Entity(target))
                || manager.queued_target() == Some(TargetKind::Entity(target)),
            "{outcome:?}"
        );
    }

    #[test]
    fn orca_rtb_does_not_land_or_refill_instantly_in_place() {
        let (mut sim, rules, registry) = scene();
        let pad = spawn(&mut sim, &rules, "GAAIRC", "Americans", 24, 10);
        let orca = spawn(&mut sim, &rules, "ORCA", "Americans", 10, 10);
        sim.set_fps_controlled_entity(Some(orca));
        assert_eq!(
            fps_allied_aircraft_check_and_consume_ammo(&mut sim, orca, &rules),
            Ok(1)
        );
        assert_eq!(
            fps_allied_aircraft_check_and_consume_ammo(&mut sim, orca, &rules),
            Ok(0)
        );
        let out = fps_allied_special_r(
            &mut sim,
            orca,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(out.consumed);
        assert!(
            !sim.fps_air_landed(),
            "ORCA far from airfield must fly back instead of landing in place"
        );
        assert_eq!(
            sim.substrate
                .entities
                .get(orca)
                .unwrap()
                .ammo()
                .unwrap()
                .current(),
            0,
            "ORCA must not refill ammo instantly before flying home and waiting reload cooldown"
        );
        assert!(
            sim.fps_aircraft_rtb
                .is_some_and(|rtb| rtb.airfield_id == pad),
            "ORCA RTB tracks target airfield for flight + timed reload"
        );
    }

    #[test]
    fn dolphin_pulse_hits_the_whole_strip_once_and_draws_one_full_wave() {
        let (mut sim, rules, registry) = scene();
        sim.set_fps_combat_scales(100, 100);
        let dolphin = spawn(&mut sim, &rules, "DLPH", "Americans", 10, 10);
        let near = spawn(&mut sim, &rules, "SUB", "Russians", 12, 10);
        let ally = spawn(&mut sim, &rules, "SUB", "Americans", 13, 10);
        let far = spawn(&mut sim, &rules, "SUB", "Russians", 15, 10);
        let side = spawn(&mut sim, &rules, "SUB", "Russians", 12, 11);
        let behind = spawn(&mut sim, &rules, "SUB", "Russians", 9, 10);
        let beyond = spawn(&mut sim, &rules, "SUB", "Russians", 17, 10);
        let start = [10.5, 0.4, 10.5];
        sim.spawn_fps_bullet_with_target(
            dolphin, Some(near), start, [1.0, -0.3, 0.0], &rules, [1.0; 3], false,
        )
        .expect("manual sonic shot");
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());

        for id in [near, far] {
            assert_eq!(sim.substrate.entities.get(id).unwrap().health.current(), 190);
        }
        for id in [ally, side, behind, beyond] {
            assert_eq!(sim.substrate.entities.get(id).unwrap().health.current(), 200);
        }
        let events = sim.fps_impact_events();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|ev| ev.sonic));
        let mut waves = events.iter().filter(|ev| !ev.secondary_hit);
        let wave = waves.next().expect("one full-length wave");
        assert_eq!(wave.start_pos, start);
        assert_eq!(wave.hit_pos, [16.5, 0.4, 10.5]);
        assert!(waves.next().is_none());
        assert!(sim.fps_bullets().is_empty());
    }

    #[test]
    fn dolphin_frees_a_friendly_vessel_from_a_squid() {
        let (mut sim, rules, registry) = scene();
        let dolphin = spawn(&mut sim, &rules, "DLPH", "Americans", 10, 10);
        let victim = spawn(&mut sim, &rules, "DEST", "Americans", 11, 10);
        let squid = spawn(&mut sim, &rules, "SQD", "Russians", 12, 10);
        sim.parasite_attach(squid, Some(victim), &rules, &mut FrameEffects::default());
        assert_eq!(
            sim.substrate.entities.get(victim).unwrap().parasite.eater(),
            Some(squid)
        );
        let outcome = fps_allied_interact_f(
            &mut sim,
            dolphin,
            Some(victim),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert_eq!(
            sim.substrate.entities.get(victim).unwrap().parasite.eater(),
            None,
            "the rescue pulse frees the vessel"
        );
    }

    #[test]
    fn allied_mcv_wrapper_starts_the_deploy() {
        let (mut sim, rules, registry) = scene();
        let mcv = spawn(&mut sim, &rules, "AMCV", "Americans", 10, 10);
        let outcome = fps_allied_mcv_toggle_deploy(
            &mut sim,
            mcv,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert!(outcome.message.is_some());
    }

    #[test]
    fn large_foundation_building_c4_works_from_every_edge() {
        let ini = "\
            [General]\n\
            [CombatDamage]\nC4Warhead=Super\n\
            [InfantryTypes]\n0=TANY\n\
            [BuildingTypes]\n0=GACNST\n\
            [TANY]\nStrength=200\nArmor=none\nSpeed=4\nC4=yes\nSize=1\nLocomotor={4A582744-9839-11D1-B709-00A024DDAFD1}\n\
            [GACNST]\nStrength=1500\nArmor=heavy\nCanC4=yes\n\
        ";
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=3x3\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(ini, &art);
        let americans = sim.interner.intern("Americans");
        let russians = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        sim.houses
            .register(HouseState::new(russians, 0, None, false, 10_000, 10));
        let gacnst = spawn(&mut sim, &rules, "GACNST", "Russians", 14, 14);
        // Stand adjacent to the South-East perimeter of the 3x3 GACNST at (17, 16):
        // distance to origin (14,14) is >3.6 cells, but distance to foundation is <1 cell.
        let tany = spawn(&mut sim, &rules, "TANY", "Americans", 17, 16);
        let out = fps_allied_interact_f(
            &mut sim,
            tany,
            Some(gacnst),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(out.consumed, "{out:?}");
        assert!(
            sim.substrate
                .entities
                .get(gacnst)
                .unwrap()
                .building
                .pending_c4_detonation
                .pending()
                .is_some(),
            "C4 must plant from the far perimeter of a 3x3 building: {out:?}"
        );
    }

    #[test]
    fn tanya_c4_destroys_enemy_tank_on_f_only_never_on_lmb() {
        let (mut sim, rules, registry) = scene();
        let tany = spawn(&mut sim, &rules, "TANY", "Americans", 10, 10);
        let tank1 = spawn(&mut sim, &rules, "MTNK", "Russians", 11, 10);
        let tank2 = spawn(&mut sim, &rules, "MTNK", "Russians", 10, 11);

        let f_out = fps_allied_interact_f(
            &mut sim,
            tany,
            Some(tank1),
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(
            f_out.consumed
                && f_out
                    .target_damage
                    .is_some_and(|(id, _, lethal)| id == tank1 && lethal)
        );
        assert!(
            sim.substrate
                .entities
                .get(tank1)
                .is_none_or(|e| !e.lifecycle.object_alive() || e.health.current() <= 0)
        );

        // Left click must fire Tanya's guns rather than C4-blowing up nearby tanks.
        sim.set_fps_controlled_entity(Some(tany));
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            tany,
            Some(tank2),
            [10.5, 0.6, 10.5],
            [0.0, 0.0, 1.0],
            &rules,
            [1.0, 0.85, 0.3],
            false,
        );
        let tank2_hp = sim.substrate.entities.get(tank2).unwrap().health.current();
        assert!(
            tank2_hp > 0,
            "Tanya LMB must shoot rather than instant-C4 destroy vehicles (hp={tank2_hp})"
        );
    }

    #[test]
    fn carrier_hornet_regen_cooldown_is_not_instant_on_sync() {
        let (mut sim, rules, _registry) = scene();
        let carrier = spawn(&mut sim, &rules, "CARRIER", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "GAPOWR", "Russians", 20, 10);
        crate::sim::spawn_manager::commit_spawn_manager_pool(
            &mut sim,
            carrier,
            &rules,
            &mut FrameEffects::default(),
        );
        let first_hornet = sim
            .substrate
            .entities
            .get(carrier)
            .unwrap()
            .spawn_manager
            .as_ref()
            .unwrap()
            .slots()
            .iter()
            .find_map(|s| s.spawn())
            .expect("docked hornet");
        // Kill the first hornet -> enters Regenerating with non-zero SpawnRegenRate timer.
        let ctx = crate::sim::world::UninitContext::new(&rules);
        sim.uninit_with_context(first_hornet, ctx);
        let before = sim
            .substrate
            .entities
            .get(carrier)
            .unwrap()
            .spawn_manager
            .as_ref()
            .unwrap()
            .count_docked_spawns();
        assert!(
            before < 3,
            "destroyed Hornet slot enters regen cooldown: {before}"
        );

        let _ = fps_carrier_or_dest_sync_spawns(
            &mut sim,
            carrier,
            Some(target),
            None,
            false,
            false,
            &rules,
            &mut FrameEffects::default(),
        );
        let after = sim
            .substrate
            .entities
            .get(carrier)
            .unwrap()
            .spawn_manager
            .as_ref()
            .unwrap()
            .count_docked_spawns();
        assert!(
            after < 3,
            "destroyed Hornet must respect SpawnRegenRate cooldown rather than instant respawn"
        );
    }

    #[test]
    fn bio_reactor_infantry_garrison_and_grinder_unit_recycle() {
        let facility_ini = "\
            [General]\nRefundPercent=50%\n\
            [InfantryTypes]\n0=GI\n\
            [VehicleTypes]\n0=MTNK\n\
            [BuildingTypes]\n0=YAPOWR\n1=YAGRND\n\
            [GI]\nStrength=125\nArmor=none\nSpeed=4\nOccupier=yes\nSize=1\nLocomotor={4A582744-9839-11D1-B709-00A024DDAFD1}\n\
            [MTNK]\nStrength=300\nCost=800\nArmor=heavy\nSpeed=6\nCrusher=yes\nSize=2\nLocomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n\
            [YAPOWR]\nStrength=600\nArmor=wood\nInfantryAbsorb=yes\nPassengers=5\nSizeLimit=1\nExtraPower=100\nPower=150\n\
            [YAGRND]\nStrength=800\nArmor=wood\nGrinding=yes\n\
        ";
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[YAPOWR]\nFoundation=2x2\n[YAGRND]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                facility_ini,
                &art,
            );
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 1000, 10));
        sim.session.set_current_house_for_test(Some(americans));

        let reactor = spawn(&mut sim, &rules, "YAPOWR", "Americans", 13, 13);
        let grinder = spawn(&mut sim, &rules, "YAGRND", "Americans", 18, 13);
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 13, 15);
        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 18, 15);

        // Infantry garrisons friendly Bio Reactor on F
        let enter_out = fps_special_facility_interact_f(
            &mut sim,
            gi,
            Some(reactor),
            None,
            false,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(
            enter_out.consumed && enter_out.new_attached_id == Some(reactor),
            "{enter_out:?}"
        );
        assert_eq!(
            sim.substrate
                .entities
                .get(reactor)
                .and_then(|b| b.passenger_role().cargo())
                .map_or(0, |c| c.count()),
            1,
            "infantry absorbed into Bio Reactor"
        );

        // Pressing F while attached to Bio Reactor ejects absorbed infantry cleanly
        let eject_out = fps_special_facility_interact_f(
            &mut sim,
            reactor,
            None,
            None,
            false,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(eject_out.consumed, "{eject_out:?}");
        assert_eq!(
            sim.substrate
                .entities
                .get(reactor)
                .and_then(|b| b.passenger_role().cargo())
                .map_or(0, |c| c.count()),
            0
        );

        // Tank recycles itself into Grinder on F and credits the house
        sim.set_fps_controlled_entity(Some(tank));
        let money_before = crate::sim::credit_income::available_money(&sim.houses, americans);
        let grind_out = fps_special_facility_interact_f(
            &mut sim,
            tank,
            Some(grinder),
            None,
            false,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(grind_out.consumed, "{grind_out:?}");
        let money_after = crate::sim::credit_income::available_money(&sim.houses, americans);
        assert!(
            money_after > money_before,
            "Grinder refunded tank credits: {money_before} -> {money_after}"
        );
        assert!(
            sim.fps_controlled_entity.is_none(),
            "FPS view released after unit recycled"
        );
    }

    #[test]
    fn airfield_rtb_targets_exact_docking_pad_offset() {
        let pad_ini = "\
            [General]\n\
            [AircraftTypes]\n0=ORCA\n\
            [BuildingTypes]\n0=GAAIRC\n\
            [ORCA]\nStrength=200\nArmor=light\nSpeed=10\nAmmo=2\nInitialAmmo=2\nDock=GAAIRC\nAirportBound=yes\nLocomotor={4A582746-9839-11d1-B709-00A024DDAFD1}\n\
            [GAAIRC]\nStrength=1000\nArmor=wood\nFoundation=2x2\nHelipad=yes\nNumberOfDocks=4\nDock=ORCA\n\
        ";
        let art =
            crate::rules::ini_parser::IniFile::from_str("[GAAIRC]\nDockingOffset0=256,-128,0\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(pad_ini, &art);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let airfield = spawn(&mut sim, &rules, "GAAIRC", "Americans", 15, 15);
        let orca = spawn(&mut sim, &rules, "ORCA", "Americans", 10, 14);
        let _ = fps_allied_aircraft_check_and_consume_ammo(&mut sim, orca, &rules);
        let center = ground_pose::object_get_coords(
            sim.substrate.entities.get(airfield).unwrap(),
            sim.resolved_terrain.as_ref(),
        );
        let rtb_out = fps_allied_special_r(
            &mut sim,
            orca,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(rtb_out.consumed);
        let rtb = sim.fps_aircraft_rtb.expect("RTB state");
        assert_eq!(rtb.target_xy, [center.x + 256, center.y - 128]);
    }

    #[test]
    fn nighthawk_f_lands_boards_and_takes_off_while_carrying_passengers() {
        let shad_ini = "\
            [General]\n\
            [InfantryTypes]\n0=GI\n\
            [AircraftTypes]\n0=SHAD\n\
            [BuildingTypes]\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=SA\n\
            [SA]\nVerses=100%,50%,25%,100%,100%,100%,50%,50%,50%,100%,100%\n\
            [M60]\nDamage=15\nROF=20\nRange=4\nWarhead=SA\nProjectile=Invisible\n\
            [GI]\nStrength=125\nArmor=none\nSpeed=4\nPrimary=M60\nSize=1\nLocomotor={4A582744-9839-11D1-B709-00A024DDAFD1}\n\
            [SHAD]\nStrength=250\nArmor=light\nSpeed=10\nPassengers=5\nSizeLimit=1\nPrimary=M60\nLocomotor={4A582746-9839-11d1-B709-00A024DDAFD1}\n\
        ";
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(shad_ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let shad = spawn(&mut sim, &rules, "SHAD", "Americans", 10, 10);
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 10, 11);
        sim.set_fps_controlled_entity(Some(shad));
        assert!(!sim.fps_air_landed());

        // First F while airborne lands NightHawk.
        let land_out = fps_allied_interact_f(
            &mut sim,
            shad,
            None,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(land_out.consumed);
        assert!(
            sim.fps_air_landed(),
            "first F must land an airborne NightHawk"
        );

        // Second F while landed near friendly infantry boards it without taking off.
        let board_out = fps_allied_interact_f(
            &mut sim,
            shad,
            None,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(board_out.consumed);
        assert!(
            sim.fps_air_landed(),
            "NightHawk remains landed while boarding"
        );
        assert_eq!(
            sim.substrate
                .entities
                .get(shad)
                .and_then(|e| e.passenger_role().cargo())
                .map_or(0, |c| c.count()),
            1
        );
        assert!(is_consumed(&sim, gi));

        // Missing the next pickup must not toggle flight or eject anyone.
        let distant = spawn(&mut sim, &rules, "GI", "Americans", 19, 10);
        let miss = sim.fps_handle_interact_f(
            shad, Some(distant), None, false, &rules, Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(miss.consumed && sim.fps_air_landed());
        assert!(is_consumed(&sim, gi) && !is_consumed(&sim, distant));

        // F with passengers onboard and no remaining nearby candidate takes off cleanly
        // instead of prematurely ejecting passengers or trapping the aircraft grounded.
        let takeoff_out = fps_allied_interact_f(
            &mut sim,
            shad,
            None,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(takeoff_out.consumed);
        assert!(
            !sim.fps_air_landed(),
            "F must lift NightHawk off the ground while keeping loaded passengers"
        );
        assert_eq!(
            sim.substrate
                .entities
                .get(shad)
                .and_then(|e| e.passenger_role().cargo())
                .map_or(0, |c| c.count()),
            1
        );

        // Land again, verify R unloads all passengers, and F lifts empty NightHawk back off.
        let _ = fps_allied_interact_f(
            &mut sim,
            shad,
            None,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(sim.fps_air_landed());
        let unload_out = fps_allied_special_r(
            &mut sim,
            shad,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(unload_out.consumed);
        assert_eq!(
            sim.substrate
                .entities
                .get(shad)
                .and_then(|e| e.passenger_role().cargo())
                .map_or(0, |c| c.count()),
            0
        );
        move_to_cell(&mut sim, gi, (20, 20));
        let empty_takeoff = fps_allied_interact_f(
            &mut sim,
            shad,
            None,
            None,
            &rules,
            Some(&registry),
            &mut FrameEffects::default(),
        );
        assert!(empty_takeoff.consumed);
        assert!(
            !sim.fps_air_landed(),
            "F must also take off when NightHawk cargo hold is empty"
        );
    }

    #[test]
    fn destroyer_treats_squid_and_ignores_allied_sub_on_asw() {
        let (mut sim, rules, _registry) = scene();
        let destroyer = spawn(&mut sim, &rules, "DEST", "Americans", 10, 10);
        let squid = spawn(&mut sim, &rules, "SQD", "Russians", 12, 10);
        let allied_sub = spawn(&mut sim, &rules, "SUB", "Americans", 10, 12);
        for _ in 0..30 {
            let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        }

        // Giant Squid is recognized as an underwater target for ASW Osprey dispatch even if rules
        // omit explicit `Underwater=yes`.
        let out = fps_carrier_or_dest_sync_spawns(
            &mut sim,
            destroyer,
            Some(squid),
            None,
            true,
            false,
            &rules,
            &mut FrameEffects::default(),
        );
        assert!(
            out.is_some_and(|o| o.consumed),
            "DEST must launch ASW against SQD"
        );

        // Aiming near a friendly submerged SUB without force-fire (`Ctrl`) must not resolve the
        // allied submarine as an underwater ASW target.
        let docked_before = sim
            .substrate
            .entities
            .get(destroyer)
            .and_then(|e| e.spawn_manager.as_ref())
            .map_or(0, |m| m.count_docked_spawns());
        sim.set_fps_force_fire_held(false);
        sim.set_fps_aim_world_hint(Some([10.5, 0.0, 12.5]));
        let _ = sim.spawn_fps_bullet_with_target(
            destroyer,
            None,
            [10.5, 0.45, 10.5],
            [0.0, -0.25, 1.0],
            &rules,
            [1.0, 0.8, 0.2],
            false,
        );
        let docked_after = sim
            .substrate
            .entities
            .get(destroyer)
            .and_then(|e| e.spawn_manager.as_ref())
            .map_or(0, |m| m.count_docked_spawns());
        assert_eq!(
            docked_after, docked_before,
            "aiming near friendly sub without Ctrl must not dispatch Osprey"
        );
        let _ = allied_sub;
    }

    #[test]
    fn non_combat_units_reject_fps_weapon_and_fire() {
        let non_combat_ini = "\
            [General]\n\
            [InfantryTypes]\n0=ENGI\n1=SPY\n\
            [VehicleTypes]\n0=AMCV\n1=CMIN\n2=LCRF\n3=FV\n\
            [BuildingTypes]\n0=GAPOWR\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=SA\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [HoverMissile]\nDamage=25\nROF=40\nRange=7\nWarhead=SA\nProjectile=Invisible\n\
            [ENGI]\nStrength=75\nArmor=none\nSpeed=4\nEngineer=yes\n\
            [SPY]\nStrength=100\nArmor=none\nSpeed=4\nAgent=yes\n\
            [AMCV]\nStrength=600\nArmor=heavy\nSpeed=4\n\
            [CMIN]\nStrength=1000\nArmor=heavy\nSpeed=4\nHarvester=yes\nStorage=20\n\
            [LCRF]\nStrength=400\nArmor=light\nSpeed=5\nPassengers=5\nSizeLimit=1\n\
            [FV]\nStrength=200\nArmor=light\nSpeed=6\nPrimary=HoverMissile\nPassengers=1\nSizeLimit=1\n\
            [GAPOWR]\nStrength=600\nArmor=steel\n";
        let (mut sim, rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(non_combat_ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let target = spawn(&mut sim, &rules, "GAPOWR", "Americans", 16, 10);

        for (idx, kind) in ["ENGI", "SPY", "AMCV", "CMIN", "LCRF"].into_iter().enumerate() {
            let rx = 10 + idx as u16;
            let unit = spawn(&mut sim, &rules, kind, "Americans", rx, 10);
            assert!(
                !sim.fps_entity_has_combat_weapon(unit, &rules),
                "{kind} must not report a combat weapon"
            );
            sim.set_fps_controlled_entity(Some(unit));
            sim.fps_fire_cooldown_ticks = 0;
            let shot = sim.spawn_fps_bullet_with_target(
                unit,
                Some(target),
                [f32::from(rx) + 0.5, 0.5, 10.5],
                [1.0, 0.0, 0.0],
                &rules,
                [1.0, 0.8, 0.2],
                false,
            );
            assert_eq!(shot, None, "{kind} LMB fire must stay disabled");
        }
        assert!(!sim.fps_entity_has_combat_weapon(target, &rules));

        // Empty IFV keeps its own hull weapon (`HoverMissile`).
        let fv = spawn(&mut sim, &rules, "FV", "Americans", 10, 12);
        assert!(sim.fps_entity_has_combat_weapon(fv, &rules));
    }

    #[test]
    fn vehicle_hull_and_turret_turn_gradually_by_rot() {
        let turn_ini = "\
            [General]\n\
            [VehicleTypes]\n0=MTNK\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=AP\n\
            [AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [105mm]\nDamage=65\nROF=50\nRange=6\nWarhead=AP\nProjectile=Invisible\n\
            [MTNK]\nStrength=400\nArmor=heavy\nSpeed=6\nROT=4\nTurret=yes\nPrimary=105mm\n";
        let (mut sim, rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(turn_ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 12, 12);
        sim.set_fps_controlled_entity(Some(tank));
        // Face East (+X) and command a 90-degree turn toward South (+Z).
        if let Some(ent) = sim.substrate.entities.get_mut(tank) {
            ent.body_facing = crate::sim::movement::FacingClass::new(0x4000, 4);
            ent.barrel_facing = Some(crate::sim::movement::FacingClass::new(0x4000, 8));
        }
        let target_facing = 0x8000_u16;
        // Hold D while looking east. The hull turns independently from the camera.
        sim.set_fps_direct_move(Some((0.0, 1.0, 0x4000)));
        let _ = sim.advance_tick(&[], Some(&rules), None, None, 15);
        let ent1 = sim.substrate.entities.get(tank).unwrap();
        let f1 = ent1.body_facing.current(sim.session.binary_frame());
        assert_ne!(
            f1, target_facing,
            "tank hull must rotate gradually by ROT rather than snapping on tick 1"
        );
        assert_ne!(
            f1, 0x4000,
            "tank hull should have begun turning smoothly toward move heading"
        );
    }

    #[test]
    fn guided_and_gravity_fps_bullets_curve_and_drop() {
        let proj_ini = "\
            [General]\n\
            [VehicleTypes]\n0=FV\n\
            [AircraftTypes]\n0=BEAG\n\
            [BuildingTypes]\n0=GAPOWR\n\
            [Projectiles]\n0=AAMissile\n1=Bomb\n\
            [AAMissile]\nROT=12\n\
            [Bomb]\nDropping=yes\n\
            [Warheads]\n0=SA\n1=HE\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [HE]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [HoverMissile]\nDamage=40\nROF=40\nRange=12\nWarhead=SA\nProjectile=AAMissile\n\
            [RedEyeBomb]\nDamage=200\nROF=60\nRange=8\nWarhead=HE\nProjectile=Bomb\n\
            [FV]\nStrength=200\nArmor=light\nSpeed=6\nPrimary=HoverMissile\n\
            [BEAG]\nStrength=250\nArmor=light\nSpeed=14\nPrimary=RedEyeBomb\n\
            [GAPOWR]\nStrength=600\nArmor=steel\n";
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(proj_ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let russians = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(russians, 0, None, false, 10_000, 10));

        let fv = spawn(&mut sim, &rules, "FV", "Americans", 10, 10);
        let target = spawn(&mut sim, &rules, "GAPOWR", "Russians", 16, 14);
        sim.set_fps_controlled_entity(Some(fv));
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            fv,
            Some(target),
            [10.5, 0.7, 10.5],
            [1.0, 0.0, 0.0],
            &rules,
            [0.8, 0.9, 1.0],
            false,
        );
        assert_eq!(sim.fps_bullets().len(), 1);
        assert!(sim.fps_bullets()[0].homing_turn_rad > 0.0);
        assert!(sim.fps_bullets()[0].vel[1] > 0.2, "IFV missile flares upward on launch");
        for _ in 0..5 {
            sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        }
        if let Some(b) = sim.fps_bullets().first() {
            assert!(
                b.vel[2] > 0.1,
                "after climb_ticks, homing missile steers toward +Z target: {:?}",
                b.vel
            );
        }

        let beag = spawn(&mut sim, &rules, "BEAG", "Americans", 20, 20);
        sim.set_fps_controlled_entity(Some(beag));
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            beag,
            None,
            [20.5, 3.0, 20.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.7, 0.2],
            false,
        );
        let bomb = sim.fps_bullets().last().expect("BEAG bomb spawned");
        assert!(bomb.gravity > 0.05, "BEAG drops parabolic gravity bombs");
    }

    #[test]
    fn flying_infantry_fallback_hitbox_centers_on_altitude() {
        let jj_ini = "\
            [General]\n\
            [InfantryTypes]\n0=ROCK\n1=E1\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=SA\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [M60]\nDamage=100\nROF=15\nRange=12\nWarhead=SA\nProjectile=Invisible\n\
            [ROCK]\nStrength=125\nArmor=none\nSpeed=12\nJumpJet=yes\nPrimary=M60\nLocomotor={92612C46-F71F-11d1-AC9F-006008055BB5}\n\
            [E1]\nStrength=125\nArmor=none\nSpeed=4\nPrimary=M60\n";
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(jj_ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let russians = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(russians, 0, None, false, 10_000, 10));

        let shooter = spawn(&mut sim, &rules, "E1", "Americans", 10, 10);
        let rock = spawn(&mut sim, &rules, "ROCK", "Russians", 13, 10);
        if let Some(ent) = sim.substrate.entities.get_mut(rock) {
            // Put airborne Rocketeer at Z=500 leptons (~2.5 world elevation).
            ent.position.set_exact_z_leptons_for_test(Some(500));
        }
        let elev_scale = crate::map::terrain::ELEVATION_TO_WORLD
            / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32;
        let rock_world_y = 500.0 * elev_scale;

        // Shooting at empty air well above head (rock_world_y + 0.65) must miss,
        // while shooting through the body center (rock_world_y) must connect.
        sim.fps_bullets.push(crate::sim::world::FpsBullet {
            passenger: None,
            gunner: None,
            launch_port: None,
            shooter_id: shooter,
            shooter_house: Some(americans),
            shooter_owner: americans,
            logical_shooter_owner: americans,
            start_pos: [10.5, rock_world_y + 0.65, 10.5],
            pos: [10.5, rock_world_y + 0.65, 10.5],
            vel: [3.2, 0.0, 0.0],
            projectile_name: "Invisible".into(),
            damage: 60,
            warhead_name: "SA".into(),
            warhead_id: sim.interner.intern("SA"),
            color: [1.0, 0.9, 0.4],
            is_beam: false,
            is_sonic: false,
            is_electric: false,
            is_prism: false,
            is_dog_bite: false,
            melee_kind: None,
            is_repair: false,
            is_explosive: false,
            force_fire: false,
            cell_spread: 0.0,
            gravity: 0.0,
            ticks_left: 4,
            max_range_sq: 100.0,
            target_id: None,
            target_pos: None,
            homing_turn_rad: 0.0,
            climb_ticks: 0,
            cruise_speed: 0.0,
            age_ticks: 0,
            proximity_fuse: 0.0,
        });
        for _ in 0..4 {
            sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        }
        assert_eq!(
            sim.substrate.entities.get(rock).unwrap().health.current(),
            125,
            "air above flying trooper head must not register a hit"
        );

        sim.fps_bullets.push(crate::sim::world::FpsBullet {
            passenger: None,
            gunner: None,
            launch_port: None,
            shooter_id: shooter,
            shooter_house: Some(americans),
            shooter_owner: americans,
            logical_shooter_owner: americans,
            start_pos: [10.5, rock_world_y, 10.5],
            pos: [10.5, rock_world_y, 10.5],
            vel: [3.2, 0.0, 0.0],
            projectile_name: "Invisible".into(),
            damage: 60,
            warhead_name: "SA".into(),
            warhead_id: sim.interner.intern("SA"),
            color: [1.0, 0.9, 0.4],
            is_beam: false,
            is_sonic: false,
            is_electric: false,
            is_prism: false,
            is_dog_bite: false,
            melee_kind: None,
            is_repair: false,
            is_explosive: false,
            force_fire: false,
            cell_spread: 0.0,
            gravity: 0.0,
            ticks_left: 4,
            max_range_sq: 100.0,
            target_id: None,
            target_pos: None,
            homing_turn_rad: 0.0,
            climb_ticks: 0,
            cruise_speed: 0.0,
            age_ticks: 0,
            proximity_fuse: 0.0,
        });
        for _ in 0..4 {
            sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        }
        assert!(
            sim.substrate.entities.get(rock).unwrap().health.current() < 125,
            "shot through flying trooper body center must hit"
        );
    }

    #[test]
    fn destroyer_and_flak_track_shoot_along_aim_without_homing_arc() {
        let ini = "\
            [VehicleTypes]\n0=DEST\n1=HTK\n\
            [Projectiles]\n0=Invisible\n1=FlakProj\n\
            [Warheads]\n0=SA\n1=AP\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [Invisible]\nInviso=yes\n\
            [155mm]\nDamage=60\nROF=50\nRange=8\nProjectile=Invisible\nWarhead=SA\n\
            [DEST]\nStrength=600\nArmor=heavy\nSpeed=4\nNaval=yes\nPrimary=155mm\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
            [FlakTrackWeapon]\nDamage=25\nROF=20\nRange=8\nWarhead=AP\nProjectile=FlakProj\n\
            [FlakProj]\nAA=yes\nAG=yes\n\
            [HTK]\nStrength=180\nArmor=light\nSpeed=8\nPrimary=FlakTrackWeapon\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n";
        let (mut sim, rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));

        let dest = spawn(&mut sim, &rules, "DEST", "Americans", 15, 15);
        sim.set_fps_controlled_entity(Some(dest));
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            dest,
            None,
            [15.5, 0.6, 15.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.8, 0.2],
            false,
        );
        let dest_b = sim.fps_bullets().last().expect("DEST 155mm shell");
        assert_eq!(dest_b.homing_turn_rad, 0.0, "DEST 155mm must not home");
        assert!(dest_b.vel[1].abs() < 1e-4, "DEST 155mm must fire straight along aim dir: {:?}", dest_b.vel);

        let htk = spawn(&mut sim, &rules, "HTK", "Americans", 16, 15);
        sim.set_fps_controlled_entity(Some(htk));
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            htk,
            None,
            [16.5, 0.6, 15.5],
            [0.0, 0.0, 1.0],
            &rules,
            [1.0, 0.6, 0.2],
            false,
        );
        let htk_b = sim.fps_bullets().last().expect("HTK flak shell");
        assert_eq!(htk_b.homing_turn_rad, 0.0, "HTK flak must fire straight without curving");
        assert!(htk_b.vel[1].abs() < 1e-4, "HTK flak must not flare upward: {:?}", htk_b.vel);
    }

    #[test]
    fn apoc_and_elite_destroyer_fire_full_burst_counts() {
        let ini = "\
            [VehicleTypes]\n0=APOC\n1=DEST\n\
            [Projectiles]\n0=Cannon\n1=Invisible\n\
            [Warheads]\n0=AP\n1=SA\n\
            [AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [Cannon]\nArcing=yes\n\
            [Invisible]\nInviso=yes\n\
            [120mmx]\nDamage=100\nROF=70\nRange=7\nBurst=2\nProjectile=Cannon\nWarhead=AP\n\
            [120mmxE]\nDamage=100\nROF=70\nRange=7\nBurst=4\nProjectile=Cannon\nWarhead=AP\n\
            [APOC]\nStrength=800\nArmor=heavy\nSpeed=4\nPrimary=120mmx\nElitePrimary=120mmxE\nTurret=yes\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
            [155mm]\nDamage=60\nROF=50\nRange=8\nBurst=1\nProjectile=Invisible\nWarhead=SA\n\
            [155mmE]\nDamage=60\nROF=50\nRange=8\nBurst=2\nProjectile=Invisible\nWarhead=SA\n\
            [DEST]\nStrength=600\nArmor=heavy\nSpeed=4\nNaval=yes\nPrimary=155mm\nElitePrimary=155mmE\nTurret=yes\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n";
        let (mut sim, rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(ini);
        let russians = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(russians, 0, None, true, 10_000, 10));

        // 1. Normal Apocalypse Tank (`120mmx`, Burst=2) -> fires 2 twin-barrel shells immediately!
        let apoc = spawn(&mut sim, &rules, "APOC", "Russians", 10, 10);
        sim.set_fps_controlled_entity(Some(apoc));
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            apoc, None, [10.5, 0.7, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.2], false,
        );
        assert_eq!(sim.fps_bullets().len(), 2, "Normal APOC must fire 2 shells per trigger");

        // 2. 3-star Elite Apocalypse Tank (`120mmxE`, Burst=4) -> 2 shells on tick 0 + 2 shells at tick 3 = 4!
        sim.fps_bullets.clear();
        sim.fps_salvos.clear();
        sim.substrate.entities.get_mut(apoc).unwrap().veterancy = crate::sim::combat::veterancy::Veterancy::new(200);
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            apoc, None, [10.5, 0.7, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.2], false,
        );
        assert_eq!(sim.fps_bullets().len(), 2, "Elite APOC launches first twin pair immediately");
        assert_eq!(sim.fps_salvos.len(), 1, "Elite APOC schedules second twin pair");
        for _ in 0..3 {
            sim.step_fps_salvos(&rules);
        }
        assert_eq!(sim.fps_bullets().len(), 4, "Elite APOC must fire 4 total shells (2 + 2)");

        // 3. Normal Destroyer (`155mm`, Burst=1) -> 1 shell; 3-star Elite Destroyer (`155mmE`, Burst=2) -> 2 shells!
        let dest = spawn(&mut sim, &rules, "DEST", "Russians", 16, 16);
        sim.set_fps_controlled_entity(Some(dest));
        sim.fps_bullets.clear();
        sim.fps_salvos.clear();
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            dest, None, [16.5, 0.6, 16.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.2], false,
        );
        assert_eq!(sim.fps_bullets().len(), 1, "Normal DEST fires 1 shell");
        assert!(sim.fps_salvos.is_empty());

        sim.fps_bullets.clear();
        sim.substrate.entities.get_mut(dest).unwrap().veterancy = crate::sim::combat::veterancy::Veterancy::new(200);
        sim.fps_fire_cooldown_ticks = 0;
        let _ = sim.spawn_fps_bullet_with_target(
            dest, None, [16.5, 0.6, 16.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.2], false,
        );
        assert_eq!(sim.fps_bullets().len(), 1, "Elite DEST launches first shell immediately");
        assert_eq!(sim.fps_salvos.len(), 1, "Elite DEST schedules second burst shell");
        for _ in 0..3 {
            sim.step_fps_salvos(&rules);
        }
        assert_eq!(sim.fps_bullets().len(), 2, "Elite DEST must fire 2 total shells");
    }

    #[test]
    fn garrisoned_infantry_keeps_embarked_host_and_fires_weapon() {
        let ini = "\
            [InfantryTypes]\n0=GI\n\
            [BuildingTypes]\n0=CACIV\n\
            [Projectiles]\n0=Invisible\n[Invisible]\nInviso=yes\n\
            [Warheads]\n0=SA\n[SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [M60]\nDamage=15\nROF=20\nRange=5\nProjectile=Invisible\nWarhead=SA\n\
            [GI]\nStrength=125\nArmor=none\nSpeed=4\nPrimary=M60\nOccupier=yes\nSize=1\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n\
            [CACIV]\nStrength=600\nArmor=concrete\nTechLevel=-1\nCanBeOccupied=yes\nMaxNumberOccupants=4\nFoundation=2x2\n";
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(ini);
        let americans = sim.interner.intern("Americans");
        let neutral = sim.interner.intern("Neutral");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        sim.houses
            .register(HouseState::new(neutral, 1, None, false, 0, 10));

        let building = spawn(&mut sim, &rules, "CACIV", "Neutral", 15, 15);
        let gi = spawn(&mut sim, &rules, "GI", "Americans", 14, 15);
        let entered = add_garrison_occupant(
            &mut sim,
            &rules,
            gi,
            building,
            Some(&registry),
            &mut FrameEffects::default(),
        )
        .unwrap();
        assert!(entered);
        assert_eq!(
            sim.fps_embarked_host(gi),
            Some((building, crate::sim::world::FpsEmbarkedKind::Garrison))
        );
        assert!(sim.fps_entity_has_combat_weapon(gi, &rules));

        sim.set_fps_controlled_entity(Some(gi));
        sim.fps_fire_cooldown_ticks = 0;
        let shot = sim.spawn_fps_bullet_with_target(
            gi,
            None,
            [16.0, 1.4, 16.0],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.9, 0.4],
            false,
        );
        assert!(shot.is_some(), "garrisoned soldier must fire cleanly from inside building");
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        assert_eq!(
            sim.substrate.entities.get(building).unwrap().health.current(),
            600,
            "shot fired from garrison must not strike own host building"
        );
    }

    #[test]
    fn free_aimed_homing_missiles_launch_obliquely_and_hit_crosshair_target() {
        let ini = "\
            [VehicleTypes]\n0=FV\n\
            [Projectiles]\n0=MissileProj\n[MissileProj]\nAA=yes\nAG=yes\n\
            [Warheads]\n0=AP\n[AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [HoverMissile]\nDamage=40\nROF=25\nRange=16\nWarhead=AP\nProjectile=MissileProj\n\
            [FV]\nStrength=200\nArmor=light\nSpeed=10\nPrimary=HoverMissile\nTurret=yes\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n";
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));

        let fv = spawn(&mut sim, &rules, "FV", "Americans", 15, 15);
        sim.set_fps_controlled_entity(Some(fv));
        sim.fps_fire_cooldown_ticks = 0;
        let aim_pt = [25.5_f32, 0.0_f32, 15.5_f32];
        sim.fps_aim_world_hint = Some(aim_pt);
        let _ = sim.spawn_fps_bullet_with_target(
            fv,
            None,
            [15.5, 0.65, 15.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.7, 0.2],
            false,
        );
        let b = sim.fps_bullets().last().expect("FV missile spawned");
        assert!(
            b.vel[1] > 0.15,
            "free-aimed IFV missile must keep oblique climbing trajectory: {:?}",
            b.vel
        );
        assert!(
            b.homing_turn_rad > 0.0 && b.climb_ticks > 0,
            "free-aimed IFV missile must keep climb + homing steering"
        );
        let prev_seq = sim.fps_impact_seq;
        for _ in 0..24 {
            sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
            if sim.fps_impact_seq > prev_seq {
                break;
            }
        }
        let imp = sim
            .fps_impact_events
            .last()
            .expect("free-aimed missile must detonate on crosshair target");
        let err_xz = (imp.hit_pos[0] - aim_pt[0]).hypot(imp.hit_pos[2] - aim_pt[2]);
        assert!(
            err_xz < 1.25,
            "oblique missile must converge onto aimed crosshair point {:?}, got {:?}",
            aim_pt,
            imp.hit_pos
        );
    }

    #[test]
    fn fps_direct_control_triggers_cell_tag_and_picks_up_crate() {
        let mut extra = ALLIED_FPS_RULES.to_string();
        extra.push_str(
            "\n[Countries]\n0=Americans\n[Americans]\n\
             [OverlayTypes]\n239=WOOD\n[WOOD]\nCrate=yes\nImage=CRATE\nLand=Clear\n\
             [CrateRules]\nCrateRadius=256\n[Powerups]\nMoney=100,<none>,yes,2000\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(&extra);
        let map_text = concat!(
            "[Map]\nTheater=TEMPERATE\nSize=0,0,2,1\nLocalSize=0,0,2,1\n",
            "[IsoMapPack5]\n1=DwALABwBAAIA/////wAAABEAAA==\n",
            "[Basic]\nNewINIFormat=4\n",
            "[Triggers]\nENT=Americans,<none>,EnterTrig,0,1,1,1,0\n",
            "[Events]\nENT=1,1,0,-1\n",
            "[Actions]\nENT=1,56,0,7,0,0,0,0,A\n",
            "[Tags]\nENT_TAG=0,EnterTrig,ENT\n",
            "[CellTags]\n15016=ENT_TAG\n",
        );
        let map = crate::map::map_file::MapFile::from_bytes(map_text.as_bytes()).unwrap();
        sim.initialize_trigger_definitions(
            &map,
            &crate::rules::team_ai_ini::TeamAiIniRegistry::default(),
            None,
            None,
            None,
        );
        sim.install_authored_cell_trigger_tags(&map);
        sim.classify_map_triggers(&rules);

        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 1000, 10));
        sim.session.set_current_house_for_test(Some(americans));
        let wood_id = registry.id_for_name("WOOD").expect("WOOD crate overlay");
        sim.overlay_grid
            .as_mut()
            .unwrap()
            .place_overlay(17, 15, wood_id, 0);

        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 15, 15);
        sim.take_fps_unit_control(tank, &rules);
        sim.substrate.entities.get_mut(tank).unwrap().body_facing.snap(0x4000, 0);
        sim.set_fps_direct_move(Some((1.0, 0.0, 0x4000)));

        for _ in 0..45 {
            sim.step_fps_direct_control_with_effects(
                Some(&rules),
                Some(&registry),
                &mut FrameEffects::default(),
            );
        }
        assert!(
            sim.trigger_local_is_set_for_test(7),
            "FPS direct move across CellTag cell (16,15) must fire PlayerEnters trigger"
        );
        assert!(
            sim.overlay_grid.as_ref().unwrap().cell(17, 15).overlay_id.is_none(),
            "FPS direct move onto crate cell (17,15) must consume crate"
        );
        let credits = sim.houses.get(&americans).unwrap().economy().credits();
        assert!(credits > 1000, "Money crate must credit house (got {credits})");
    }

    #[test]
    fn fps_controlled_turret_never_reverts_to_hull_during_fire_visit() {
        let turn_ini = "\
            [General]\n\
            [Countries]\n0=Americans\n[Americans]\n\
            [VehicleTypes]\n0=MTNK\n\
            [Projectiles]\n0=Invisible\n\
            [Invisible]\nInviso=yes\n\
            [Warheads]\n0=AP\n\
            [AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
            [105mm]\nDamage=65\nROF=50\nRange=6\nWarhead=AP\nProjectile=Invisible\n\
            [MTNK]\nStrength=400\nArmor=heavy\nSpeed=6\nROT=8\nTurret=yes\nPrimary=105mm\n";
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(turn_ini);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 10_000, 10));
        let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 20, 20);
        sim.take_fps_unit_control(tank, &rules);
        // Aim turret sharply away from hull facing (east = 0x4000 vs north = 0).
        let bf = sim.session.binary_frame();
        {
            let e = sim.substrate.entities.get_mut(tank).unwrap();
            e.body_facing = crate::sim::movement::FacingClass::new(0, 8);
            e.barrel_facing = Some(crate::sim::movement::FacingClass::new(0x4000, 8));
        }
        let mut effects = FrameEffects::default();
        sim.commit_fire_visit(
            crate::sim::combat::world_fire::FireVisit::UnitTarget(tank),
            &rules,
            Some(&registry),
            &mut effects,
        );
        let after = sim.substrate.entities.get(tank).unwrap();
        assert_eq!(
            after.barrel_facing.as_ref().unwrap().current(bf),
            0x4000,
            "combat fire visit must not reset FPS-controlled turret facing toward hull"
        );
    }

    #[test]
    fn fps_amphibious_infantry_switches_between_walk_swim_and_tread_across_water() {
        let ini = "\
            [General]\n\
            [Countries]\n0=Americans\n[Americans]\n\
            [InfantryTypes]\n0=TANY\n\
            [TANY]\nStrength=200\nArmor=none\nSpeed=6\nMovementZone=AmphibiousDestroyer\nSpeedType=Foot\n\
            [Water]\nAmphibious=100%\nFoot=0%\n";
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[TANY]\nSequence=TanyaSeq\n[TanyaSeq]\nReady=0,1,1\nWalk=8,6,6\nTread=256,6,6\nSwim=272,6,6\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(ini, &art);
        let americans = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(americans, 0, None, true, 1000, 10));
        let semantics = rules
            .terrain_rules
            .semantics_for_land_type(crate::rules::terrain_rules::LandType::Water.as_index())
            .unwrap();
        for ry in 13..=17_u16 {
            for rx in 16..=20_u16 {
                if let Some(c) = sim
                    .resolved_terrain
                    .as_mut()
                    .unwrap()
                    .cell_mut_for_test(rx, ry)
                {
                    c.land_type = crate::rules::terrain_rules::LandType::Water as u8;
                    c.base_land_type = crate::rules::terrain_rules::LandType::Water as u8;
                    c.speed_costs = semantics.speed_costs;
                    c.base_speed_costs = semantics.speed_costs;
                }
            }
        }

        let tanya = spawn(&mut sim, &rules, "TANY", "Americans", 14, 15);
        sim.take_fps_unit_control(tanya, &rules);
        // Move east from land (14,15) into water (16+,15).
        sim.set_fps_direct_move(Some((1.0, 0.0, 0x4000)));
        for _ in 0..60 {
            let mut eff = FrameEffects::default();
            sim.step_fps_direct_control_with_effects(Some(&rules), Some(&registry), &mut eff);
            sim.step_fps_bullets(&rules, Some(&registry), &mut eff);
        }
        let ent = sim.substrate.entities.get(tanya).unwrap();
        assert!(ent.position.rx() >= 16, "expected Tanya in water, got rx={}", ent.position.rx());
        assert_eq!(
            ent.infantry_sprite_pose().map(|(d, _)| d),
            Some(crate::sim::movement::infantry_action::DO_SWIM),
            "moving in water under FPS must enter DO_SWIM (17)"
        );

        // Stop moving in water -> must enter DO_TREAD (16), not get stuck in DO_SWIM or DO_WALK.
        sim.set_fps_direct_move(None);
        let mut eff = FrameEffects::default();
        sim.step_fps_direct_control_with_effects(Some(&rules), Some(&registry), &mut eff);
        sim.step_fps_bullets(&rules, Some(&registry), &mut eff);
        let after_stop = sim.substrate.entities.get(tanya).unwrap();
        assert_eq!(
            after_stop.infantry_sprite_pose().map(|(d, _)| d),
            Some(crate::sim::movement::infantry_action::DO_TREAD),
            "stopping in water under FPS must enter DO_TREAD (16)"
        );
    }

    #[test]
    fn bfrt_boarding_follows_map_rules_for_vehicles_and_passenger_f_key() {
        let make_world = |bfrt_passengers: i32, bfrt_size_limit: i32| {
            let ini = format!(
                "\
                [VehicleTypes]\n\
                0=BFRT\n\
                1=MTNK\n\
                2=FV\n\
                [InfantryTypes]\n\
                0=GI\n\
                [BFRT]\n\
                Strength=600\n\
                Speed=4\n\
                Size=6\n\
                Passengers={bfrt_passengers}\n\
                SizeLimit={bfrt_size_limit}\n\
                OpenTopped=yes\n\
                Locomotor={{4A582741-9839-11d1-B709-00A024DDAFD1}}\n\
                [MTNK]\n\
                Strength=300\n\
                Speed=6\n\
                Size=3\n\
                Locomotor={{4A582741-9839-11d1-B709-00A024DDAFD1}}\n\
                [FV]\n\
                Strength=200\n\
                Speed=6\n\
                Size=3\n\
                Passengers=1\n\
                SizeLimit=1\n\
                Gunner=yes\n\
                Locomotor={{4A582741-9839-11d1-B709-00A024DDAFD1}}\n\
                [GI]\n\
                Strength=125\n\
                Speed=4\n\
                Size=1\n\
                Locomotor={{4A582744-9839-11d1-B709-00A024DDAFD1}}\n"
            );
            let (mut sim, rules, registry) =
                crate::sim::world::entry_test_fixture::fixture_with_rules(&ini);
            let americans = sim.interner.intern("Americans");
            sim.houses
                .register(HouseState::new(americans, 0, None, true, 10_000, 10));
            (sim, rules, registry)
        };

        // 1. Vanilla rules (Passengers=5, SizeLimit=2): vehicles (Size=3) MUST NOT board BFRT
        //    from either the BFRT driver's F or the tank driver's F.
        {
            let (mut sim, rules, registry) = make_world(5, 2);
            let bfrt = spawn(&mut sim, &rules, "BFRT", "Americans", 10, 10);
            let tank = spawn(&mut sim, &rules, "MTNK", "Americans", 11, 10);
            sim.set_fps_controlled_entity(Some(bfrt));
            let load_out = sim.fps_handle_interact_f(
                bfrt,
                Some(tank),
                None,
                false,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(load_out.consumed);
            assert!(!is_consumed(&sim, tank), "vanilla BFRT must reject Size=3 tank");

            sim.set_fps_controlled_entity(Some(tank));
            let board_out = sim.fps_handle_interact_f(
                tank,
                Some(bfrt),
                None,
                false,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(board_out.consumed);
            assert!(!is_consumed(&sim, tank), "tank F into vanilla BFRT must be rejected");
        }

        // 2. Third-party map rules (Passengers=12, SizeLimit=6):
        //    - BFRT driver pressing F loads a friendly MTNK (both aimed and untargeted).
        //    - Piloting a friendly MTNK or FV and pressing F aimed at BFRT boards BFRT!
        //    - Pressing G/R on BFRT unloads all embarked vehicles cleanly back onto the map.
        {
            let (mut sim, rules, registry) = make_world(12, 6);
            let bfrt = spawn(&mut sim, &rules, "BFRT", "Americans", 10, 10);
            let tank1 = spawn(&mut sim, &rules, "MTNK", "Americans", 11, 10);
            let tank2 = spawn(&mut sim, &rules, "MTNK", "Americans", 10, 11);
            let ifv = spawn(&mut sim, &rules, "FV", "Americans", 9, 10);

            // BFRT driver loads tank1 with F (untargeted nearest eligible vehicle).
            sim.set_fps_controlled_entity(Some(bfrt));
            let out1 = sim.fps_handle_interact_f(
                bfrt,
                None,
                None,
                false,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(out1.consumed, "{out1:?}");
            let first_count = sim
                .substrate
                .entities
                .get(bfrt)
                .unwrap()
                .passenger_role()
                .cargo()
                .map_or(0, |c| c.count());
            assert_eq!(first_count, 1, "modded BFRT must load nearby vehicle on F");

            // Load the remaining aimed tank from the passenger's own FPS F key.
            let remaining_tank = if is_consumed(&sim, tank1) { tank2 } else { tank1 };
            sim.set_fps_controlled_entity(Some(remaining_tank));
            let out2 = sim.fps_handle_interact_f(
                remaining_tank,
                Some(bfrt),
                None,
                false,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(out2.consumed, "{out2:?}");
            assert!(
                is_consumed(&sim, remaining_tank),
                "piloted tank pressing F aimed at modded BFRT must board it"
            );

            // Even a smaller transport (FV, Size=3) can board modded BFRT (SizeLimit=6) on F.
            if !is_consumed(&sim, ifv) {
                sim.set_fps_controlled_entity(Some(ifv));
                let out3 = sim.fps_handle_interact_f(
                    ifv,
                    Some(bfrt),
                    None,
                    false,
                    &rules,
                    Some(&registry),
                    &mut FrameEffects::default(),
                );
                assert!(out3.consumed, "{out3:?}");
                assert!(
                    is_consumed(&sim, ifv),
                    "piloted FV pressing F aimed at modded BFRT must board it"
                );
            }

            let loaded_count = sim
                .substrate
                .entities
                .get(bfrt)
                .unwrap()
                .passenger_role()
                .cargo()
                .map_or(0, |c| c.count());
            assert_eq!(loaded_count, 3, "BFRT should hold all 3 vehicles (size 9 <= 12)");

            // Unload all via R (or G) back onto open ground.
            sim.set_fps_controlled_entity(Some(bfrt));
            let unload = sim.fps_handle_special_r(
                bfrt,
                None,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(unload.consumed, "{unload:?}");
            let after_count = sim
                .substrate
                .entities
                .get(bfrt)
                .unwrap()
                .passenger_role()
                .cargo()
                .map_or(0, |c| c.count());
            assert_eq!(after_count, 0, "all vehicles must unload from modded BFRT");
            for v in [tank1, tank2, ifv] {
                assert!(
                    sim.substrate
                        .entities
                        .get(v)
                        .is_some_and(|e| e.is_object_alive() && !e.in_limbo()),
                    "unloaded vehicle {v} must be live on the map"
                );
            }
        }

        // 3. Map disables BFRT transport capacity (Passengers=0): F/R must not treat BFRT as a transport.
        {
            let (mut sim, rules, registry) = make_world(0, 0);
            let bfrt = spawn(&mut sim, &rules, "BFRT", "Americans", 10, 10);
            let gi = spawn(&mut sim, &rules, "GI", "Americans", 11, 10);
            sim.set_fps_controlled_entity(Some(bfrt));
            let f_out = sim.fps_handle_interact_f(
                bfrt,
                Some(gi),
                None,
                false,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(!f_out.consumed, "BFRT with Passengers=0 must not hijack F as a transport");
            assert!(!is_consumed(&sim, gi));
            let r_out = sim.fps_handle_special_r(
                bfrt,
                None,
                &rules,
                Some(&registry),
                &mut FrameEffects::default(),
            );
            assert!(!r_out.consumed, "BFRT with Passengers=0 must not hijack R as a transport");
        }
    }
}
