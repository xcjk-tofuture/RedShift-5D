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
use crate::rules::locomotor_type::{MovementZone, SpeedType};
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

/// F interaction: engineer repair/capture, spy infiltration/disguise, C4,
/// garrison, transport load/unload, chrono-miner harvest and Dolphin rescue.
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
    effects: FrameEffects<'_>,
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
    let has_c4 = object.c4;
    let is_occupier = object.occupier;
    let passengers = object.passengers;
    let is_chrono_harvester = object.teleporter && object.harvester;
    let target = resolve_target(sim, target_id, aim_cell);

    if type_name == "ENGI" || is_engineer {
        return engineer_interact(
            sim,
            unit_id,
            target,
            rules,
            overlay_registry,
            effects,
        );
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
    if matches!(type_name.as_str(), "FV" | "BFRT" | "SHAD" | "LCRF")
        || (passengers > 0 && category.is_foot_or_air())
    {
        return transport_interact(
            sim,
            unit_id,
            target,
            &type_name,
            rules,
            overlay_registry,
            effects,
        );
    }
    if type_name == "CMIN" || is_chrono_harvester {
        return match crate::sim::world::fps_specials_a::fps_harvest_ore_step(
            sim,
            unit_id,
            rules,
            overlay_registry,
            effects,
        ) {
            Ok((gained, _stored)) => FpsUnitActionOutcome::done(format!("已采集矿石（+{gained}）")),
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
    effects: FrameEffects<'_>,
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
    if matches!(type_name.as_str(), "FV" | "BFRT" | "LCRF" | "SHAD")
        || passengers > 0
    {
        let unloaded = transport_unload_all(
            sim,
            unit_id,
            rules,
            overlay_registry,
            effects,
        );
        return if unloaded > 0 {
            FpsUnitActionOutcome::done(format!("已卸载 {unloaded} 名乘客"))
        } else {
            FpsUnitActionOutcome {
                consumed: true,
                message: Some("没有可卸载的乘客".to_string()),
                ..FpsUnitActionOutcome::default()
            }
        };
    }
    if category == EntityCategory::Aircraft
        || matches!(type_name.as_str(), "ORCA" | "BEAG")
    {
        return aircraft_rtb(sim, unit_id, rules, overlay_registry, effects);
    }
    let _ = target_id;
    FpsUnitActionOutcome::noop()
}

// ---------------------------------------------------------------------------
// Engineer
// ---------------------------------------------------------------------------

fn engineer_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("请对准要维修或占领的建筑".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some((target_owner, target_category, target_name)) = sim
        .substrate
        .entities
        .get(target_id)
        .map(|target| {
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
        && within_reach(sim, unit_id, target_id, REACH_3_0_CELLS_SQ)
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
            return FpsUnitActionOutcome::done("工程师已进入多功能步兵车（维修车）")
                .with_tracer(entity_tracer(sim, unit_id, target_id));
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
    if !within_reach(sim, unit_id, target_id, REACH_3_0_CELLS_SQ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("距离目标太远".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }

    let action = sim.engineer_building_action(unit_id, target_id, rules);
    let Some(action) = action else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑无法由工程师处理".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    match action {
        EngineerBuildingAction::Repair(true) => {
            let bridge_hut = sim
                .substrate
                .entities
                .get(target_id)
                .and_then(|entity| sim.object_type(entity.type_ref(), rules))
                .is_some_and(|object| object.bridge_repair_hut);
            if bridge_hut {
                let tracer = entity_tracer(sim, unit_id, target_id);
                match crate::sim::world::bridge_orchestrator::repair_from_engineer(
                    sim,
                    rules,
                    overlay_registry,
                    unit_id,
                    effects,
                ) {
                    Ok(true) => {
                        consume_entity(sim, unit_id, rules, overlay_registry, effects);
                        FpsUnitActionOutcome::done("工程师已修复桥梁").with_tracer(tracer)
                    }
                    Ok(false) => FpsUnitActionOutcome::done("桥梁无需维修"),
                    Err(_) => FpsUnitActionOutcome {
                        consumed: true,
                        message: Some("桥梁修复失败".to_string()),
                        ..FpsUnitActionOutcome::default()
                    },
                }
            } else {
                let tracer = entity_tracer(sim, unit_id, target_id);
                crate::sim::production::engineer_repair(sim, rules, target_id);
                consume_entity(sim, unit_id, rules, overlay_registry, effects);
                FpsUnitActionOutcome::done("工程师已修复建筑").with_tracer(tracer)
            }
        }
        EngineerBuildingAction::Repair(false) => FpsUnitActionOutcome::done("建筑无需维修"),
        EngineerBuildingAction::Capture => {
            let Some(capture_owner) = sim
                .substrate
                .entities
                .get(unit_id)
                .map(GameEntity::owner)
            else {
                return FpsUnitActionOutcome::noop();
            };
            let tracer = entity_tracer(sim, unit_id, target_id);
            sim.announce_building_capture(target_id, capture_owner, rules);
            sim.change_owner_with_rules(
                target_id,
                capture_owner,
                rules,
                overlay_registry,
                effects,
            );
            consume_entity(sim, unit_id, rules, overlay_registry, effects);
            FpsUnitActionOutcome::done("工程师已占领建筑").with_tracer(tracer)
        }
        EngineerBuildingAction::Damage if rules.ares_form() => {
            let (strength, share) = sim
                .substrate
                .entities
                .get(target_id)
                .and_then(|entity| sim.object_type(entity.type_ref(), rules))
                .map(|object| {
                    (
                        object.strength,
                        f64::from_bits(
                            rules.ares_building_globals().engineer_damage.bits(),
                        ),
                    )
                })
                .unwrap_or((0, 0.0));
            let damage = (f64::from(strength) * share).ceil() as i32;
            if damage > 0 {
                apply_c4_damage(
                    sim,
                    unit_id,
                    target_id,
                    damage,
                    rules,
                    overlay_registry,
                    effects,
                );
            }
            let tracer = entity_tracer(sim, unit_id, target_id);
            consume_entity(sim, unit_id, rules, overlay_registry, effects);
            FpsUnitActionOutcome {
                consumed: true,
                message: Some("工程师已破坏建筑".to_string()),
                tracer,
                new_attached_id: None,
                target_damage: (damage > 0).then_some((target_id, damage, damage >= strength)),
            }
        }
        // MultiEngineer off: a stock engineer enters and captures, as the
        // per-cell owner does at 0x519F44.
        EngineerBuildingAction::Damage => {
            let capture_owner = sim
                .substrate
                .entities
                .get(unit_id)
                .map(GameEntity::owner)
                .unwrap_or(actor_owner);
            sim.announce_building_capture(target_id, capture_owner, rules);
            sim.change_owner_with_rules(
                target_id,
                capture_owner,
                rules,
                overlay_registry,
                effects,
            );
            let tracer = entity_tracer(sim, unit_id, target_id);
            consume_entity(sim, unit_id, rules, overlay_registry, effects);
            FpsUnitActionOutcome::done("工程师已占领建筑").with_tracer(tracer)
        }
        EngineerBuildingAction::NoEnter => FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑当前无法进入".to_string()),
            ..FpsUnitActionOutcome::default()
        },
        EngineerBuildingAction::EnterHospital
        | EngineerBuildingAction::EnterGrinder => FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑需要特殊进入方式".to_string()),
            ..FpsUnitActionOutcome::default()
        },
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
    effects: FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("请对准要渗透的建筑或要伪装的步兵".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some((target_owner, target_category, target_spyable)) = sim
        .substrate
        .entities
        .get(target_id)
        .map(|target| {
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
        if !within_reach(sim, unit_id, target_id, REACH_4_0_CELLS_SQ) {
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
        if allied {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("不能伪装成己方步兵".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        if !within_reach(sim, unit_id, target_id, REACH_4_0_CELLS_SQ) {
            return FpsUnitActionOutcome {
                consumed: true,
                message: Some("距离目标太远".to_string()),
                ..FpsUnitActionOutcome::default()
            };
        }
        // `InfantryClass::DisguiseAs @ 0x00522700`: the spy wears the
        // target infantryman's own disguise (or its type and owner).
        sim.disguise_as(unit_id, Some(target_id), true, rules);
        let disguised = sim
            .substrate
            .entities
            .get(unit_id)
            .and_then(|spy| spy.disguise.as_ref())
            .is_some_and(|disguise| disguise.is_disguised());
        return if disguised {
            FpsUnitActionOutcome::done("间谍已取得伪装")
                .with_tracer(entity_tracer(sim, unit_id, target_id))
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

fn c4_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    type_name: &str,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some(target_id) = target_id else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("请对准要爆破的目标".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    let Some((target_owner, target_category, target_naval, target_strength)) = sim
        .substrate
        .entities
        .get(target_id)
        .map(|target| {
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

    // Tanya / E7 also destroy an enemy naval vessel at close range.
    if matches!(type_name, "TANY" | "E7")
        && target_category == EntityCategory::Unit
        && target_naval
        && !crate::sim::combat::combat_weapon::is_ally_by_object(
            Some(&sim.house_alliances),
            &sim.interner,
            saboteur_owner,
            target_owner,
        )
        && within_reach(sim, unit_id, target_id, REACH_2_0_CELLS_SQ)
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
            message: Some("已炸毁敌方舰船".to_string()),
            tracer,
            new_attached_id: None,
            target_damage: Some((target_id, strength, true)),
        };
    }

    if target_category != EntityCategory::Structure {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("C4 只能安放在建筑或 Tanya 的敌方舰船上".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !crate::sim::world::fps_specials_b::fps_c4_target_admits(
        sim,
        unit_id,
        target_id,
        rules,
    ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("该建筑无法安放 C4".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !within_reach(sim, unit_id, target_id, REACH_2_5_CELLS_SQ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("距离目标太远".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    // The FPS press is the arrival: stand the saboteur on the nearest
    // foundation cell and let `fps_plant_c4` run the per-cell owner.
    let Some(cell) = nearest_foundation_cell(sim, rules, unit_id, target_id) else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("找不到可安放 C4 的位置".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    };
    move_to_cell(sim, unit_id, cell);
    if sim.fps_plant_c4(unit_id, target_id, rules, overlay_registry, effects) {
        FpsUnitActionOutcome::done("C4 已安放")
            .with_tracer(entity_tracer(sim, unit_id, target_id))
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
    effects: FrameEffects<'_>,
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
            message: Some("请对准可驻守的建筑".to_string()),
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
    if !within_reach(sim, unit_id, target_id, REACH_2_5_CELLS_SQ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("距离目标太远".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    if !crate::sim::passenger::building_can_be_occupied_by(
        sim, rules, target_id, unit_id,
    ) {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("当前无法进入该建筑".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    let tracer = entity_tracer(sim, unit_id, target_id);
    match add_garrison_occupant(
        sim,
        rules,
        unit_id,
        target_id,
        overlay_registry,
        effects,
    ) {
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

fn transport_interact(
    sim: &mut Simulation,
    unit_id: u64,
    target_id: Option<u64>,
    type_name: &str,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    // NightHawk: land first, then load/unload on the next press.
    if type_name == "SHAD" && !sim.fps_air_landed() {
        sim.set_fps_air_landed(true);
        return FpsUnitActionOutcome::done("夜鹰已降落，再按 F 装卸");
    }
    let allows_vehicles = type_name == "LCRF";
    let cargo_count = sim
        .substrate
        .entities
        .get(unit_id)
        .and_then(|carrier| carrier.passenger_role().cargo())
        .map_or(0, |cargo| cargo.count());

    // Aimed passenger first, then a nearby one when the hold is empty.
    let aimed = target_id.filter(|&target| {
        target != unit_id
            && eligible_passenger(
                sim,
                rules,
                unit_id,
                target,
                allows_vehicles,
            )
            && within_reach(sim, unit_id, target, REACH_4_0_CELLS_SQ)
    });
    let candidate = aimed.or_else(|| {
        if cargo_count > 0 {
            return None;
        }
        nearest_eligible_passenger(
            sim,
            rules,
            unit_id,
            allows_vehicles,
            REACH_3_5_CELLS_SQ,
        )
    });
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

    if cargo_count > 0 {
        let unloaded = transport_unload_all(
            sim,
            unit_id,
            rules,
            overlay_registry,
            effects,
        );
        return if unloaded > 0 {
            FpsUnitActionOutcome::done(format!("已卸载 {unloaded} 名乘客"))
        } else {
            FpsUnitActionOutcome {
                consumed: true,
                message: Some("当前没有安全的卸载位置".to_string()),
                ..FpsUnitActionOutcome::default()
            }
        };
    }
    FpsUnitActionOutcome {
        consumed: true,
        message: Some("附近没有可装载的友军单位".to_string()),
        ..FpsUnitActionOutcome::default()
    }
}

fn eligible_passenger(
    sim: &Simulation,
    rules: &RuleSet,
    carrier_id: u64,
    passenger_id: u64,
    allows_vehicles: bool,
) -> bool {
    let Some(carrier) = sim.substrate.entities.get(carrier_id) else {
        return false;
    };
    let Some(passenger) = sim.substrate.entities.get(passenger_id) else {
        return false;
    };
    if !entity_is_usable(passenger)
        || passenger.passenger_role().is_inside_transport()
        || passenger.passenger_role().is_transport()
    {
        return false;
    }
    let allowed_category = match passenger.category() {
        EntityCategory::Infantry => true,
        EntityCategory::Unit => allows_vehicles,
        _ => false,
    };
    if !allowed_category {
        return false;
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
    allows_vehicles: bool,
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
            if id == carrier_id || !eligible_passenger(sim, rules, carrier_id, id, allows_vehicles) {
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

fn transport_unload_all(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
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
    effects: FrameEffects<'_>,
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
        overlay_registry,
        transport_id,
        route,
        |sim, passenger_id| {
            let Some(position) = find_exit_cell(
                sim,
                rules,
                passenger_id,
                transport_cell,
            ) else {
                return Err(DepartureFailure::Placement);
            };
            let reveal = exit_cell_position(
                sim,
                passenger_id,
                position.0,
                position.1,
                position.2,
            );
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
        let offset = (
            i32::from(found.0) - x,
            i32::from(found.1) - y,
        );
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
    effects: FrameEffects<'_>,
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
                && within_reach(sim, unit_id, target, REACH_5_0_CELLS_SQ)
        })
        .or_else(|| {
            nearest_entangled_friend(sim, dolphin_owner, unit_id, REACH_5_0_CELLS_SQ)
        });
    let Some(victim) = victim else {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("附近没有被乌贼缠住的友方舰船".to_string()),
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
        FrameEffects::default(),
    )
    .is_ok()
}

fn chrono_miner_return(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    effects: FrameEffects<'_>,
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
    let cell = crate::sim::world::fps_specials_a::fps_chrono_return_destination(
        sim, unit_id, rules,
    );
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
    let mut slots: std::collections::BTreeMap<
        crate::rules::tiberium_type::TiberiumTypeId,
        i32,
    > = std::collections::BTreeMap::new();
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
    let Some((category, type_name, object_ammo)) = sim
        .substrate
        .entities
        .get(id)
        .and_then(|entity| {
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
    if category != EntityCategory::Aircraft
        && !matches!(type_name.as_str(), "ORCA" | "BEAG")
    {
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
        return Err("弹药已耗尽，按 R 返航机场补给");
    }
    ammo.decrease_by(1);
    Ok(ammo.current())
}

fn aircraft_rtb(
    sim: &mut Simulation,
    unit_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let (cell, dock) = {
        let cell = sim.aircraft_find_nearest_friendly_airfield(unit_id, rules);
        let dock = sim
            .substrate
            .occupancy
            .first_building_on_layer(
                cell.0.max(0) as u16,
                cell.1.max(0) as u16,
                MovementLayer::Ground,
            )
            .or_else(|| {
                sim.aircraft_find_docking_bay(unit_id, rules, effects)
            });
        (cell, dock)
    };
    if cell == (0, 0) && dock.is_none() {
        return FpsUnitActionOutcome {
            consumed: true,
            message: Some("没有可用的友方机场".to_string()),
            ..FpsUnitActionOutcome::default()
        };
    }
    sim.substrate.set_aircraft_dock(unit_id, dock);
    let _ = sim.assign_destination_represented(
        unit_id,
        Some(NavTargetRef::cell(cell.0.max(0) as u16, cell.1.max(0) as u16)),
        rules,
        overlay_registry,
        effects,
    );
    let _ = sim.mission_queue_exact(
        unit_id,
        MissionId::from_known(MissionType::Enter),
        0,
        sim.session.binary_frame(),
        &LiveReadyInputProvider { rules },
    );
    let _ = sim.mission_commence_exact(unit_id, sim.session.binary_frame());
    sim.set_fps_air_landed(true);
    let refilled = sim
        .substrate
        .entities
        .get_mut(unit_id)
        .and_then(GameEntity::ammo_mut)
        .map(|ammo| {
            ammo.refill();
            ammo.current()
        });
    FpsUnitActionOutcome {
        consumed: true,
        message: Some(match refilled {
            Some(count) => format!("已返航机场并补满弹药（{count}）"),
            None => "已返航机场".to_string(),
        }),
        tracer: Some((
            entity_world(sim, unit_id),
            cell_world(cell.0.max(0) as u16, cell.1.max(0) as u16, 0.5),
            TRACER_COLOUR,
            true,
        )),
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
    let Some((category, can_disguise, disguise_when_still, already)) = sim
        .substrate
        .entities
        .get(unit_id)
        .and_then(|entity| {
            let object = sim.object_type(entity.type_ref(), rules)?;
            Some((
                entity.category(),
                object.can_disguise,
                object.disguise_when_still,
                entity
                    .disguise
                    .as_ref()
                    .is_some_and(|disguise| disguise.is_disguised()),
            ))
        })
    else {
        return;
    };
    if category != EntityCategory::Unit || !(can_disguise || disguise_when_still) {
        return;
    }
    let frame = sim.session.binary_frame();
    if is_moving || is_firing {
        if let Some(disguise) = sim
            .substrate
            .entities
            .get_mut(unit_id)
            .and_then(|entity| entity.disguise.as_mut())
        {
            disguise.clear_unit();
        }
        return;
    }
    if already || rules.general.default_mirage_disguises.is_empty() {
        return;
    }
    let last = rules.general.default_mirage_disguises.len() - 1;
    let picked = sim.scenario_rng.next_range_i32_inclusive(0, last as i32) as usize;
    let disguise_type = sim
        .interner
        .intern(&rules.general.default_mirage_disguises[picked]);
    sim.substrate.entities.note_look(unit_id);
    if let Some(entity) = sim.substrate.entities.get_mut(unit_id) {
        entity
            .disguise_mut(frame)
            .acquire(frame, Some(disguise_type), None);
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
    effects: FrameEffects<'_>,
) -> u32 {
    let Some((cell, layer, capability)) = sim
        .substrate
        .entities
        .get(vehicle_id)
        .map(|vehicle| {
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
        })
    else {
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
        let kills = crate::sim::movement::bump_crush::select_crush_victims(
            &[victim],
            &sim.substrate.entities,
            vehicle_id,
            &sim.house_alliances,
            &sim.interner,
            (coord.x, coord.y),
            capability,
            frame,
        );
        if !kills.contains(&victim) {
            continue;
        }
        let crusher_location = sim
            .substrate
            .entities
            .get(vehicle_id)
            .map(|vehicle| {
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
            UninitContext::new(rules, overlay_registry).with_effects(effects),
        );
        sim.apply_lifecycle_request(
            LifecycleRequest::Uninit {
                stable_id: victim,
                reason: UninitReason::Crush,
            },
            rules,
            overlay_registry,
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
    effects: FrameEffects<'_>,
) -> Option<FpsUnitActionOutcome> {
    let (type_name, has_manager) = sim
        .substrate
        .entities
        .get(ship_id)
        .map(|ship| {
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
                Some(
                    object.underwater
                        || sim
                            .interner
                            .resolve(target.type_ref())
                            .eq_ignore_ascii_case("SUB")
                        || sim
                            .interner
                            .resolve(target.type_ref())
                            .eq_ignore_ascii_case("BSUB"),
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
        return Some(FpsUnitActionOutcome {
            consumed: true,
            message: Some("没有可用目标".to_string()),
            ..FpsUnitActionOutcome::default()
        });
    }
    crate::sim::spawn_manager::commit_spawn_manager_pool(
        sim,
        ship_id,
        rules,
        effects,
    );
    let before = sim
        .substrate
        .entities
        .get(ship_id)
        .and_then(|ship| ship.spawn_manager.as_ref())
        .map_or(0, |manager| manager.count_docked_spawns());
    if let Some(manager) = sim
        .substrate
        .entities
        .get_mut(ship_id)
        .and_then(|ship| ship.spawn_manager.as_mut())
    {
        manager.set_target(target);
    }
    crate::sim::spawn_manager::spawn_manager_ai(
        sim,
        rules,
        ship_id,
        effects.overlay_registry(),
        effects,
    );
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
    } else if carrier {
        "机库正在补给，暂时无法起飞".to_string()
    } else {
        "反潜机正在补给，暂时无法起飞".to_string()
    };
    let tracer = tracer_from_ship(sim, ship_id, target_id, aim_cell);
    Some(FpsUnitActionOutcome {
        consumed: launched > 0,
        message: Some(message),
        tracer,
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
    effects: FrameEffects<'_>,
) -> FpsUnitActionOutcome {
    let Some((category, object_undeploys_into, cell, is_mcv)) = sim
        .substrate
        .entities
        .get(unit_id)
        .and_then(|entity| {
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
        let _ = sim.mission_commence_exact(unit_id, sim.session.binary_frame());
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
        if !sim.undeploy_building(unit_id, rules, overlay_registry, effects) {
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

fn within_reach(sim: &Simulation, a: u64, b: u64, reach_sq: i64) -> bool {
    let Some((a, b)) = sim
        .substrate
        .entities
        .get(a)
        .zip(sim.substrate.entities.get(b))
    else {
        return false;
    };
    let first = ground_pose::position_world_coord(&a.position);
    let second = ground_pose::position_world_coord(&b.position);
    let dx = i64::from(first.x) - i64::from(second.x);
    let dy = i64::from(first.y) - i64::from(second.y);
    dx * dx + dy * dy <= reach_sq
}

fn consume_entity(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
) {
    let context = UninitContext::new(rules, overlay_registry).with_effects(effects);
    sim.dispatch_object_tag_event(id, 48, Some(id), None, context);
    sim.uninit_with_context(id, context);
}

fn apply_c4_damage(
    sim: &mut Simulation,
    attacker: u64,
    target: u64,
    damage: i32,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    effects: FrameEffects<'_>,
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

fn nearest_foundation_cell(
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

fn move_to_cell(sim: &mut Simulation, unit_id: u64, cell: (u16, u16)) {
    let Some(old) = sim
        .substrate
        .entities
        .get(unit_id)
        .map(|entity| (entity.position.rx(), entity.position.ry()))
    else {
        return;
    };
    if let Some(entity) = sim.substrate.entities.get_mut(unit_id) {
        entity.position.put_world_xy([
            i32::from(cell.0) * 256 + 128,
            i32::from(cell.1) * 256 + 128,
        ]);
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

fn tracer_from_ship(
    sim: &Simulation,
    ship_id: u64,
    target_id: Option<u64>,
    aim_cell: Option<(u16, u16)>,
) -> Option<([f32; 3], [f32; 3], [f32; 3], bool)> {
    let start = entity_world(sim, ship_id);
    let end = target_id
        .map(|target| entity_world(sim, target))
        .or_else(|| aim_cell.map(|(rx, ry)| cell_world(rx, ry, 0.5)))?;
    Some((start, end, TRACER_COLOUR, true))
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
Spawns=ASW
SpawnsNumber=1
[CARRIER]
Strength=800
Armor=heavy
Speed=4
Naval=yes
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
[ASW]
Strength=80
Armor=light
Speed=10
Ammo=1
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
Damage=100
ROF=60
Range=10
Projectile=Invisible
Warhead=SA
[Squid]
Damage=10
ROF=60
Range=3
Projectile=Invisible
Warhead=SquidWH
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert!(is_consumed(&sim, spy), "a spy is spent on infiltration");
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
            FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        let russian = sim.interner.intern("Russians");
        let spy = sim.substrate.entities.get(spy).expect("spy survives");
        assert!(
            spy.disguise
                .as_ref()
                .is_some_and(|disguise| disguise.is_disguised()),
            "the spy wears the target's look"
        );
        assert_eq!(
            spy.disguise.as_ref().and_then(|disguise| disguise.house()),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            FrameEffects::default(),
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
            Err("弹药已耗尽，按 R 返航机场补给")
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
                .disguise
                .as_ref()
                .is_some_and(|disguise| disguise.is_disguised())
        );
        fps_step_mirage_disguise(&mut sim, mirage, true, false, &rules);
        assert!(
            !sim.substrate
                .entities
                .get(mirage)
                .unwrap()
                .disguise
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
        let gi = spawn(&mut sim, &rules, "GI", "Russians", 10, 10);
        assert_eq!(
            fps_step_vehicle_crush(
                &mut sim,
                tank,
                &rules,
                Some(&registry),
                FrameEffects::default()
            ),
            1
        );
        assert!(is_consumed(&sim, gi));

        let shielded_tank = spawn(&mut sim, &rules, "MTNK", "Americans", 12, 12);
        let ggi = spawn(&mut sim, &rules, "GGI", "Russians", 12, 12);
        sim.substrate
            .entities
            .get_mut(ggi)
            .unwrap()
            .set_infantry_deploy_crush_immunity(1);
        assert_eq!(
            fps_step_vehicle_crush(
                &mut sim,
                shielded_tank,
                &rules,
                Some(&registry),
                FrameEffects::default()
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
                FrameEffects::default(),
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
                FrameEffects::default(),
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
            FrameEffects::default(),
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
    fn dolphin_frees_a_friendly_vessel_from_a_squid() {
        let (mut sim, rules, registry) = scene();
        let dolphin = spawn(&mut sim, &rules, "DLPH", "Americans", 10, 10);
        let victim = spawn(&mut sim, &rules, "DEST", "Americans", 11, 10);
        let squid = spawn(&mut sim, &rules, "SQD", "Russians", 12, 10);
        sim.parasite_attach(
            squid,
            Some(victim),
            &rules,
            FrameEffects::default(),
        );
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
            FrameEffects::default(),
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
            FrameEffects::default(),
        );
        assert!(outcome.consumed, "{outcome:?}");
        assert!(outcome.message.is_some());
    }
}