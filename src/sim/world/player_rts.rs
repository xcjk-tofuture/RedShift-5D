//! Local RTS delegation uses the same House queues and movement orders as
//! manual play. The controller is independent of House identity and FPS input.
//!
//! The four player orders are separate squad tasks, not one global mode:
//! - [`RtsDirective::Attack`] drives only [`SquadRole::Attack`], and keeps
//!   home and mining-line guards in place.
//! - [`RtsDirective::Defend`] answers live threats near the base, refineries,
//!   or miners with the nearest capable squad; it never recalls the whole map.
//! - [`RtsDirective::Guard`] is the always-on patrol/guard behaviour: home
//!   guards and patrols keep their posts even while attack or rally runs.
//! - [`RtsDirective::Rally`] moves only the mobile half; a rally onto the
//!   FPS-controlled unit in cooperative play makes them follow and protect it.
//!
//! [`Simulation::fps_controlled_entity`] is never ordered, never assigned a
//! squad and never admitted as an attack/rally recipient; releasing it through
//! `restore_rts_unit_control` only drops its stale bookkeeping, so the next
//! pass may schedule it normally.
//!
//! Economy handoff: [`Simulation::delegated_economy_expansion`] reads the
//! reservation `ai_economy_expansion` set for this pass, so
//! [`Simulation::delegated_production`] saves for a replacement harvester,
//! refinery, war factory or expansion MCV before it queues anything else.
//! Refineries ready for placement first use the expansion's planned ore site.
//! [`Simulation::rts_economy_support_points`] is the read side: refineries and
//! miners, with a miner flagged when it is idle, damaged, or standing off ore,
//! plus the ore cell of a `RouteBlocked` economy, so the guard planner puts its
//! post on the mining line and clears the blocked route.

use std::collections::BTreeMap;

use crate::map::entities::EntityCategory;
use crate::rules::object_type::{FactoryType, ObjectType};
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::ai_base_building::expansion::{self, BudgetPlan, ExpansionPhase};
use crate::sim::ai_base_site::{SiteKey, find_base_building_site};
use crate::sim::ai_unit_choice::UnitChoiceKind;
use crate::sim::combat::TargetKind;
use crate::sim::command::{Command, CommandEnvelope};
use crate::sim::game_entity::GameEntity;
use crate::sim::intern::InternedId;
use crate::sim::miner::MinerState;
use crate::sim::mission::MissionType;
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::occupancy::CellObjectMember;
use crate::sim::production::{self, ProductionCategory};
use crate::sim::scenario_session::ScenarioGameMode;

use super::{FrameEffects, Simulation};

#[path = "player_rts_squads.rs"]
mod squads;

use squads::{MobileMode, SquadAssignment, SquadRole, UnitFacts};

/// Frames between delegation passes.
const RTS_PASS_FRAMES: u64 = 15;
/// Commands one pass may emit, shared round-robin across the active tasks.
const RTS_ORDERS_PER_PASS: usize = 16;
/// An enemy this close to a defended asset, the base anchor, or an owned
/// object it is attacking is a defend threat.
const DEFEND_RADIUS: u32 = 14;
/// A guard or patrol unit engages a threat this close to its post.
const INTERCEPT_RADIUS: u32 = 10;
/// Precision strike cell assault zone radius.
const STRIKE_ZONE_RADIUS: u32 = 12;
/// Occupy zone hold and engagement radii.
const OCCUPY_HOLD_RADIUS: u32 = 6;
const OCCUPY_ENGAGE_RADIUS: u32 = 12;
/// Area defense zone hold and counterattack radii.
const AREA_DEFENSE_HOLD_RADIUS: u32 = 6;
const AREA_DEFENSE_ENGAGE_RADIUS: u32 = 16;
/// Minimum wave sizes for Autonomous strike teams vs full Planned assaults.
const AUTO_STRIKE_MIN: usize = 4;
const PLANNED_WAVE_MIN: usize = 6;
/// Defenders per threat, before the available-capability limit.
const DEFENDERS_PER_THREAT: usize = 4;
/// Threats and free-hunt objectives considered per pass; nearest first, so a
/// 20,000-unit map does not turn one pass into an all-pairs scan.
const MAX_THREATS: usize = 16;
const MAX_ATTACK_OBJECTIVES: usize = 32;
/// A following unit re-issues its move once the escorted unit moves this far.
const FOLLOW_REISSUE_CELLS: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtsTarget {
    Entity(u64),
    Cell { rx: u16, ry: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtsDirective {
    /// Alt+1: 自主作战 — AI 自主发展、进攻与防守
    Autonomous,
    /// Alt+2: 指定攻击 — 攻击准星/光标指定的敌方目标
    PrecisionStrike(RtsTarget),
    /// Alt+3: 计划进攻 — 集结兵力后发动进攻
    PlannedAttack,
    /// Alt+4: 区域驻守 — 前往指定区域，占领并驻守
    Occupy(RtsTarget),
    /// Alt+5: 跟随支援 — 跟随玩家并协同作战（None 时始终跟随当前受控单位）
    Escort(Option<u64>),
    /// Alt+6: 区域防御 — 围绕指定区域组织防御、增援和反击
    AreaDefense(RtsTarget),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttackMode {
    /// Alt+1: stage a small strike group before pushing exposed enemy targets.
    Hunt { launched: bool, target: Option<u64> },
    /// Alt+2: strike the specific named target or coordinate.
    Precision(RtsTarget),
    /// Alt+3: stage attack squads into a full wave before pushing out.
    Planned { launched: bool, target: Option<u64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReserveMode {
    /// Alt+4: assault into and guard the specified zone.
    Occupy(RtsTarget),
    /// Alt+5: follow and fight alongside the player unit (`None` tracks `fps_controlled_entity`).
    Escort(Option<u64>),
    /// Alt+6: reinforce and counterattack around the defended zone.
    AreaDefense(RtsTarget),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuedTask {
    Evacuate,
    DeployInfantry,
    Guard,
    Intercept,
    Attack,
    Defend,
    Occupy,
    Escort,
    Reinforce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IssuedOrder {
    task: IssuedTask,
    objective: Option<u64>,
    post: Option<(u16, u16)>,
}

/// One order selected for this pass, before the shared 16-command budget.
struct PlannedOrder {
    unit: u64,
    task: IssuedTask,
    objective: Option<u64>,
    post: Option<(u16, u16)>,
    command: Command,
}

/// A live enemy that threatens the base, a refinery, a miner, or an owned
/// object it is already attacking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RtsThreat {
    id: u64,
    rx: u16,
    ry: u16,
    airborne: bool,
    health: i32,
}

/// A free-hunt candidate. Mobile objects sort before structures, as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RtsObjective {
    id: u64,
    rx: u16,
    ry: u16,
    mobile: bool,
}

/// Positions the squad planner covers, derived from the live roster each pass.
struct SquadGeometry {
    anchor: (u16, u16),
    defensive: Vec<(u16, u16)>,
    patrol: Vec<(u16, u16)>,
}

/// One refinery or miner the economy agent (or the guard planner) can ask
/// about. `needs_escort` marks a miner that is idle/holding, off ore, or
/// damaged, so guard posts prefer the mining line over a static choke point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RtsEconomySupportPoint {
    pub entity_id: u64,
    pub rx: u16,
    pub ry: u16,
    pub refinery: bool,
    pub needs_escort: bool,
}

#[derive(Clone)]
pub(super) struct PlayerRts {
    owner: InternedId,
    /// The last player-visible tactical mode. It drives both HUD state and how
    /// the autonomous, attack, escort, occupy, and area-defense squads run.
    directive: Option<RtsDirective>,
    attack: Option<AttackMode>,
    defend: bool,
    reserve: Option<ReserveMode>,
    /// Deterministic role/post of every owned mobile combat unit this pass.
    squads: BTreeMap<u64, SquadAssignment>,
    /// Defender -> threat assignments retained between passes.
    defenders: BTreeMap<u64, u64>,
    /// What each unit was last ordered to do, used to avoid re-issuing the
    /// same order every 15 frames.
    ordered: BTreeMap<u64, IssuedOrder>,
    /// A player issued an explicit directive since delegation began. Before
    /// that, only idle guards are retasked, so auto play never interrupts a
    /// manual order the player issued before delegating.
    explicit: bool,
    next_visit: u64,
    /// Consecutive passes where a finished ready building had no placeable cell
    /// (`[0]` = Building tab, `[1]` = Defense tab).
    building_place_stalls: [u8; 2],
}

impl Simulation {
    fn delegable_rts_owner(&self) -> Option<InternedId> {
        if self.session.game_mode() != ScenarioGameMode::Skirmish
            || self.session.watcher()
            || self.replaying_recorded_commands
        {
            return None;
        }
        let owner = self.session.current_house()?;
        let house = self.houses.get(&owner)?;
        (house.is_controlled_by_human(true)
            && !house.multiplay_passive()
            && !house.is_defeated()
            && !house.has_lost()
            && !house.has_won()
            && !house.is_to_die()
            && !self.session.is_observer_house(owner))
        .then_some(owner)
    }

    pub fn player_rts_delegation_available(&self) -> bool {
        self.delegable_rts_owner().is_some()
    }

    pub fn player_rts_delegated(&self) -> bool {
        self.player_rts
            .as_ref()
            .is_some_and(|controller| self.delegable_rts_owner() == Some(controller.owner))
    }

    pub(crate) fn player_rts_owns(&self, owner: InternedId) -> bool {
        self.player_rts_delegated()
            && self
                .player_rts
                .as_ref()
                .is_some_and(|controller| controller.owner == owner)
    }

    pub fn active_player_rts_directive(&self) -> Option<RtsDirective> {
        let rts = self.player_rts.as_ref()?;
        let directive = rts.directive.unwrap_or(RtsDirective::Autonomous);
        (self.delegable_rts_owner() == Some(rts.owner)
            && self.rts_directive_target_is_valid(rts.owner, directive))
        .then_some(directive)
    }

    /// Changing the controller only changes who may issue new orders.
    pub fn set_player_rts_delegated(&mut self, delegated: bool) -> bool {
        if !delegated {
            self.player_rts = None;
            return true;
        }
        let Some(owner) = self.delegable_rts_owner() else {
            return false;
        };
        if self
            .player_rts
            .as_ref()
            .is_none_or(|rts| rts.owner != owner)
        {
            self.player_rts = Some(PlayerRts {
                owner,
                directive: None,
                attack: None,
                defend: false,
                reserve: None,
                squads: BTreeMap::new(),
                defenders: BTreeMap::new(),
                ordered: BTreeMap::new(),
                explicit: false,
                next_visit: self.session.tick(),
                building_place_stalls: [0, 0],
            });
        }
        true
    }

    /// Set the player-visible tactical mode and reset conflicting squad tasks.
    pub fn set_player_rts_directive(&mut self, directive: RtsDirective) -> bool {
        let Some(owner) = self.delegable_rts_owner() else {
            return false;
        };
        if !self.rts_directive_target_is_valid(owner, directive) {
            return false;
        }
        let Some(controller) = self.player_rts.as_mut().filter(|rts| rts.owner == owner) else {
            return false;
        };
        controller.directive = Some(directive);
        controller.explicit = true;
        controller.ordered.clear();
        controller.defenders.clear();
        match directive {
            RtsDirective::Autonomous => {
                controller.attack = Some(AttackMode::Hunt {
                    launched: false,
                    target: None,
                });
                controller.defend = true;
                controller.reserve = None;
            }
            RtsDirective::PrecisionStrike(target) => {
                controller.attack = Some(AttackMode::Precision(target));
                controller.defend = true;
                controller.reserve = None;
            }
            RtsDirective::PlannedAttack => {
                controller.attack = Some(AttackMode::Planned {
                    launched: false,
                    target: None,
                });
                controller.defend = true;
                controller.reserve = None;
            }
            RtsDirective::Occupy(target) => {
                controller.attack = None;
                controller.defend = true;
                controller.reserve = Some(ReserveMode::Occupy(target));
            }
            RtsDirective::Escort(unit) => {
                controller.attack = None;
                controller.defend = true;
                controller.reserve = Some(ReserveMode::Escort(unit));
            }
            RtsDirective::AreaDefense(target) => {
                controller.attack = None;
                controller.defend = true;
                controller.reserve = Some(ReserveMode::AreaDefense(target));
            }
        }
        controller.next_visit = self.session.tick();
        true
    }

    /// Return to autonomous play: clears explicit overrides so
    /// [`Self::active_player_rts_directive`] reports [`RtsDirective::Autonomous`].
    pub fn clear_player_rts_directive(&mut self) {
        if let Some(controller) = &mut self.player_rts {
            controller.directive = None;
            controller.attack = None;
            controller.defend = false;
            controller.reserve = None;
            controller.defenders.clear();
            controller.ordered.clear();
            controller.next_visit = self.session.tick();
        }
    }

    /// The FPS unit is released; drop only our bookkeeping. The next pass
    /// reclassifies the unit from the live roster unless it is still piloted.
    pub(super) fn restore_rts_unit_control(&mut self, id: u64) {
        if let Some(controller) = &mut self.player_rts {
            controller.ordered.remove(&id);
            controller.squads.remove(&id);
            controller.defenders.remove(&id);
        }
    }

    /// Whether [`Self::set_player_rts_directive`] would take `directive` now.
    pub fn player_rts_directive_admits(&self, directive: RtsDirective) -> bool {
        self.delegable_rts_owner().is_some_and(|owner| {
            self.player_rts
                .as_ref()
                .is_some_and(|rts| rts.owner == owner)
                && self.rts_directive_target_is_valid(owner, directive)
        })
    }

    fn rts_directive_target_is_valid(&self, owner: InternedId, directive: RtsDirective) -> bool {
        match directive {
            RtsDirective::Autonomous | RtsDirective::PlannedAttack => true,
            RtsDirective::PrecisionStrike(RtsTarget::Entity(id)) => {
                self.substrate.entities.get(id).is_some_and(|actor| {
                    self.order_actor_admits(id)
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, owner, actor.owner())
                        && self
                            .houses
                            .get(&actor.owner())
                            .is_none_or(|house| !house.multiplay_passive())
                })
            }
            RtsDirective::PrecisionStrike(RtsTarget::Cell { rx, ry })
            | RtsDirective::Occupy(RtsTarget::Cell { rx, ry })
            | RtsDirective::AreaDefense(RtsTarget::Cell { rx, ry }) => {
                self.map_cell_in_bounds((rx as i16, ry as i16))
            }
            RtsDirective::Occupy(RtsTarget::Entity(id))
            | RtsDirective::AreaDefense(RtsTarget::Entity(id)) => {
                self.substrate.entities.get(id).is_some_and(|actor| {
                    self.order_actor_admits(id)
                        && self.map_cell_in_bounds((actor.position.rx() as i16, actor.position.ry() as i16))
                })
            }
            RtsDirective::Escort(unit) => {
                let target_id = unit.or(self.fps_controlled_entity);
                target_id.is_some_and(|id| {
                    self.substrate.entities.get(id).is_some_and(|actor| {
                        actor.lifecycle.object_alive()
                            && actor.health.current() > 0
                            && (actor.owner() == owner || self.fps_controlled_entity == Some(id))
                    })
                })
            }
        }
    }

    pub(super) fn update_player_rts(
        &mut self,
        rules: &RuleSet,
        owner: InternedId,
        registry: Option<&OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
        generated: &mut Vec<CommandEnvelope>,
    ) {
        let Some(mut rts) = self.player_rts.take_if(|rts| rts.owner == owner) else {
            return;
        };
        if self.delegable_rts_owner() != Some(owner) {
            return;
        }
        let now = self.session.tick();
        if rts.next_visit <= now {
            rts.next_visit = now.saturating_add(RTS_PASS_FRAMES);
            let execute = now.saturating_add(1);
            let mut send = |payload| generated.push(CommandEnvelope::new(owner, execute, payload));
            let mut stalls = rts.building_place_stalls;
            self.delegated_production(owner, rules, registry, effects, &mut stalls, &mut send);
            rts.building_place_stalls = stalls;
            self.delegated_combat(&mut rts, rules, &mut send);
        }
        self.player_rts = Some(rts);
    }

    fn delegated_production(
        &mut self,
        owner: InternedId,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
        building_place_stalls: &mut [u8; 2],
        mut send: impl FnMut(Command),
    ) {
        let expansion_owns_mcv = matches!(
            expansion::phase(self, owner),
            ExpansionPhase::AwaitMcv { .. }
                | ExpansionPhase::McvOutbound { .. }
                | ExpansionPhase::NewBase { .. }
        );
        let house = &self.houses[&owner];
        let has_conyard = !house.build_const_order().is_empty();
        if !has_conyard {
            if expansion_owns_mcv {
                // The expansion state machine produces, moves and deploys its
                // own MCV. Deploying it here as the base maker would fight
                // that state machine; still run the director so it can drive
                // the MCV to its site when no yard remains.
                expansion::delegated_economy_tick(self, rules, owner, registry);
            } else if let Some((mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, yard)) =
                self.pending_deploy_mcv_site(owner, rules)
            {
                let (has_movable_blocker, has_immovable_blocker) = self.classify_mcv_site_blockers(
                    owner,
                    mcv_id,
                    (ox, oy, w, h),
                    yard,
                    rules,
                    registry,
                );
                if has_immovable_blocker {
                    let already_moving = self
                        .substrate
                        .entities
                        .get(mcv_id)
                        .and_then(|actor| actor.navigation.nav_com())
                        .is_some();
                    if !already_moving
                        && let Some((tx, ty)) = self.find_nearby_deployable_mcv_cell(
                            mcv_id,
                            (mcv_rx, mcv_ry),
                            yard,
                            rules,
                            registry,
                        )
                    {
                        send(Command::Move {
                            entity_id: mcv_id,
                            target_rx: tx,
                            target_ry: ty,
                        });
                    }
                } else if !has_movable_blocker {
                    send(Command::DeployMcv { entity_id: mcv_id });
                }
            }
        } else if house.base_plan().nodes().is_empty() {
            self.initialize_house_base_from_build_const(owner, rules, registry, effects);
        }
        let owner_name = self.interner.resolve(owner).to_owned();
        // Auto-repair damaged structures when credits are healthy, capped per pass.
        if production::credits_for_owner(self, &owner_name) >= 600 {
            let mut repaired = 0usize;
            for actor in self.substrate.entities.values() {
                if actor.owner() != owner
                    || actor.category() != EntityCategory::Structure
                    || actor.building.repairing.is_on()
                    || !self.order_actor_admits(actor.stable_id())
                {
                    continue;
                }
                if let Some(ty) = self.entity_object_type(actor, rules)
                    && actor.health.current() * 10 < ty.strength * 9
                {
                    send(Command::ToggleRepair {
                        entity_id: actor.stable_id(),
                    });
                    repaired += 1;
                    if repaired >= 2 {
                        break;
                    }
                }
            }
        }
        // Flush any completed mobile production waiting at a factory door so
        // headless simulations and busy factory doors never stall at stage 54.
        for category in [
            ProductionCategory::Infantry,
            ProductionCategory::Vehicle,
            ProductionCategory::Aircraft,
            ProductionCategory::Ship,
        ] {
            if self
                .production
                .factories()
                .view(owner, category)
                .and_then(|slot| slot.complete_object())
                .is_some()
            {
                send(Command::PlaceProducedMobile { category });
            }
        }
        let ready_buildings = production::ready_buildings_for_owner(self, rules, &owner_name);
        let has_ready_main = ready_buildings
            .iter()
            .any(|b| b.queue_category != ProductionCategory::Defense);
        let has_ready_def = ready_buildings
            .iter()
            .any(|b| b.queue_category == ProductionCategory::Defense);
        if !has_ready_main {
            building_place_stalls[0] = 0;
        }
        if !has_ready_def {
            building_place_stalls[1] = 0;
        }
        if !ready_buildings.is_empty() {
            for building in ready_buildings {
                let stall_idx = usize::from(building.queue_category == ProductionCategory::Defense);
                let name = self.interner.resolve(building.type_id);
                let Some(ty) = rules.object(name) else {
                    continue;
                };
                // A refinery the expansion director queued goes to its planned
                // ore site first. The ordinary plan site remains the fallback when
                // the expansion site is out of bounds or out of the build area.
                let planned = (ty.resource_destination || is_refinery_building(rules, ty))
                    .then(|| expansion::planned_refinery_site(self, owner))
                    .flatten()
                    .filter(|&(x, y)| {
                        self.map_cell_in_bounds((x as i16, y as i16))
                            && production::is_within_build_area(self, rules, &owner_name, ty, x, y)
                    });
                let primary_site = match planned {
                    Some((x, y)) => (x as i16, y as i16),
                    None => find_base_building_site(self, rules, owner, ty, SiteKey::Ordinary, registry),
                };
                let valid_site = |site: (i16, i16)| {
                    site != (0, 0)
                        && self.map_cell_in_bounds(site)
                        && production::is_within_build_area(
                            self,
                            rules,
                            &owner_name,
                            ty,
                            site.0 as u16,
                            site.1 as u16,
                        )
                        && crate::sim::build_site::can_place_building_at(
                            self, rules, registry, ty, site, None, None, None,
                        )
                };
                let chosen_site = if is_defense_turret(rules, ty) {
                    self.find_fallback_building_site(owner, &owner_name, ty, rules, registry, true)
                        .or_else(|| valid_site(primary_site).then_some(primary_site))
                } else if valid_site(primary_site) {
                    Some(primary_site)
                } else {
                    self.find_fallback_building_site(owner, &owner_name, ty, rules, registry, false)
                };
                if let Some((x, y)) = chosen_site {
                    building_place_stalls[stall_idx] = 0;
                    // Match the placed building to its native plan node. The
                    // actual PLACE receiver still validates the foundation.
                    if let Some(index) = rules.building_type_index(name)
                        && let Some(node) =
                            crate::sim::ai_base_building::find_node(self, rules, owner, index, registry)
                    {
                        self.houses
                            .get_mut(&owner)
                            .unwrap()
                            .base_plan_mut()
                            .assign_site(
                                node,
                                crate::sim::base_plan::pack_base_plan_cell(i32::from(x), i32::from(y)),
                            );
                    }
                    send(Command::PlaceReadyBuilding {
                        type_id: building.type_id,
                        rx: x as u16,
                        ry: y as u16,
                    });
                } else {
                    building_place_stalls[stall_idx] =
                        building_place_stalls[stall_idx].saturating_add(1);
                    if building_place_stalls[stall_idx] >= 3 {
                        building_place_stalls[stall_idx] = 0;
                        send(Command::CancelProductionByType {
                            type_id: building.type_id,
                            all: false,
                        });
                    }
                }
            }
        }

        // Pull from stock AI choices, but supersede wall clutter with a clean
        // RTS build order (Power -> Refinery -> Barracks -> War Factory ->
        // Radar -> Battle Lab -> Expansion), while building turret defenses in
        // parallel on the `ProductionCategory::Defense` factory slot.
        crate::sim::ai_base_building::choose_building(self, rules, owner, registry);
        let economy_budget = self.delegated_economy_expansion(owner, rules);
        let house = &self.houses[&owner];
        let tracking = house.tracking();
        let war_factories = tracking.war_factories();
        let gatherers = tracking.resource_gatherers();
        let (power_out, power_drain, blackout) = self
            .power_states
            .get(&owner)
            .map_or((0, 0, false), |power| {
                (
                    power.total_output(),
                    power.total_drain(),
                    power.blackout_remaining(self.session.binary_frame()) > 0,
                )
            });
        let power_short = power_drain > power_out || blackout;
        let bld_counts = self.delegated_building_snapshot(owner, rules);
        let refineries = tracking
            .resource_destinations()
            .max(i32::try_from(bld_counts.refineries).unwrap_or(i32::MAX));
        let queued_power_drain: i32 = [ProductionCategory::Building, ProductionCategory::Defense]
            .into_iter()
            .filter_map(|cat| {
                self.production
                    .factories()
                    .view(owner, cat)
                    .and_then(|s| s.object.as_ref().map(|o| o.type_id))
                    .and_then(|type_id| rules.object(self.interner.resolve(type_id)))
            })
            .map(|ty| (-ty.power).max(0))
            .sum();
        let power_headroom = power_out - power_drain - queued_power_drain;
        let min_headroom = if bld_counts.radars >= 1 { 100 } else { 50 };
        let power_low_headroom = refineries >= 1 && power_headroom < min_headroom;
        let building_type = house.ai_production().building_choice();
        let building_name = rules
            .building_type_at(building_type)
            .map(|ty| ty.id.as_str());
        let choices = production::build_options_for_owner(self, rules, &owner_name);
        let money = production::credits_for_owner(self, &owner_name);
        let mut spendable = money;
        let can_queue = |sim: &Self, category| {
            sim.production
                .factories()
                .view(owner, category)
                .is_none_or(|slot| slot.object.is_none())
        };
        let building_slot_idle = has_conyard && can_queue(self, ProductionCategory::Building);
        let defense_slot_idle = has_conyard && can_queue(self, ProductionCategory::Defense);
        let non_wall_building = |option: &&production::BuildOption| {
            option.queue_category == ProductionCategory::Building
                && option.enabled
                && !option.at_build_limit
                && rules
                    .object(self.interner.resolve(option.type_id))
                    .is_some_and(|ty| !ty.wall && !ty.gate && !ty.naval)
        };
        let eligible_defense_option = |option: &&production::BuildOption| {
            matches!(
                option.queue_category,
                ProductionCategory::Defense | ProductionCategory::Building
            ) && option.enabled
                && !option.at_build_limit
                && rules
                    .object(self.interner.resolve(option.type_id))
                    .is_some_and(|ty| is_defense_turret(rules, ty))
        };
        let eligible_building = choices
            .iter()
            .filter(non_wall_building)
            .find(|option| building_name == Some(self.interner.resolve(option.type_id)));
        let best_building = |pred: &dyn Fn(&ObjectType) -> i32| {
            choices
                .iter()
                .filter(non_wall_building)
                .filter_map(|option| {
                    let ty = rules.object(self.interner.resolve(option.type_id))?;
                    let score = pred(ty);
                    (score > 0).then_some((score, option))
                })
                .max_by_key(|&(score, opt)| (score, -opt.cost, opt.type_id))
                .map(|(_, opt)| opt)
        };
        let power_opt = best_building(&|ty| ty.power);
        let refinery_opt = best_building(&|ty| i32::from(is_refinery_building(rules, ty)));
        let barracks_opt = best_building(&|ty| {
            i32::from(ty.factory_type() == Some(FactoryType::InfantryType))
        });
        let war_factory_opt = best_building(&|ty| i32::from(ty.weapons_factory));
        let radar_opt = best_building(&|ty| {
            if ty.radar && ty.factory_type() == Some(FactoryType::AircraftType) {
                3
            } else if ty.radar {
                2
            } else if ty.factory_type() == Some(FactoryType::AircraftType) {
                1
            } else {
                0
            }
        });
        let airfield_opt =
            best_building(&|ty| i32::from(ty.factory_type() == Some(FactoryType::AircraftType)));
        let tech_opt = best_building(&|ty| i32::from(is_tech_center(rules, ty)));

        let base_center = house.base_plan_center();
        let (enemy_near_base, enemy_air_exists) = {
            let mut near_base = false;
            let mut air_exists = false;
            for actor in self.substrate.entities.values() {
                if actor.owner() == owner
                    || !self.order_actor_admits(actor.stable_id())
                    || self
                        .house_alliances
                        .is_allied(&self.interner, owner, actor.owner())
                    || self.houses.get(&actor.owner()).is_none_or(|h| {
                        h.is_defeated() || h.multiplay_passive() || h.is_to_die() || h.has_lost()
                    })
                {
                    continue;
                }
                if actor.category() == EntityCategory::Aircraft {
                    air_exists = true;
                }
                if matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                ) && base_center != (0, 0)
                    && squads::cell_distance(base_center, (actor.position.rx(), actor.position.ry()))
                        <= DEFEND_RADIUS + 4
                {
                    near_base = true;
                }
            }
            (near_base, air_exists)
        };

        // Defenses live on `ProductionCategory::Defense` (BuildCat=Combat) in
        // retail rules, or `Building` in minimal test rules. Put cheap ground
        // turrets down first, scale to Prism/Tesla/Psychic Towers post-Tech,
        // and mix 1 AA turret per 3 ground turrets (or when enemy air exists).
        let want_aa_defense = (bld_counts.tech_centers >= 1
            && bld_counts.ground_defenses >= 3
            && bld_counts.aa_defenses < (bld_counts.ground_defenses / 2).max(2))
            || (enemy_air_exists
                && bld_counts.ground_defenses >= 2
                && bld_counts.aa_defenses < 2);
        let defense_opt = choices
            .iter()
            .filter(eligible_defense_option)
            .filter_map(|option| {
                let ty = rules.object(self.interner.resolve(option.type_id))?;
                let aa = ty.anti_air_value > 0;
                let ground =
                    ty.anti_armor_value > 0 || ty.anti_infantry_value > 0 || (ty.primary().is_some() && !aa);
                let base_val = ty.anti_armor_value + ty.anti_air_value + ty.anti_infantry_value + 100;
                let score = if want_aa_defense && aa {
                    base_val + 5000
                } else if !want_aa_defense && ground {
                    base_val + 4000
                } else {
                    base_val
                };
                Some((score, option))
            })
            .max_by_key(|&(score, opt)| (score, -opt.cost, opt.type_id))
            .map(|(_, opt)| opt);

        let economy_reserve = economy_budget.map_or(0, |plan| plan.reserve);
        let economy_building_opt = economy_budget.and_then(|plan| {
            choices
                .iter()
                .filter(non_wall_building)
                .find(|option| plan.protects_building(rules, self.interner.resolve(option.type_id)))
        });

        let (infantry_count, vehicle_count, aircraft_count, aa_count, owned_type_counts) =
            self.delegated_force_snapshot(owner, rules);
        let combat_total = infantry_count + vehicle_count + aircraft_count;
        // Let expansion reserve guard only critical miner/refinery recovery;
        // once 2 refineries & 2 miners are running, never let an expansion MCV
        // reserve block Battle Lab, Power Plants, or Tanks.
        let effective_econ_reserve =
            if gatherers == 0 || refineries == 0 || (gatherers < refineries && vehicle_count >= 2) {
                economy_reserve
            } else {
                0
            };

        let need_tech_power = bld_counts.radars >= 1
            && bld_counts.tech_centers == 0
            && tech_opt
                .and_then(|opt| rules.object(self.interner.resolve(opt.type_id)))
                .is_some_and(|ty| ty.power < 0 && power_headroom < (-ty.power) + 40);

        // Strategic RTS Base Architect (main Building tab):
        // 1) Critical power & economy recovery;
        // 2) Core opening: Power -> Refinery -> Barracks -> War Factory;
        // 3) 2nd Power Plant -> 2nd Refinery -> Radar/Airfield -> Power for Tech ->
        //    Battle Lab -> 3rd Refinery -> 2nd War Factory -> Airfield.
        let desired_building = if building_slot_idle {
            if let Some(protected_bldg) = economy_building_opt && effective_econ_reserve > 0 {
                if power_short
                    && let Some(pwr) = power_opt
                    && spendable.saturating_sub(pwr.cost) >= effective_econ_reserve
                {
                    Some(pwr)
                } else {
                    Some(protected_bldg)
                }
            } else if (power_short || bld_counts.power_plants == 0) && power_opt.is_some() {
                power_opt
            } else if refineries == 0 && refinery_opt.is_some() {
                refinery_opt
            } else if bld_counts.barracks == 0 && barracks_opt.is_some() {
                barracks_opt
            } else if war_factories == 0 && war_factory_opt.is_some() {
                war_factory_opt
            } else if power_low_headroom && power_opt.is_some() {
                power_opt
            } else if refineries < 2 && refinery_opt.is_some() {
                refinery_opt
            } else if bld_counts.radars == 0 && radar_opt.is_some() {
                radar_opt
            } else if need_tech_power && power_opt.is_some() {
                power_opt
            } else if bld_counts.tech_centers == 0 && tech_opt.is_some() {
                tech_opt
            } else if refineries < 3 && refinery_opt.is_some() {
                refinery_opt
            } else if war_factories < 2 && war_factory_opt.is_some() {
                war_factory_opt
            } else if bld_counts.airfields == 0 && airfield_opt.is_some() {
                airfield_opt
            } else if bld_counts.defenses == 0 && defense_opt.is_some_and(|d| d.queue_category == ProductionCategory::Building) {
                defense_opt
            } else {
                eligible_building.filter(|opt| {
                    let Some(ty) = rules.object(self.interner.resolve(opt.type_id)) else {
                        return false;
                    };
                    if ty.factory_type() == Some(FactoryType::InfantryType) && bld_counts.barracks >= 2 {
                        return false;
                    }
                    if is_defense_turret(rules, ty) && bld_counts.defenses >= 6 {
                        return false;
                    }
                    true
                })
            }
        } else {
            None
        };
        let saving_for_tech = bld_counts.radars >= 1
            && bld_counts.tech_centers == 0
            && war_factories >= 1
            && tech_opt.is_some()
            && !need_tech_power
            && (vehicle_count >= 4 || spendable >= 1000);
        let saving_for_expansion = bld_counts.tech_centers >= 1
            && ((refineries < 3 && refinery_opt.is_some())
                || (war_factories < 2 && war_factory_opt.is_some()))
            && vehicle_count >= 5
            && !enemy_near_base
            && spendable >= 950;
        let reserve_building = (economy_building_opt.is_some() && effective_econ_reserve > 0)
            || power_short
            || bld_counts.power_plants == 0
            || refineries == 0
            || bld_counts.barracks == 0
            || war_factories == 0
            || power_low_headroom
            || saving_for_tech
            || saving_for_expansion;
        let mut building_reserve = 0;
        let ready_to_queue = desired_building.filter(|option| {
            let name = self.interner.resolve(option.type_id);
            let priority = economy_budget.is_some_and(|plan| plan.protects_building(rules, name));
            option.cost <= spendable
                && (priority || spendable.saturating_sub(option.cost) >= effective_econ_reserve)
                && building_slot_idle
        });
        let mut building_queued_this_pass = false;
        if let Some(building) = ready_to_queue {
            send(Command::QueueProduction {
                type_id: building.type_id,
            });
            spendable = spendable.saturating_sub(building.cost);
            building_queued_this_pass = true;
        } else if reserve_building
            && let Some(waiting) = desired_building
        {
            building_reserve = waiting.cost;
        }
        if eligible_building.is_none() || ready_to_queue.is_some() {
            self.houses
                .get_mut(&owner)
                .unwrap()
                .ai_production_mut()
                .clear_building_choice();
        }

        // Parallel Defense Tab (`ProductionCategory::Defense`): keep 2 cheap
        // perimeter turrets pre-Tech for rush defense, then scale to 5 heavy
        // turrets (ATESLA/TESLA/NASAM) once Battle Lab & economy stand.
        let defense_cap = if bld_counts.tech_centers >= 1 {
            5
        } else if war_factories >= 1 {
            2
        } else {
            0
        };
        let core_ready = has_conyard
            && !power_short
            && refineries >= 1
            && bld_counts.barracks >= 1
            && war_factories >= 1;
        let mut defense_reserve = 0;
        if core_ready && bld_counts.defenses < defense_cap && let Some(def) = defense_opt {
            let same_building_slot = def.queue_category == ProductionCategory::Building;
            let slot_free = if same_building_slot {
                building_slot_idle && !building_queued_this_pass
            } else {
                defense_slot_idle
            };
            let pwr_drain = rules
                .object(self.interner.resolve(def.type_id))
                .map_or(0, |ty| (-ty.power).max(0));
            let pwr_safe = power_headroom >= pwr_drain + 25;
            let cash_floor = if enemy_near_base || war_factories >= 2 {
                0
            } else if bld_counts.tech_centers >= 1 {
                1000
            } else {
                0
            };
            let defense_floor = effective_econ_reserve.max(building_reserve).max(cash_floor);
            if slot_free && pwr_safe {
                if def.cost <= spendable && spendable.saturating_sub(def.cost) >= defense_floor {
                    send(Command::QueueProduction {
                        type_id: def.type_id,
                    });
                    spendable = spendable.saturating_sub(def.cost);
                } else if def.cost >= 1200
                    && bld_counts.tech_centers >= 1
                    && war_factories >= 2
                    && vehicle_count >= 7
                    && !enemy_near_base
                    && spendable >= defense_floor + 800
                {
                    defense_reserve = def.cost;
                }
            }
        }

        let base_reserve = effective_econ_reserve
            .max(building_reserve)
            .max(defense_reserve);
        let may_spend_reserved = |budget: i32, cost: i32, reserve: i32, priority: bool| {
            cost <= budget && (priority || budget.saturating_sub(cost) >= reserve)
        };

        // Keep at most 1 extra harvester once our tank core is established (>= 4),
        // or replace lost miners immediately if gatherers < refineries.
        let harvester_wanted = if war_factories > 0 && refineries > 0 {
            if gatherers < refineries {
                refineries
            } else {
                (refineries + 1).min(5)
            }
        } else {
            0
        };
        let need_replacement_mcv = !has_conyard
            && war_factories > 0
            && !self
                .substrate
                .entities
                .values()
                .any(|e| {
                    e.owner() == owner
                        && self.order_actor_admits(e.stable_id())
                        && self
                            .entity_object_type(e, rules)
                            .is_some_and(|ty| ty.deploys_into.is_some())
                });
        let need_extra_harvester = war_factories > 0
            && refineries > 0
            && gatherers < harvester_wanted
            && (gatherers < refineries || vehicle_count >= 4);

        // When a War Factory stands and is ready to produce, reserve up to one
        // desired combat vehicle's cost (or Tier-3 tank when Battle Lab is up) so
        // Infantry does not drain tank credits.
        let vehicle_reserve = if war_factories > 0 && can_queue(self, ProductionCategory::Vehicle) {
            let best_cost = choices
                .iter()
                .filter(|option| {
                    option.queue_category == ProductionCategory::Vehicle
                        && option.enabled
                        && !option.at_build_limit
                })
                .filter_map(|option| {
                    let ty = rules.object(self.interner.resolve(option.type_id))?;
                    delegated_combat_unit_eligible(rules, ty).then_some((
                        strategic_army_score(
                            rules,
                            ty,
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0),
                            aa_count,
                            combat_total,
                            bld_counts.tech_centers,
                        ),
                        option.cost,
                    ))
                })
                .max_by_key(|&(score, cost)| (score, cost))
                .map(|(_, cost)| cost.min(2000))
                .unwrap_or(0);
            if bld_counts.tech_centers > 0 {
                best_cost.max(1200)
            } else {
                best_cost
            }
        } else {
            0
        };

        // Prioritize vehicles once a War Factory exists instead of burning every
        // early credit drip on tier-1 infantry.
        let categories: [(UnitChoiceKind, ProductionCategory); 4] = if war_factories > 0 {
            [
                (UnitChoiceKind::Unit, ProductionCategory::Vehicle),
                (UnitChoiceKind::Aircraft, ProductionCategory::Aircraft),
                (UnitChoiceKind::Infantry, ProductionCategory::Infantry),
                (UnitChoiceKind::NavalUnit, ProductionCategory::Ship),
            ]
        } else {
            [
                (UnitChoiceKind::Infantry, ProductionCategory::Infantry),
                (UnitChoiceKind::Unit, ProductionCategory::Vehicle),
                (UnitChoiceKind::Aircraft, ProductionCategory::Aircraft),
                (UnitChoiceKind::NavalUnit, ProductionCategory::Ship),
            ]
        };

        for (kind, category) in categories {
            if !can_queue(self, category) {
                continue;
            }
            if category == ProductionCategory::Aircraft
                && (bld_counts.airfields == 0
                    || bld_counts.tech_centers == 0
                    || aircraft_count >= bld_counts.airfields * 4
                    || vehicle_count < 7
                    || spendable < base_reserve + 1800)
            {
                continue;
            }
            let has_specialist_infantry = category == ProductionCategory::Infantry
                && war_factories > 0
                && refineries >= 2
                && choices.iter().any(|option| {
                    option.queue_category == ProductionCategory::Infantry
                        && option.enabled
                        && !option.at_build_limit
                        && option.cost >= 250
                        && option.cost <= 450
                        && rules
                            .object(self.interner.resolve(option.type_id))
                            .is_some_and(|ty| delegated_combat_unit_eligible(rules, ty))
                });
            if category == ProductionCategory::Infantry {
                let specialist_count: usize = owned_type_counts
                    .iter()
                    .filter(|&(type_id, _)| {
                        rules
                            .object(self.interner.resolve(*type_id))
                            .is_some_and(|ty| {
                                matches!(ty.category, crate::rules::object_type::ObjectCategory::Infantry)
                                    && ty.cost >= 250
                                    && ty.cost <= 450
                                    && delegated_combat_unit_eligible(rules, ty)
                            })
                    })
                    .map(|(_, &c)| c)
                    .sum();
                let cap = if war_factories == 0 {
                    4
                } else if spendable >= base_reserve + 2500 {
                    vehicle_count.max(5)
                } else {
                    (vehicle_count / 2).max(4)
                };
                let need_specialists =
                    has_specialist_infantry && specialist_count < (vehicle_count / 2).clamp(4, 6);
                let need_aa_infantry = aa_count == 0 && bld_counts.aa_defenses == 0;
                if infantry_count >= cap && !need_specialists && !need_aa_infantry {
                    continue;
                }
            }
            let category_reserve = if category == ProductionCategory::Infantry && war_factories > 0
            {
                base_reserve.max(vehicle_reserve)
            } else {
                base_reserve
            };
            // Once Tech Center is online, wait for the highest-scoring Tier-3
            // tank (e.g. $1200 Prism `SREF` or $1750 `APOC`) instead of settling
            // for cheaper $900-$1000 tanks as cash passes $1000.
            let desired_vehicle_cost = if category == ProductionCategory::Vehicle
                && bld_counts.tech_centers > 0
                && !need_replacement_mcv
                && !need_extra_harvester
            {
                choices
                    .iter()
                    .filter(|option| {
                        option.queue_category == ProductionCategory::Vehicle
                            && option.enabled
                            && !option.at_build_limit
                            && option.cost <= 2000
                    })
                    .filter_map(|option| {
                        let ty = rules.object(self.interner.resolve(option.type_id))?;
                        delegated_combat_unit_eligible(rules, ty).then_some((
                            strategic_army_score(
                                rules,
                                ty,
                                owned_type_counts.get(&option.type_id).copied().unwrap_or(0),
                                aa_count,
                                combat_total,
                                bld_counts.tech_centers,
                            ),
                            option.cost,
                        ))
                    })
                    .max_by_key(|&(score, cost)| (score, cost))
                    .map(|(_, cost)| cost)
            } else {
                None
            };
            if let Some(target_cost) = desired_vehicle_cost
                && target_cost > spendable
                && spendable >= category_reserve + (target_cost * 3 / 5)
                && (vehicle_count >= 2 || !enemy_near_base)
            {
                continue;
            }
            let wait_for_t3_armor = category == ProductionCategory::Vehicle
                && bld_counts.tech_centers > 0
                && spendable >= 500
                && spendable < 1200
                && vehicle_count >= 1;
            let choice = choices
                .iter()
                .filter(|option| {
                    if option.queue_category != category || !option.enabled || option.at_build_limit
                    {
                        return false;
                    }
                    // Keep Barracks on core AT/AA troopers (GGI/Flak/Init) instead
                    // of draining tank/tech cash on $600 Rocketeers or $1000 commandos.
                    if category == ProductionCategory::Infantry
                        && option.cost > 450
                        && (spendable < 3500 || vehicle_count < 8)
                    {
                        return false;
                    }
                    if has_specialist_infantry && option.cost < 250 {
                        return false;
                    }
                    let name = self.interner.resolve(option.type_id);
                    let priority =
                        economy_budget.is_some_and(|plan| plan.protects_unit(rules, name));
                    may_spend_reserved(spendable, option.cost, category_reserve, priority)
                })
                .filter_map(|option| {
                    let name = self.interner.resolve(option.type_id);
                    let ty = rules.object(name)?;
                    if need_replacement_mcv
                        && ty.deploys_into.as_deref().and_then(|d| rules.object(d)).is_some_and(|d| d.build_const_eligible())
                    {
                        return Some((0_i32, -2_i32, -option.cost, option.cost, option.type_id));
                    }
                    if wait_for_t3_armor && ty.tech_level < 6 && !ty.resource_gatherer {
                        return None;
                    }
                    if need_extra_harvester && ty.resource_gatherer {
                        Some((0_i32, -1_i32, -option.cost, option.cost, option.type_id))
                    } else if delegated_combat_unit_eligible(rules, ty) {
                        let count_owned =
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0);
                        let score = strategic_army_score(
                            rules,
                            ty,
                            count_owned,
                            aa_count,
                            combat_total,
                            bld_counts.tech_centers,
                        );
                        Some((1_i32, -score, -option.cost, option.cost, option.type_id))
                    } else {
                        None
                    }
                })
                .min_by_key(|&(tier, neg_score, neg_cost, _, id)| (tier, neg_score, neg_cost, id));
            if let Some((_, _, _, cost, type_id)) = choice {
                send(Command::QueueProduction { type_id });
                spendable = spendable.saturating_sub(cost);
                self.houses
                    .get_mut(&owner)
                    .unwrap()
                    .ai_unit_choices_mut()
                    .clear(kind);
            }
        }
    }

    /// Test hook: run one delegated production pass and collect its commands.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn delegated_production_for_test(
        &mut self,
        owner: InternedId,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> Vec<Command> {
        let mut generated = Vec::new();
        let mut stalls = [0_u8; 2];
        self.delegated_production(owner, rules, registry, effects, &mut stalls, |command| {
            generated.push(command)
        });
        generated
    }

    /// Economy handoff for the delegated production pass. The director's
    /// rate-limited tick runs inside `choose_building` (called just above);
    /// this seam reads the reservation that tick set so the queueing below
    /// cannot spend the credits a replacement harvester, refinery, war factory
    /// or expansion MCV is waiting for. `None` means production may spend.
    fn delegated_economy_expansion(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> Option<BudgetPlan> {
        expansion::reserved_economy_budget(self, rules, owner)
    }

    pub(crate) fn rts_economy_support_points(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> Vec<RtsEconomySupportPoint> {
        let mut points = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner || !self.order_actor_admits(id) {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            let (rx, ry) = (actor.position.rx(), actor.position.ry());
            if ty.refinery {
                points.push(RtsEconomySupportPoint {
                    entity_id: id,
                    rx,
                    ry,
                    refinery: true,
                    needs_escort: false,
                });
            }
            if actor.is_harvester() {
                let idle = actor.mission.effective().known().is_some_and(|mission| {
                    matches!(mission, MissionType::Guard | MissionType::AreaGuard)
                }) || actor.miner_state() == Some(MinerState::WaitNoOre);
                let damaged = actor.health.current() < ty.strength;
                points.push(RtsEconomySupportPoint {
                    entity_id: id,
                    rx,
                    ry,
                    refinery: false,
                    needs_escort: idle || damaged,
                });
            }
        }
        // A blocked mining line is an escort objective, not a reason to send
        // another harvester: post patrols on the ore cell so they clear the
        // route and cover the gatherers working it. The zero entity id marks
        // this as a place rather than an owned miner/refinery.
        if let Some((rx, ry)) = expansion::route_blocked_ore_cell(self, rules, owner) {
            points.push(RtsEconomySupportPoint {
                entity_id: 0,
                rx,
                ry,
                refinery: false,
                needs_escort: true,
            });
        }
        points.sort_by_key(|point| (!point.needs_escort, point.entity_id));
        points
    }

    fn delegated_combat(
        &self,
        rts: &mut PlayerRts,
        rules: &RuleSet,
        mut send: impl FnMut(Command),
    ) {
        // Named PrecisionStrike target that dies or leaves falls back to Hunt
        // (and switches visible directive back to Autonomous).
        if let Some(AttackMode::Precision(RtsTarget::Entity(id))) = rts.attack
            && !self.rts_directive_target_is_valid(
                rts.owner,
                RtsDirective::PrecisionStrike(RtsTarget::Entity(id)),
            )
        {
            rts.attack = Some(AttackMode::Hunt {
                launched: false,
                target: None,
            });
            if rts.directive == Some(RtsDirective::PrecisionStrike(RtsTarget::Entity(id))) {
                rts.directive = Some(RtsDirective::Autonomous);
            }
        }
        if let Some(AttackMode::Precision(cell @ RtsTarget::Cell { .. })) = rts.attack
            && !self.rts_directive_target_is_valid(rts.owner, RtsDirective::PrecisionStrike(cell))
        {
            rts.attack = Some(AttackMode::Hunt {
                launched: false,
                target: None,
            });
            if rts.directive == Some(RtsDirective::PrecisionStrike(cell)) {
                rts.directive = Some(RtsDirective::Autonomous);
            }
        }
        match rts.reserve {
            Some(ReserveMode::Occupy(target))
                if !self.rts_directive_target_is_valid(rts.owner, RtsDirective::Occupy(target)) =>
            {
                rts.reserve = None;
                rts.attack = Some(AttackMode::Hunt {
                    launched: false,
                    target: None,
                });
                if matches!(rts.directive, Some(RtsDirective::Occupy(_))) {
                    rts.directive = Some(RtsDirective::Autonomous);
                }
            }
            Some(ReserveMode::AreaDefense(target))
                if !self
                    .rts_directive_target_is_valid(rts.owner, RtsDirective::AreaDefense(target)) =>
            {
                rts.reserve = None;
                rts.attack = Some(AttackMode::Hunt {
                    launched: false,
                    target: None,
                });
                if matches!(rts.directive, Some(RtsDirective::AreaDefense(_))) {
                    rts.directive = Some(RtsDirective::Autonomous);
                }
            }
            Some(ReserveMode::Escort(opt_id))
                if !self.rts_directive_target_is_valid(rts.owner, RtsDirective::Escort(opt_id)) =>
            {
                rts.reserve = None;
                rts.attack = Some(AttackMode::Hunt {
                    launched: false,
                    target: None,
                });
                if matches!(rts.directive, Some(RtsDirective::Escort(_))) {
                    rts.directive = Some(RtsDirective::Autonomous);
                }
            }
            _ => {}
        }

        let units = self.rts_combat_units(rts.owner, rules);
        let by_id: BTreeMap<u64, UnitFacts> = units.iter().map(|unit| (unit.id, *unit)).collect();
        rts.ordered.retain(|id, _| {
            self.order_actor_admits(*id) && self.fps_controlled_entity != Some(*id)
        });

        let pending_mcv = self.pending_deploy_mcv_site(rts.owner, rules);
        let mut evacuate = Vec::new();
        let mut evacuating_ids = std::collections::BTreeSet::new();
        if let Some((mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, _)) = pending_mcv {
            let rect = (ox, oy, w, h);
            let mut evac_candidates: Vec<(u64, u16, u16)> = self
                .substrate
                .entities
                .values()
                .filter_map(|actor| {
                    let id = actor.stable_id();
                    if id == mcv_id
                        || actor.owner() != rts.owner
                        || self.fps_controlled_entity == Some(id)
                        || !self.order_actor_admits(id)
                        || !matches!(
                            actor.category(),
                            EntityCategory::Unit | EntityCategory::Infantry
                        )
                    {
                        return None;
                    }
                    let pos = (actor.position.rx(), actor.position.ry());
                    cell_in_mcv_exclusion(pos, rect).then_some((id, pos.0, pos.1))
                })
                .collect();
            evac_candidates.sort_by_key(|&(id, _, _)| id);
            for (unit_id, urx, ury) in evac_candidates {
                evacuating_ids.insert(unit_id);
                let already_evacuating = matches!(
                    rts.ordered.get(&unit_id),
                    Some(IssuedOrder {
                        task: IssuedTask::Evacuate,
                        post: Some(post),
                        ..
                    }) if !cell_in_mcv_exclusion(*post, rect)
                );
                if already_evacuating {
                    continue;
                }
                if let Some((tx, ty)) = self.mcv_evacuation_cell((urx, ury), (mcv_rx, mcv_ry), rect)
                {
                    evacuate.push(PlannedOrder {
                        unit: unit_id,
                        task: IssuedTask::Evacuate,
                        objective: None,
                        post: Some((tx, ty)),
                        command: Command::Move {
                            entity_id: unit_id,
                            target_rx: tx,
                            target_ry: ty,
                        },
                    });
                }
            }
        }

        // Default autonomous mode (before any explicit order) hunts with the
        // mobile half and defends home/mining lines.
        let auto_hunt = rts.directive.is_none() && rts.attack.is_none() && rts.reserve.is_none();
        if auto_hunt {
            rts.attack = Some(AttackMode::Hunt {
                launched: false,
                target: None,
            });
            rts.defend = true;
        }
        let has_attack = rts.attack.is_some();
        let reserve = rts.reserve;
        let mobile = match (has_attack, reserve.is_some()) {
            (true, true) => MobileMode::Split,
            (true, false) => MobileMode::AttackOnly,
            (false, true) => MobileMode::ReserveOnly,
            (false, false) => MobileMode::Idle,
        };

        let defense_zone = match reserve {
            Some(ReserveMode::AreaDefense(target)) => self.resolve_rts_target_cell(target),
            _ => None,
        };
        let geometry = self.rts_squad_geometry(rts.owner, rules, &units, defense_zone);
        rts.squads = squads::assign_squads(
            &units,
            geometry.anchor,
            &geometry.defensive,
            &geometry.patrol,
            mobile,
        );
        let threats = self.rts_threats(rts.owner, &geometry, defense_zone);
        rts.defenders.retain(|defender, threat| {
            by_id.contains_key(defender)
                && rts
                    .squads
                    .get(defender)
                    .is_some_and(|assignment| assignment.role != SquadRole::Attack)
                && threats.iter().any(|candidate| candidate.id == *threat)
        });

        let non_evac_units: Vec<UnitFacts> = units
            .iter()
            .copied()
            .filter(|unit| !evacuating_ids.contains(&unit.id))
            .collect();
        let mut defend = Vec::new();
        let mut guard = Vec::new();
        let mut attack_orders = Vec::new();
        let mut reserve_orders = Vec::new();
        let mut deploy_orders = Vec::new();
        self.plan_defense(rts, &non_evac_units, &threats, &mut defend);
        self.plan_guard(rts, &non_evac_units, &threats, &mut guard);
        self.plan_attack(rts, &non_evac_units, &mut attack_orders);
        if let Some(reserve_mode) = reserve {
            self.plan_reserve(rts, &non_evac_units, reserve_mode, &mut reserve_orders);
        }
        self.plan_gi_deploy(
            rts,
            &non_evac_units,
            &[&defend, &guard, &attack_orders, &reserve_orders],
            &mut deploy_orders,
        );

        let mut queues = [
            evacuate,
            defend,
            guard,
            attack_orders,
            reserve_orders,
            deploy_orders,
        ];
        let mut emitted = 0;
        'pass: loop {
            let mut progressed = false;
            for queue in &mut queues {
                let Some(unit) = queue.first().map(|order| order.unit) else {
                    continue;
                };
                let facts = by_id.get(&unit);
                if let Some(facts) = facts
                    && !matches!(queue[0].task, IssuedTask::Evacuate)
                    && !self.rts_may_retask(rts, facts)
                {
                    queue.remove(0);
                    progressed = true;
                    continue;
                }
                let order = queue.remove(0);
                // The FPS unit is excluded from all delegated planning; this is
                // the final guard against any future planner regression.
                debug_assert_ne!(self.fps_controlled_entity, Some(order.unit));
                send(order.command);
                rts.ordered.insert(
                    order.unit,
                    IssuedOrder {
                        task: order.task,
                        objective: order.objective,
                        post: order.post,
                    },
                );
                emitted += 1;
                progressed = true;
                if emitted == RTS_ORDERS_PER_PASS {
                    break 'pass;
                }
            }
            if !progressed {
                break;
            }
        }
    }

    fn rts_may_retask(&self, rts: &PlayerRts, facts: &UnitFacts) -> bool {
        rts.explicit || rts.ordered.contains_key(&facts.id) || facts.idle_guard
    }

    fn rts_combat_units(&self, owner: InternedId, rules: &RuleSet) -> Vec<UnitFacts> {
        let mut units = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner
                || self.fps_controlled_entity == Some(id)
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                )
                || !self.order_actor_admits(id)
                || actor.miner.is_some()
                || actor.is_harvester()
            {
                continue;
            }
            let Some(ty) = self
                .entity_object_type(actor, rules)
                .filter(|ty| combat_type(ty))
            else {
                continue;
            };
            if ty.resource_gatherer {
                continue;
            }
            let (anti_air, ground, damage) = weapon_capabilities(rules, ty);
            let deployer = actor.category() == EntityCategory::Infantry
                && ty.deployer
                && ty.deploy_fire
                && ty.undeploy_delay <= -1;
            let deployed = actor.is_fully_deployed() || actor.infantry_deploy_doing();
            let idle_guard = matches!(
                actor.mission.effective().known(),
                Some(MissionType::Guard | MissionType::AreaGuard)
            ) && actor.navigation.nav_com().is_none()
                && actor.attack_target.target().is_none()
                && !actor.mega_mission.is_attack_move();
            units.push(UnitFacts {
                id,
                rx: actor.position.rx(),
                ry: actor.position.ry(),
                anti_air,
                ground,
                can_attack_move: ty.can_attack_move(),
                damage,
                health: actor.health.current(),
                idle_guard,
                deployer,
                deployed,
            });
        }
        units.sort_by_key(|unit| unit.id);
        units
    }

    fn rts_squad_geometry(
        &self,
        owner: InternedId,
        rules: &RuleSet,
        units: &[UnitFacts],
        defense_zone: Option<(u16, u16)>,
    ) -> SquadGeometry {
        let anchor = self.rts_defense_anchor(owner, units);
        let mut defensive = Vec::new();
        let mut patrol = Vec::new();
        let push_unique = |points: &mut Vec<(u16, u16)>, point: (u16, u16)| {
            if !points.contains(&point) {
                points.push(point);
            }
        };
        // Keep base home anchor intact while giving any player-designated
        // area-defense zone a realistic perimeter patrol ring around it.
        if let Some(zone) = defense_zone {
            push_unique(&mut defensive, zone);
            push_unique(&mut patrol, zone);
            for (dx, dy) in [
                (5_i16, 0),
                (-5, 0),
                (0, 5),
                (0, -5),
                (4, 4),
                (-4, 4),
                (4, -4),
                (-4, -4),
            ] {
                let px = (zone.0 as i16).saturating_add(dx);
                let py = (zone.1 as i16).saturating_add(dy);
                if px >= 0 && py >= 0 && self.map_cell_in_bounds((px, py)) {
                    push_unique(&mut patrol, (px as u16, py as u16));
                }
            }
        }
        push_unique(&mut defensive, anchor);

        for building in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            if building.owner() == owner && self.order_actor_admits(building.stable_id()) {
                let point = (building.position.rx(), building.position.ry());
                push_unique(&mut defensive, point);
                push_unique(&mut patrol, point);
            }
        }

        let support = self.rts_economy_support_points(owner, rules);
        // Escort-needing miners come first so the patrol ring prioritises the
        // mining line over a static choke point.
        for point in support.iter().filter(|point| point.needs_escort) {
            push_unique(&mut defensive, (point.rx, point.ry));
            push_unique(&mut patrol, (point.rx, point.ry));
        }
        for point in &support {
            push_unique(&mut defensive, (point.rx, point.ry));
            push_unique(&mut patrol, (point.rx, point.ry));
        }
        push_unique(&mut patrol, anchor);
        if patrol.is_empty() {
            patrol = defensive.clone();
        }
        if let Some((_, mcv_rx, mcv_ry, ox, oy, w, h, _)) =
            self.pending_deploy_mcv_site(owner, rules)
        {
            let rect = (ox, oy, w, h);
            let safe = self.mcv_safe_perimeter_posts((mcv_rx, mcv_ry), rect);
            if !safe.is_empty() {
                defensive.retain(|&p| !cell_in_mcv_exclusion(p, rect));
                patrol.retain(|&p| !cell_in_mcv_exclusion(p, rect));
                for p in &safe {
                    push_unique(&mut defensive, *p);
                    push_unique(&mut patrol, *p);
                }
                return SquadGeometry {
                    anchor: if cell_in_mcv_exclusion(anchor, rect) {
                        safe[0]
                    } else {
                        anchor
                    },
                    defensive,
                    patrol,
                };
            }
        }
        SquadGeometry {
            anchor,
            defensive,
            patrol,
        }
    }

    fn rts_defense_anchor(&self, owner: InternedId, units: &[UnitFacts]) -> (u16, u16) {
        let base = self
            .houses
            .get(&owner)
            .map_or((0, 0), |house| house.base_origin());
        if base != (0, 0) {
            return base;
        }
        let mut sum = (0_u64, 0_u64);
        let mut count = 0_u64;
        for building in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            if building.owner() == owner && self.order_actor_admits(building.stable_id()) {
                sum.0 += u64::from(building.position.rx());
                sum.1 += u64::from(building.position.ry());
                count += 1;
            }
        }
        if count > 0 {
            return ((sum.0 / count) as u16, (sum.1 / count) as u16);
        }
        for unit in units {
            sum.0 += u64::from(unit.rx);
            sum.1 += u64::from(unit.ry);
        }
        if units.is_empty() {
            (0, 0)
        } else {
            let count = units.len() as u64;
            ((sum.0 / count) as u16, (sum.1 / count) as u16)
        }
    }

    fn rts_threats(
        &self,
        owner: InternedId,
        geometry: &SquadGeometry,
        defense_zone: Option<(u16, u16)>,
    ) -> Vec<RtsThreat> {
        let mut threats = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() == owner
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                )
                || !self.order_actor_admits(id)
                || self
                    .house_alliances
                    .is_allied(&self.interner, owner, actor.owner())
                || self.houses.get(&actor.owner()).is_none_or(|house| {
                    house.is_defeated()
                        || house.multiplay_passive()
                        || house.is_to_die()
                        || house.has_lost()
                })
            {
                continue;
            }
            let point = (actor.position.rx(), actor.position.ry());
            if !self.map_cell_in_bounds((point.0 as i16, point.1 as i16)) {
                continue;
            }
            let near_asset = squads::cell_distance(point, geometry.anchor) <= DEFEND_RADIUS
                || defense_zone.is_some_and(|zone| {
                    squads::cell_distance(point, zone) <= AREA_DEFENSE_ENGAGE_RADIUS
                })
                || geometry
                    .defensive
                    .iter()
                    .any(|&asset| squads::cell_distance(point, asset) <= DEFEND_RADIUS);
            if !near_asset && !self.rts_threat_attacks_owner(actor, owner) {
                continue;
            }
            threats.push(RtsThreat {
                id,
                rx: point.0,
                ry: point.1,
                airborne: actor.category() == EntityCategory::Aircraft,
                health: actor.health.current(),
            });
        }
        threats.sort_by_key(|threat| {
            let point = (threat.rx, threat.ry);
            let nearest = geometry
                .defensive
                .iter()
                .copied()
                .min_by_key(|&asset| squads::cell_distance(point, asset))
                .map_or(0, |asset| squads::cell_distance(point, asset));
            (nearest, threat.id)
        });
        threats.truncate(MAX_THREATS);
        threats
    }

    fn rts_threat_attacks_owner(&self, actor: &GameEntity, owner: InternedId) -> bool {
        match actor.attack_target.target() {
            Some(TargetKind::Entity(id)) => self
                .substrate
                .entities
                .get(id)
                .is_some_and(|target| target.owner() == owner),
            _ => false,
        }
    }

    fn plan_defense(
        &self,
        rts: &mut PlayerRts,
        units: &[UnitFacts],
        threats: &[RtsThreat],
        orders: &mut Vec<PlannedOrder>,
    ) {
        if !rts.defend {
            return;
        }
        let attack_launched = matches!(
            rts.attack,
            Some(AttackMode::Hunt { launched: true, .. } | AttackMode::Planned { launched: true, .. })
        );
        let anchor = self.rts_defense_anchor(rts.owner, units);
        for threat in threats {
            let threat_point = (threat.rx, threat.ry);
            let desired = ((i64::from(threat.health.max(1)) + 149) / 150)
                .clamp(1, DEFENDERS_PER_THREAT as i64) as usize;
            let assigned = rts
                .defenders
                .values()
                .filter(|&&target| target == threat.id)
                .count();
            if assigned >= desired {
                continue;
            }
            let mut candidates: Vec<&UnitFacts> = units
                .iter()
                .filter(|unit| !rts.defenders.contains_key(&unit.id))
                .filter(|unit| self.rts_can_engage(unit, threat))
                .filter(|unit| {
                    let Some(assignment) = rts.squads.get(&unit.id) else {
                        return false;
                    };
                    match assignment.role {
                        // A home guard answers only threats inside its own
                        // defense radius; it is never dragged across the map.
                        SquadRole::HomeGuard => assignment.post.is_none_or(|post| {
                            squads::cell_distance(post, threat_point) <= DEFEND_RADIUS
                        }),
                        // Patrols and reserves answer home threats; unlaunched
                        // attack waves staging near base also help clear raids.
                        SquadRole::Patrol | SquadRole::Reserve => true,
                        SquadRole::Attack => {
                            !attack_launched
                                && anchor != (0, 0)
                                && squads::cell_distance(anchor, threat_point)
                                    <= DEFEND_RADIUS + 8
                        }
                    }
                })
                .collect();
            candidates.sort_by_key(|unit| {
                (
                    squads::cell_distance((unit.rx, unit.ry), threat_point),
                    -unit.health.max(0),
                    -unit.damage.max(0),
                    unit.id,
                )
            });
            for unit in candidates.into_iter().take(desired - assigned) {
                rts.defenders.insert(unit.id, threat.id);
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Defend,
                        objective: Some(threat.id),
                        post: None,
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Defend,
                    objective: Some(threat.id),
                    post: None,
                    command: Command::Attack {
                        attacker_id: unit.id,
                        target_id: threat.id,
                    },
                });
            }
        }
    }

    fn plan_guard(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        threats: &[RtsThreat],
        orders: &mut Vec<PlannedOrder>,
    ) {
        for unit in units {
            let Some(assignment) = rts.squads.get(&unit.id) else {
                continue;
            };
            if !matches!(assignment.role, SquadRole::HomeGuard | SquadRole::Patrol)
                || rts.defenders.contains_key(&unit.id)
            {
                continue;
            }
            let post = assignment.post;
            let intercept = threats
                .iter()
                .filter(|threat| self.rts_can_engage(unit, threat))
                .filter(|threat| {
                    let threat_point = (threat.rx, threat.ry);
                    post.is_none_or(|post| {
                        squads::cell_distance(post, threat_point) <= INTERCEPT_RADIUS
                    })
                })
                .min_by_key(|threat| {
                    (
                        squads::cell_distance((unit.rx, unit.ry), (threat.rx, threat.ry)),
                        threat.id,
                    )
                });
            if let Some(threat) = intercept {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Intercept,
                        objective: Some(threat.id),
                        post: None,
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Intercept,
                    objective: Some(threat.id),
                    post: None,
                    command: Command::Attack {
                        attacker_id: unit.id,
                        target_id: threat.id,
                    },
                });
                continue;
            }
            if rts.ordered.get(&unit.id).copied()
                == Some(IssuedOrder {
                    task: IssuedTask::Guard,
                    objective: None,
                    post,
                })
            {
                continue;
            }
            orders.push(PlannedOrder {
                unit: unit.id,
                task: IssuedTask::Guard,
                objective: None,
                post,
                command: Command::Guard {
                    entity_id: unit.id,
                    target: post.and_then(|(rx, ry)| {
                        self.map_cell_in_bounds((rx as i16, ry as i16))
                            .then_some(TargetKind::Cell(rx, ry))
                    }),
                },
            });
        }
    }

    fn rts_can_engage(&self, unit: &UnitFacts, threat: &RtsThreat) -> bool {
        if threat.airborne {
            unit.anti_air
        } else {
            unit.ground
        }
    }

    fn resolve_rts_target_cell(&self, target: RtsTarget) -> Option<(u16, u16)> {
        match target {
            RtsTarget::Cell { rx, ry } => {
                self.map_cell_in_bounds((rx as i16, ry as i16)).then_some((rx, ry))
            }
            RtsTarget::Entity(id) => self
                .substrate
                .entities
                .get(id)
                .map(|actor| (actor.position.rx(), actor.position.ry()))
                .filter(|&(rx, ry)| self.map_cell_in_bounds((rx as i16, ry as i16))),
        }
    }

    fn plan_attack(
        &self,
        rts: &mut PlayerRts,
        units: &[UnitFacts],
        orders: &mut Vec<PlannedOrder>,
    ) {
        let Some(mode) = rts.attack else {
            return;
        };
        let attackers: Vec<&UnitFacts> = units
            .iter()
            .filter(|unit| {
                rts.squads
                    .get(&unit.id)
                    .is_some_and(|assignment| assignment.role == SquadRole::Attack)
            })
            .collect();
        if attackers.is_empty() {
            return;
        }
        match mode {
            AttackMode::Precision(RtsTarget::Entity(target)) => {
                for unit in attackers {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: Some(target),
                            post: None,
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: Some(target),
                        post: None,
                        command: Command::Attack {
                            attacker_id: unit.id,
                            target_id: target,
                        },
                    });
                }
            }
            AttackMode::Precision(RtsTarget::Cell { rx, ry }) => {
                let objectives = self.rts_enemy_objectives(rts.owner, &attackers);
                let zone_targets: Vec<&RtsObjective> = objectives
                    .iter()
                    .filter(|obj| {
                        squads::cell_distance((rx, ry), (obj.rx, obj.ry)) <= STRIKE_ZONE_RADIUS
                    })
                    .collect();
                for (rank, unit) in attackers.iter().enumerate() {
                    let local_target = zone_targets
                        .iter()
                        .copied()
                        .min_by_key(|obj| (squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)), obj.id));
                    let post = self.zone_spread_post((rx, ry), rank, 2);
                    if let Some(obj) = local_target {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Attack,
                                objective: Some(obj.id),
                                post: None,
                            })
                        {
                            continue;
                        }
                        let command = if unit.can_attack_move {
                            Command::AttackMove {
                                entity_id: unit.id,
                                target: None,
                                destination: Some(TargetKind::Cell(obj.rx, obj.ry)),
                            }
                        } else {
                            Command::Attack {
                                attacker_id: unit.id,
                                target_id: obj.id,
                            }
                        };
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: Some(obj.id),
                            post: None,
                            command,
                        });
                        continue;
                    }
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(post),
                        })
                    {
                        continue;
                    }
                    let command = if unit.can_attack_move {
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(post.0, post.1)),
                        }
                    } else {
                        Command::Move {
                            entity_id: unit.id,
                            target_rx: post.0,
                            target_ry: post.1,
                        }
                    };
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(post),
                        command,
                    });
                }
            }
            AttackMode::Hunt { launched, target } => {
                let war_factories = self
                    .houses
                    .get(&rts.owner)
                    .map_or(0, |h| h.tracking().war_factories());
                let min_wave = if war_factories > 0 || units.len() >= 10 {
                    10
                } else {
                    AUTO_STRIKE_MIN
                };
                let (next_launched, next_target) = self.plan_staged_attack(
                    rts,
                    units,
                    &attackers,
                    min_wave,
                    true,
                    launched,
                    target,
                    orders,
                );
                rts.attack = Some(AttackMode::Hunt {
                    launched: next_launched,
                    target: next_target,
                });
            }
            AttackMode::Planned { launched, target } => {
                let min_wave = attackers.len().min(PLANNED_WAVE_MIN).max(1);
                let (next_launched, next_target) = self.plan_staged_attack(
                    rts,
                    units,
                    &attackers,
                    min_wave,
                    false,
                    launched,
                    target,
                    orders,
                );
                rts.attack = Some(AttackMode::Planned {
                    launched: next_launched,
                    target: next_target,
                });
            }
        }
    }

    /// Stage attackers at a forward rally cell until a cohesive squad gathers
    /// (`min_wave`) or, in Autonomous mode, an enemy pushes near the staging ground.
    #[allow(clippy::too_many_arguments)]
    fn plan_staged_attack(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        attackers: &[&UnitFacts],
        min_wave: usize,
        allow_near_engage: bool,
        mut launched: bool,
        mut target: Option<u64>,
        orders: &mut Vec<PlannedOrder>,
    ) -> (bool, Option<u64>) {
        const STAGING_RADIUS: u32 = 8;
        const NEAR_ENGAGE_RADIUS: u32 = 10;
        let objectives = self.rts_enemy_objectives(rts.owner, attackers);
        let anchor = self.rts_defense_anchor(rts.owner, units);
        let stage = self.planned_staging_cell(anchor, attackers, objectives.first());
        let is_mech = |id: u64| {
            self.substrate
                .entities
                .get(id)
                .is_some_and(|e| matches!(e.category(), EntityCategory::Unit | EntityCategory::Aircraft))
        };
        let staged_count = attackers
            .iter()
            .filter(|u| squads::cell_distance((u.rx, u.ry), stage) <= STAGING_RADIUS)
            .count();
        let has_armor = allow_near_engage && attackers.iter().any(|u| is_mech(u.id));
        let staged_armor = attackers
            .iter()
            .filter(|u| is_mech(u.id) && squads::cell_distance((u.rx, u.ry), stage) <= STAGING_RADIUS)
            .count();
        let in_field = attackers
            .iter()
            .filter(|u| squads::cell_distance((u.rx, u.ry), stage) > STAGING_RADIUS + 4)
            .count();
        let in_field_armor = attackers
            .iter()
            .filter(|u| is_mech(u.id) && squads::cell_distance((u.rx, u.ry), stage) > STAGING_RADIUS + 4)
            .count();
        let min_regroup = (min_wave / 2).max(4).min(min_wave);
        let nearest_enemy_dist = objectives
            .first()
            .map_or(u32::MAX, |obj| squads::cell_distance(stage, (obj.rx, obj.ry)));
        let base_under_heavy_raid = allow_near_engage
            && anchor != (0, 0)
            && self
                .substrate
                .entities
                .values()
                .filter(|actor| {
                    actor.owner() != rts.owner
                        && matches!(
                            actor.category(),
                            EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                        )
                        && self.order_actor_admits(actor.stable_id())
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, rts.owner, actor.owner())
                        && self
                            .houses
                            .get(&actor.owner())
                            .is_none_or(|h| !h.is_defeated() && !h.multiplay_passive())
                        && squads::cell_distance(anchor, (actor.position.rx(), actor.position.ry()))
                            <= DEFEND_RADIUS
                })
                .take(2)
                .count()
                >= 2;
        if launched {
            let target_pos = target
                .and_then(|tid| objectives.iter().find(|obj| obj.id == tid))
                .map(|obj| (obj.rx, obj.ry));
            let target_alive = target_pos.is_some();
            let front_already_sieging = target_pos.is_some_and(|tp| {
                squads::cell_distance(anchor, tp) > DEFEND_RADIUS + 8
                    && attackers
                        .iter()
                        .filter(|u| squads::cell_distance((u.rx, u.ry), tp) <= 22)
                        .count()
                        >= 4
            });
            let depleted = attackers.len() < min_regroup
                || (in_field < min_regroup && staged_count < min_wave)
                || (has_armor && in_field_armor < 4 && staged_armor < 6);
            if depleted
                || objectives.is_empty()
                || (base_under_heavy_raid && !front_already_sieging)
            {
                launched = false;
                target = None;
            } else if !target_alive {
                // Keep pressing into the next enemy asset once the current
                // target falls instead of retreating home mid-assault.
                target = objectives.first().map(|obj| obj.id);
            }
        }
        let wave_ready = if has_armor {
            staged_armor >= 9 || (staged_armor >= 7 && staged_count >= min_wave + 1)
        } else {
            staged_count >= min_wave
        };
        if !launched
            && (wave_ready
                || (allow_near_engage
                    && nearest_enemy_dist <= NEAR_ENGAGE_RADIUS
                    && !attackers.is_empty()))
            && let Some(first) = objectives.first()
        {
            launched = true;
            target = Some(first.id);
        }
        if launched {
            let obj = target
                .and_then(|tid| objectives.iter().find(|o| o.id == tid))
                .or_else(|| objectives.first());
            let Some(obj) = obj else {
                return (false, None);
            };
            let is_aircraft = |id: u64| {
                self.substrate
                    .entities
                    .get(id)
                    .is_some_and(|e| e.category() == EntityCategory::Aircraft)
            };
            let lead_ground = attackers
                .iter()
                .filter(|u| !is_aircraft(u.id))
                .min_by_key(|u| squads::cell_distance((u.rx, u.ry), (obj.rx, obj.ry)))
                .map(|u| (u.rx, u.ry));
            let lead_ground_dist = lead_ground
                .map_or(0, |pt| squads::cell_distance(pt, (obj.rx, obj.ry)));
            for unit in attackers {
                if is_aircraft(unit.id)
                    && let Some(escort_cell) = lead_ground
                    && lead_ground_dist > 20
                {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(escort_cell),
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(escort_cell),
                        command: Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(escort_cell.0, escort_cell.1)),
                        },
                    });
                    continue;
                }
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Attack,
                        objective: Some(obj.id),
                        post: None,
                    })
                {
                    continue;
                }
                let command = if unit.can_attack_move {
                    Command::AttackMove {
                        entity_id: unit.id,
                        target: None,
                        destination: Some(TargetKind::Cell(obj.rx, obj.ry)),
                    }
                } else {
                    Command::Attack {
                        attacker_id: unit.id,
                        target_id: obj.id,
                    }
                };
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Attack,
                    objective: Some(obj.id),
                    post: None,
                    command,
                });
            }
        } else {
            for (rank, unit) in attackers.iter().enumerate() {
                let post = self.zone_spread_post(stage, rank, 2);
                let dist = squads::cell_distance((unit.rx, unit.ry), stage);
                if dist <= 5 {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Guard,
                            objective: None,
                            post: Some(post),
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Guard,
                        objective: None,
                        post: Some(post),
                        command: Command::Guard {
                            entity_id: unit.id,
                            target: Some(TargetKind::Cell(post.0, post.1)),
                        },
                    });
                    continue;
                }
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(post),
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Attack,
                    objective: None,
                    post: Some(post),
                    command: Command::Move {
                        entity_id: unit.id,
                        target_rx: post.0,
                        target_ry: post.1,
                    },
                });
            }
        }
        (launched, target)
    }

    fn planned_staging_cell(
        &self,
        anchor: (u16, u16),
        attackers: &[&UnitFacts],
        objective: Option<&RtsObjective>,
    ) -> (u16, u16) {
        if anchor != (0, 0) {
            if let Some(obj) = objective {
                let dx = i32::from(obj.rx) - i32::from(anchor.0);
                let dy = i32::from(obj.ry) - i32::from(anchor.1);
                let dist = dx.abs().max(dy.abs()).max(1);
                let step = dist.min(6);
                let sx = i32::from(anchor.0) + (dx * step) / dist;
                let sy = i32::from(anchor.1) + (dy * step) / dist;
                if let (Ok(rx), Ok(ry)) = (i16::try_from(sx), i16::try_from(sy))
                    && self.map_cell_in_bounds((rx, ry))
                {
                    return (rx as u16, ry as u16);
                }
            }
            return anchor;
        }
        let n = attackers.len() as u64;
        let sx = attackers.iter().map(|u| u64::from(u.rx)).sum::<u64>() / n.max(1);
        let sy = attackers.iter().map(|u| u64::from(u.ry)).sum::<u64>() / n.max(1);
        (sx as u16, sy as u16)
    }

    fn rts_enemy_objectives(
        &self,
        owner: InternedId,
        attackers: &[&UnitFacts],
    ) -> Vec<RtsObjective> {
        let count = attackers.len() as u64;
        let x = attackers.iter().map(|unit| u64::from(unit.rx)).sum::<u64>() / count.max(1);
        let y = attackers.iter().map(|unit| u64::from(unit.ry)).sum::<u64>() / count.max(1);
        let centre = (x as u16, y as u16);
        let mut raw = Vec::new();
        let mut house_nearest: std::collections::BTreeMap<InternedId, u32> =
            std::collections::BTreeMap::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() == owner
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit
                        | EntityCategory::Infantry
                        | EntityCategory::Aircraft
                        | EntityCategory::Structure
                )
                || !self.order_actor_admits(id)
                || self
                    .house_alliances
                    .is_allied(&self.interner, owner, actor.owner())
                || self
                    .houses
                    .get(&actor.owner())
                    .is_none_or(|house| house.is_defeated() || house.multiplay_passive())
            {
                continue;
            }
            let point = (actor.position.rx(), actor.position.ry());
            if !self.map_cell_in_bounds((point.0 as i16, point.1 as i16)) {
                continue;
            }
            let dist = squads::cell_distance(centre, point);
            if actor.category() == EntityCategory::Structure {
                house_nearest
                    .entry(actor.owner())
                    .and_modify(|best| *best = (*best).min(dist))
                    .or_insert(dist);
            }
            raw.push((
                actor.owner(),
                actor.is_harvester(),
                RtsObjective {
                    id,
                    rx: point.0,
                    ry: point.1,
                    mobile: actor.category() != EntityCategory::Structure,
                },
            ));
        }
        let focus_house = house_nearest
            .iter()
            .min_by_key(|&(&house, &dist)| (dist, house))
            .map(|(&house, _)| house);
        raw.sort_by_key(|(enemy_house, harvester, objective)| {
            let dist = squads::cell_distance(centre, (objective.rx, objective.ry));
            let local = dist <= 12 && objective.mobile && !harvester;
            let not_focus = focus_house.is_some_and(|focus| *enemy_house != focus);
            (
                !local,
                if local { false } else { not_focus },
                *harvester,
                dist,
                !objective.mobile,
                objective.id,
            )
        });
        raw.truncate(MAX_ATTACK_OBJECTIVES);
        raw.into_iter().map(|(_, _, obj)| obj).collect()
    }

    fn plan_reserve(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        mode: ReserveMode,
        orders: &mut Vec<PlannedOrder>,
    ) {
        let reserve_units: Vec<&UnitFacts> = units
            .iter()
            .filter(|unit| {
                !rts.defenders.contains_key(&unit.id)
                    && rts
                        .squads
                        .get(&unit.id)
                        .is_some_and(|assignment| assignment.role == SquadRole::Reserve)
            })
            .collect();
        if reserve_units.is_empty() {
            return;
        }
        match mode {
            ReserveMode::Occupy(target) => {
                let Some((rx, ry)) = self.resolve_rts_target_cell(target) else {
                    return;
                };
                self.plan_zone_hold(
                    rts,
                    &reserve_units,
                    (rx, ry),
                    OCCUPY_HOLD_RADIUS,
                    OCCUPY_ENGAGE_RADIUS,
                    3,
                    IssuedTask::Occupy,
                    IssuedTask::Occupy,
                    orders,
                );
            }
            ReserveMode::Escort(opt_id) => {
                let Some(leader_id) = opt_id.or(self.fps_controlled_entity) else {
                    return;
                };
                let Some(leader) = self.substrate.entities.get(leader_id) else {
                    return;
                };
                if !self.order_actor_admits(leader_id) {
                    return;
                }
                let leader_cell = (leader.position.rx(), leader.position.ry());
                let leader_target = match leader.attack_target.target() {
                    Some(TargetKind::Entity(eid))
                        if self.rts_directive_target_is_valid(
                            rts.owner,
                            RtsDirective::PrecisionStrike(RtsTarget::Entity(eid)),
                        ) =>
                    {
                        Some(eid)
                    }
                    _ => None,
                };
                let objectives = self.rts_enemy_objectives(rts.owner, &reserve_units);
                for unit in reserve_units {
                    if unit.id == leader_id {
                        continue;
                    }
                    let escort_target = leader_target.or_else(|| {
                        objectives
                            .iter()
                            .filter(|obj| {
                                let airborne = self
                                    .substrate
                                    .entities
                                    .get(obj.id)
                                    .is_some_and(|e| e.category() == EntityCategory::Aircraft);
                                (if airborne { unit.anti_air } else { unit.ground })
                                    && squads::cell_distance(leader_cell, (obj.rx, obj.ry)) <= 12
                            })
                            .min_by_key(|obj| (squads::cell_distance(leader_cell, (obj.rx, obj.ry)), obj.id))
                            .map(|obj| obj.id)
                    });
                    if let Some(tid) = escort_target {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Escort,
                                objective: Some(tid),
                                post: None,
                            })
                        {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Escort,
                            objective: Some(tid),
                            post: None,
                            command: Command::Attack {
                                attacker_id: unit.id,
                                target_id: tid,
                            },
                        });
                        continue;
                    }
                    if let Some(IssuedOrder {
                        task: IssuedTask::Escort,
                        objective: Some(previous),
                        post: Some(last_cell),
                    }) = rts.ordered.get(&unit.id).copied()
                        && previous == leader_id
                        && squads::cell_distance(last_cell, leader_cell) <= FOLLOW_REISSUE_CELLS
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Escort,
                        objective: Some(leader_id),
                        post: Some(leader_cell),
                        command: Command::MoveToObject {
                            entity_id: unit.id,
                            target_id: leader_id,
                        },
                    });
                }
            }
            ReserveMode::AreaDefense(target) => {
                let Some((rx, ry)) = self.resolve_rts_target_cell(target) else {
                    return;
                };
                self.plan_zone_hold(
                    rts,
                    &reserve_units,
                    (rx, ry),
                    AREA_DEFENSE_HOLD_RADIUS,
                    AREA_DEFENSE_ENGAGE_RADIUS,
                    4,
                    IssuedTask::Defend,
                    IssuedTask::Reinforce,
                    orders,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_zone_hold(
        &self,
        rts: &PlayerRts,
        reserve_units: &[&UnitFacts],
        (rx, ry): (u16, u16),
        hold_radius: u32,
        engage_radius: u32,
        spread_spacing: i16,
        engage_task: IssuedTask,
        move_task: IssuedTask,
        orders: &mut Vec<PlannedOrder>,
    ) {
        let objectives = self.rts_enemy_objectives(rts.owner, reserve_units);
        for (rank, unit) in reserve_units.iter().enumerate() {
            let local_threat = objectives
                .iter()
                .filter(|obj| {
                    let airborne = self
                        .substrate
                        .entities
                        .get(obj.id)
                        .is_some_and(|e| e.category() == EntityCategory::Aircraft);
                    (if airborne { unit.anti_air } else { unit.ground })
                        && squads::cell_distance((rx, ry), (obj.rx, obj.ry)) <= engage_radius
                })
                .min_by_key(|obj| (squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)), obj.id));
            if let Some(threat) = local_threat {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: engage_task,
                        objective: Some(threat.id),
                        post: None,
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: engage_task,
                    objective: Some(threat.id),
                    post: None,
                    command: Command::Attack {
                        attacker_id: unit.id,
                        target_id: threat.id,
                    },
                });
                continue;
            }
            let dist_center = squads::cell_distance((unit.rx, unit.ry), (rx, ry));
            let post = if dist_center > hold_radius + 3 {
                (rx, ry)
            } else {
                self.zone_spread_post((rx, ry), rank, spread_spacing)
            };
            let dist_post = squads::cell_distance((unit.rx, unit.ry), post);
            let settled = dist_center <= hold_radius && (rank == 0 || dist_post <= 3);
            if !settled {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: move_task,
                        objective: None,
                        post: Some(post),
                    })
                {
                    continue;
                }
                let command = if unit.can_attack_move {
                    Command::AttackMove {
                        entity_id: unit.id,
                        target: None,
                        destination: Some(TargetKind::Cell(post.0, post.1)),
                    }
                } else {
                    Command::Move {
                        entity_id: unit.id,
                        target_rx: post.0,
                        target_ry: post.1,
                    }
                };
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: move_task,
                    objective: None,
                    post: Some(post),
                    command,
                });
            } else {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Guard,
                        objective: None,
                        post: Some(post),
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Guard,
                    objective: None,
                    post: Some(post),
                    command: Command::Guard {
                        entity_id: unit.id,
                        target: Some(TargetKind::Cell(post.0, post.1)),
                    },
                });
            }
        }
    }

    fn plan_gi_deploy(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        prior_queues: &[&[PlannedOrder]],
        orders: &mut Vec<PlannedOrder>,
    ) {
        for unit in units {
            if !unit.deployer {
                continue;
            }
            let moving_this_pass = prior_queues.iter().any(|queue| {
                queue.iter().any(|order| {
                    order.unit == unit.id
                        && matches!(
                            order.command,
                            Command::Move { .. }
                                | Command::AttackMove { .. }
                                | Command::MoveToObject { .. }
                        )
                })
            });
            let issued_this_pass = prior_queues
                .iter()
                .flat_map(|q| q.iter())
                .any(|order| order.unit == unit.id);
            if unit.deployed {
                let stalled_deployed_mover = moving_this_pass
                    || matches!(
                        rts.ordered.get(&unit.id).map(|o| (o.task, o.post)),
                        Some((
                            IssuedTask::Evacuate
                                | IssuedTask::Reinforce
                                | IssuedTask::Escort
                                | IssuedTask::Occupy
                                | IssuedTask::Intercept,
                            _,
                        ))
                    )
                    || matches!(
                        rts.ordered.get(&unit.id),
                        Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            post: Some(post),
                            ..
                        }) if squads::cell_distance((unit.rx, unit.ry), *post) > 3
                    );
                if stalled_deployed_mover
                    && rts.ordered.get(&unit.id).copied()
                        != Some(IssuedOrder {
                            task: IssuedTask::DeployInfantry,
                            objective: None,
                            post: None,
                        })
                {
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::DeployInfantry,
                        objective: None,
                        post: None,
                        command: Command::ToggleInfantryDeploy {
                            entity_id: unit.id,
                        },
                    });
                }
                continue;
            }
            if moving_this_pass {
                continue;
            }
            let holds_post = unit.idle_guard
                || (!issued_this_pass
                    && matches!(
                        rts.ordered.get(&unit.id),
                        Some(IssuedOrder {
                            task: IssuedTask::Guard,
                            post: Some(post),
                            ..
                        }) if squads::cell_distance((unit.rx, unit.ry), *post) <= 2
                    ));
            if holds_post
                && rts.ordered.get(&unit.id).copied()
                    != Some(IssuedOrder {
                        task: IssuedTask::DeployInfantry,
                        objective: None,
                        post: None,
                    })
            {
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::DeployInfantry,
                    objective: None,
                    post: None,
                    command: Command::ToggleInfantryDeploy {
                        entity_id: unit.id,
                    },
                });
            }
        }
    }

    fn zone_spread_post(&self, (rx, ry): (u16, u16), rank: usize, spacing: i16) -> (u16, u16) {
        if rank == 0 || spacing <= 0 {
            return (rx, ry);
        }
        let diag = ((spacing * 3) / 4).max(1);
        let ring = [
            (spacing, 0),
            (-spacing, 0),
            (0, spacing),
            (0, -spacing),
            (diag, diag),
            (-diag, diag),
            (diag, -diag),
            (-diag, -diag),
        ];
        let layer = i16::try_from(((rank - 1) / ring.len()) + 1).unwrap_or(1);
        let (dx, dy) = ring[(rank - 1) % ring.len()];
        let cx = (rx as i16).saturating_add(dx.saturating_mul(layer));
        let cy = (ry as i16).saturating_add(dy.saturating_mul(layer));
        if cx >= 0 && cy >= 0 && self.map_cell_in_bounds((cx, cy)) {
            (cx as u16, cy as u16)
        } else {
            (rx, ry)
        }
    }

    fn pending_deploy_mcv_site<'r>(
        &self,
        owner: InternedId,
        rules: &'r RuleSet,
    ) -> Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> {
        if !self
            .houses
            .get(&owner)
            .is_some_and(|house| house.build_const_order().is_empty())
        {
            return None;
        }
        let mut best: Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> = None;
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner
                || !self.order_actor_admits(id)
                || self.fps_controlled_entity == Some(id)
            {
                continue;
            }
            let Some(yard) = self
                .entity_object_type(actor, rules)
                .and_then(|ty| ty.deploys_into.as_deref())
                .and_then(|name| rules.object(name))
                .filter(|ty| ty.build_const_eligible())
            else {
                continue;
            };
            if !self.can_deploy_slash_unload(id, rules) {
                continue;
            }
            let (rx, ry) = (actor.position.rx(), actor.position.ry());
            let (ox, oy) = super::world_spawn::deploy_origin_from_unit_cell(rx, ry, &yard.foundation);
            let (w, h) = yard.foundation.dimensions();
            if best.is_none_or(|(prev_id, ..)| id < prev_id) {
                best = Some((id, rx, ry, ox, oy, w as i16, h as i16, yard));
            }
        }
        best
    }

    fn classify_mcv_site_blockers(
        &self,
        owner: InternedId,
        mcv_id: u64,
        (ox, oy, w, h): (i16, i16, i16, i16),
        yard: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
    ) -> (bool, bool) {
        let lifted = crate::sim::build_site::LiftedUnit::read(self, mcv_id);
        if crate::sim::build_site::can_place_building_at(
            self,
            rules,
            registry,
            yard,
            (ox, oy),
            None,
            None,
            Some(&lifted),
        ) {
            return (false, false);
        }
        let mut has_movable_blocker = false;
        for dy in 0..h {
            for dx in 0..w {
                let cx = ox.saturating_add(dx);
                let cy = oy.saturating_add(dy);
                if !self.map_cell_in_bounds((cx, cy)) {
                    continue;
                }
                for member in self.cell_objects((cx as u16, cy as u16), MovementLayer::Ground) {
                    let CellObjectMember::Entity(id) = member else {
                        continue;
                    };
                    if id == mcv_id {
                        continue;
                    }
                    if let Some(actor) = self.substrate.entities.get(id)
                        && actor.owner() == owner
                        && self.fps_controlled_entity != Some(id)
                        && self.order_actor_admits(id)
                        && matches!(
                            actor.category(),
                            EntityCategory::Unit | EntityCategory::Infantry
                        )
                    {
                        has_movable_blocker = true;
                    }
                }
            }
        }
        (has_movable_blocker, !has_movable_blocker)
    }

    fn find_nearby_deployable_mcv_cell(
        &self,
        mcv_id: u64,
        (mcv_rx, mcv_ry): (u16, u16),
        yard: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
    ) -> Option<(u16, u16)> {
        let lifted = crate::sim::build_site::LiftedUnit::read(self, mcv_id);
        for radius in 1_i16..=8 {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius {
                        continue;
                    }
                    let cx = i16::try_from(mcv_rx).ok()?.saturating_add(dx);
                    let cy = i16::try_from(mcv_ry).ok()?.saturating_add(dy);
                    if !self.map_cell_in_bounds((cx, cy)) {
                        continue;
                    }
                    let (tx, ty) = (cx as u16, cy as u16);
                    let origin = super::world_spawn::deploy_origin_from_unit_cell(
                        tx,
                        ty,
                        &yard.foundation,
                    );
                    if crate::sim::build_site::can_place_building_at(
                        self,
                        rules,
                        registry,
                        yard,
                        origin,
                        None,
                        None,
                        Some(&lifted),
                    ) {
                        return Some((tx, ty));
                    }
                }
            }
        }
        None
    }

    fn mcv_safe_perimeter_posts(
        &self,
        (mcv_rx, mcv_ry): (u16, u16),
        rect: (i16, i16, i16, i16),
    ) -> Vec<(u16, u16)> {
        const RING_OFFSETS: [(i16, i16); 8] = [
            (5, 0),
            (-5, 0),
            (0, 5),
            (0, -5),
            (4, 4),
            (-4, 4),
            (4, -4),
            (-4, -4),
        ];
        let mut posts = Vec::new();
        for (dx, dy) in RING_OFFSETS {
            let cx = (mcv_rx as i16).saturating_add(dx);
            let cy = (mcv_ry as i16).saturating_add(dy);
            if cx < 0 || cy < 0 || !self.map_cell_in_bounds((cx, cy)) {
                continue;
            }
            let cell = (cx as u16, cy as u16);
            if !cell_in_mcv_exclusion(cell, rect) {
                posts.push(cell);
            }
        }
        posts
    }

    fn mcv_evacuation_cell(
        &self,
        (urx, ury): (u16, u16),
        (mcv_rx, mcv_ry): (u16, u16),
        rect: (i16, i16, i16, i16),
    ) -> Option<(u16, u16)> {
        let mut dx = (urx as i16) - (mcv_rx as i16);
        let dy = (ury as i16) - (mcv_ry as i16);
        if dx == 0 && dy == 0 {
            dx = 1;
        }
        let step_x = dx.signum() * 5;
        let step_y = dy.signum() * 5;
        let preferred = [
            (step_x, step_y),
            (step_x, 0),
            (0, step_y),
            (5, 0),
            (-5, 0),
            (0, 5),
            (0, -5),
            (4, 4),
            (-4, 4),
            (4, -4),
            (-4, -4),
        ];
        for (ox, oy) in preferred {
            let cx = (mcv_rx as i16).saturating_add(ox);
            let cy = (mcv_ry as i16).saturating_add(oy);
            if cx < 0 || cy < 0 || !self.map_cell_in_bounds((cx, cy)) {
                continue;
            }
            let cell = (cx as u16, cy as u16);
            if cell_in_mcv_exclusion(cell, rect) {
                continue;
            }
            if self
                .cell_objects(cell, MovementLayer::Ground)
                .any(|member| match member {
                    CellObjectMember::Entity(id) => self
                        .substrate
                        .entities
                        .get(id)
                        .is_some_and(|e| e.category() == EntityCategory::Structure),
                    _ => true,
                })
            {
                continue;
            }
            return Some(cell);
        }
        self.mcv_safe_perimeter_posts((mcv_rx, mcv_ry), rect)
            .into_iter()
            .next()
    }

    fn delegated_force_snapshot(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> (usize, usize, usize, usize, BTreeMap<InternedId, usize>) {
        let mut infantry_count = 0_usize;
        let mut vehicle_count = 0_usize;
        let mut aircraft_count = 0_usize;
        let mut aa_count = 0_usize;
        let mut counts = BTreeMap::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner || !self.order_actor_admits(id) || actor.is_harvester() {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            if !combat_type(ty) {
                continue;
            }
            match actor.category() {
                EntityCategory::Infantry => infantry_count += 1,
                EntityCategory::Unit => vehicle_count += 1,
                EntityCategory::Aircraft => aircraft_count += 1,
                _ => continue,
            }
            let (anti_air, _, _) = weapon_capabilities(rules, ty);
            if anti_air {
                aa_count += 1;
            }
            *counts.entry(actor.type_ref()).or_insert(0) += 1;
        }
        (infantry_count, vehicle_count, aircraft_count, aa_count, counts)
    }

    fn delegated_building_snapshot(&self, owner: InternedId, rules: &RuleSet) -> BuildingCounts {
        let mut counts = BuildingCounts::default();
        for actor in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            let id = actor.stable_id();
            if actor.owner() != owner || !self.order_actor_admits(id) {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            if ty.power > 0 {
                counts.power_plants += 1;
            }
            if is_refinery_building(rules, ty) {
                counts.refineries += 1;
            }
            if ty.factory_type() == Some(FactoryType::InfantryType) {
                counts.barracks += 1;
            }
            if ty.radar {
                counts.radars += 1;
            }
            if is_tech_center(rules, ty) {
                counts.tech_centers += 1;
            }
            if ty.factory_type() == Some(FactoryType::AircraftType) {
                counts.airfields += 1;
            }
            if is_defense_turret(rules, ty) {
                counts.defenses += 1;
                if ty.anti_air_value > 0 {
                    counts.aa_defenses += 1;
                }
                if ty.anti_armor_value > 0
                    || ty.anti_infantry_value > 0
                    || (ty.primary().is_some() && ty.anti_air_value == 0)
                {
                    counts.ground_defenses += 1;
                }
            }
        }
        counts
    }

    fn find_fallback_building_site(
        &self,
        owner: InternedId,
        owner_name: &str,
        ty: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        prefer_perimeter: bool,
    ) -> Option<(i16, i16)> {
        let base = self
            .houses
            .get(&owner)
            .map(|h| h.base_plan_center())
            .filter(|&c| c != (0, 0))
            .unwrap_or_else(|| self.rts_defense_anchor(owner, &[]));
        if base == (0, 0) {
            return None;
        }
        let cx = i16::try_from(base.0).ok()?;
        let cy = i16::try_from(base.1).ok()?;
        if prefer_perimeter {
            let mut enemy_dir: Option<(u16, u16)> = None;
            let mut best_enemy_dist = u32::MAX;
            let mut existing_defenses: Vec<(i16, i16)> = Vec::new();
            for actor in self.substrate.entities.values() {
                if !self.order_actor_admits(actor.stable_id()) {
                    continue;
                }
                let pt = (actor.position.rx(), actor.position.ry());
                if actor.owner() == owner
                    && actor.category() == EntityCategory::Structure
                    && self
                        .entity_object_type(actor, rules)
                        .is_some_and(|bty| is_defense_turret(rules, bty))
                {
                    existing_defenses.push((pt.0 as i16, pt.1 as i16));
                    continue;
                }
                if actor.owner() != owner
                    && !self
                        .house_alliances
                        .is_allied(&self.interner, owner, actor.owner())
                    && self
                        .houses
                        .get(&actor.owner())
                        .is_some_and(|h| !h.is_defeated() && !h.multiplay_passive())
                    && matches!(
                        actor.category(),
                        EntityCategory::Structure | EntityCategory::Unit | EntityCategory::Infantry
                    )
                {
                    let d = squads::cell_distance(base, pt);
                    if d < best_enemy_dist {
                        best_enemy_dist = d;
                        enemy_dir = Some(pt);
                    }
                }
            }
            let mut best_site: Option<((i32, i32, i32), (i16, i16))> = None;
            for radius in 4_i16..=11 {
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx.abs() != radius && dy.abs() != radius {
                            continue;
                        }
                        let sx = cx.saturating_add(dx);
                        let sy = cy.saturating_add(dy);
                        if sx < 0 || sy < 0 || !self.map_cell_in_bounds((sx, sy)) {
                            continue;
                        }
                        if !(production::is_within_build_area(
                            self,
                            rules,
                            owner_name,
                            ty,
                            sx as u16,
                            sy as u16,
                        ) && crate::sim::build_site::can_place_building_at(
                            self,
                            rules,
                            registry,
                            ty,
                            (sx, sy),
                            None,
                            None,
                            None,
                        )) {
                            continue;
                        }
                        let crowded = i32::from(existing_defenses.iter().any(|&(ex, ey)| {
                            (ex - sx).abs().max((ey - sy).abs()) < 3
                        }));
                        let enemy_dist = enemy_dir.map_or(i32::from(radius), |(ex, ey)| {
                            (i32::from(ex) - i32::from(sx))
                                .abs()
                                .max((i32::from(ey) - i32::from(sy)).abs())
                        });
                        let ring_bias = (i32::from(radius) - 6).abs();
                        let score = (crowded, enemy_dist, ring_bias);
                        if best_site.is_none_or(|(best_score, _)| score < best_score) {
                            best_site = Some((score, (sx, sy)));
                        }
                    }
                }
            }
            if let Some((_, site)) = best_site {
                return Some(site);
            }
        }
        let scan_radii: &[i16] =
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18];
        for &radius in scan_radii {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs() != radius && dy.abs() != radius {
                        continue;
                    }
                    let sx = cx.saturating_add(dx);
                    let sy = cy.saturating_add(dy);
                    if sx < 0 || sy < 0 || !self.map_cell_in_bounds((sx, sy)) {
                        continue;
                    }
                    if production::is_within_build_area(
                        self,
                        rules,
                        owner_name,
                        ty,
                        sx as u16,
                        sy as u16,
                    ) && crate::sim::build_site::can_place_building_at(
                        self,
                        rules,
                        registry,
                        ty,
                        (sx, sy),
                        None,
                        None,
                        None,
                    ) {
                        return Some((sx, sy));
                    }
                }
            }
        }
        None
    }
}

#[derive(Default)]
struct BuildingCounts {
    power_plants: usize,
    refineries: usize,
    barracks: usize,
    radars: usize,
    tech_centers: usize,
    airfields: usize,
    defenses: usize,
    aa_defenses: usize,
    ground_defenses: usize,
}

fn is_refinery_building(rules: &RuleSet, ty: &ObjectType) -> bool {
    ty.refinery
        || rules
            .build_refinery_types
            .iter()
            .any(|refinery| refinery.eq_ignore_ascii_case(&ty.id))
}

fn is_tech_center(rules: &RuleSet, ty: &ObjectType) -> bool {
    rules.is_build_tech(&ty.id) && !ty.naval
}

fn is_defense_turret(rules: &RuleSet, ty: &ObjectType) -> bool {
    !ty.wall
        && !ty.gate
        && !ty.naval
        && !ty.construction_yard
        && !is_refinery_building(rules, ty)
        && !ty.weapons_factory
        && ty.deploys_into.is_none()
        && ty.undeploys_into.is_none()
        && ty.power <= 0
        && ty.factory_type().is_none()
        && ty.super_weapon.is_none()
        && (ty.primary().is_some()
            || ty.anti_air_value > 0
            || ty.anti_armor_value > 0
            || ty.anti_infantry_value > 0)
}

fn cell_in_mcv_exclusion((rx, ry): (u16, u16), (ox, oy, w, h): (i16, i16, i16, i16)) -> bool {
    let x = i16::try_from(rx).unwrap_or(i16::MAX);
    let y = i16::try_from(ry).unwrap_or(i16::MAX);
    x >= ox.saturating_sub(1)
        && x <= ox.saturating_add(w)
        && y >= oy.saturating_sub(1)
        && y <= oy.saturating_add(h)
}

fn delegated_combat_unit_eligible(rules: &RuleSet, ty: &ObjectType) -> bool {
    if !combat_type(ty) || ty.naval || ty.engineer || ty.agent || ty.thief || ty.ivan {
        return false;
    }
    if matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle)
        && ty.passengers > 1
        && ty.prevent_attack_move
    {
        return false;
    }
    let Some(name) = ty.weapon_at(0) else {
        return false;
    };
    let Some(weapon) = rules.weapon(name) else {
        return true;
    };
    if matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle)
        && ty.passengers >= 4
        && ty.anti_air_value == 0
        && weapon.damage < 80
    {
        return false;
    }
    !weapon.suicide && weapon.damage > 0 && weapon.range_leptons >= 512
}

fn strategic_army_score(
    rules: &RuleSet,
    ty: &ObjectType,
    count_owned: usize,
    aa_count: usize,
    combat_total: usize,
    tech_centers: usize,
) -> i32 {
    let (anti_air, ground, damage) = weapon_capabilities(rules, ty);
    let aa_needed = aa_count.saturating_mul(5) < combat_total.max(5);
    let aa_bonus = if anti_air && aa_needed {
        2200
    } else if anti_air && !ground {
        -600
    } else if anti_air {
        40
    } else {
        0
    };
    let ground_bonus = if ground { 250 } else { 0 };
    let is_vehicle = matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle);
    let armor_backbone = if is_vehicle && ground && ty.strength >= 250 {
        1200
    } else {
        0
    };
    // Reward Battle Lab Tier-3 powerhouses (Prism, Mirage, Apoc, Mastermind, Disc)
    // and long-range siege armor (`SREF`) that outranges Tesla/Gatling towers.
    let tech_bonus = if tech_centers > 0 && ty.tech_level >= 6 && ty.cost >= 1000 && ground {
        2000
    } else {
        0
    };
    let primary_weapon = ty.weapon_at(0).and_then(|name| rules.weapon(name));
    let range_leptons = primary_weapon.map_or(0, |w| w.range_leptons);
    let range_bonus = if tech_centers > 0 && combat_total >= 4 && range_leptons >= 2048 {
        850
    } else if range_leptons >= 1792 {
        220
    } else {
        0
    };
    let rof = primary_weapon.map_or(45, |w| w.rof.max(15));
    let firepower = damage.max(0).saturating_mul(60) / rof;
    let hp_score = ty.strength.max(0);
    let repeat_penalty = i32::try_from(count_owned.min(12))
        .unwrap_or(12)
        .saturating_mul(180);
    (firepower.saturating_mul(3)
        + hp_score
        + aa_bonus
        + ground_bonus
        + armor_backbone
        + tech_bonus
        + range_bonus)
        .saturating_sub(repeat_penalty)
}

fn weapon_capabilities(rules: &RuleSet, ty: &ObjectType) -> (bool, bool, i32) {
    let mut anti_air = false;
    let mut ground = false;
    let mut damage = 0;
    for index in 0..ty.weapon_record_count() {
        let Some(name) = ty.weapon_at(index) else {
            continue;
        };
        let Some(weapon) = rules.weapon(name) else {
            continue;
        };
        damage = damage.max(weapon.damage.max(0));
        match rules.weapon_projectile(weapon) {
            Some(projectile) => {
                anti_air |= projectile.aa;
                ground |= projectile.ag;
            }
            // A weapon naming no projectile section reads the reader's
            // defaults, AA=no / AG=yes, exactly as weapon selection does.
            None => ground = true,
        }
    }
    (anti_air, ground, damage)
}

fn combat_type(ty: &ObjectType) -> bool {
    !ty.resource_gatherer
        && (0..ty.weapon_record_count()).any(|index| ty.weapon_at(index).is_some())
}

#[cfg(all(test, tests_sim_world_p_s))]
mod tests {
    use super::*;
    use crate::sim::house_state::HouseState;
    use crate::sim::world::TickLane;
    use crate::sim::world::entry_test_fixture::fixture_with_rules;
    use std::collections::BTreeSet;

    const SOLDIER_RULES: &str = "[InfantryTypes]\n2=SOLDIER\n[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n";

    /// A ground-only rifle plus an anti-air infantry and projectile, with the
    /// stock HORNET as the air threat.
    const SQUAD_RULES: &str = "[InfantryTypes]\n2=SOLDIER\n3=AAGI\n[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n[AAGI]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=AAGun\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[AAGun]\nDamage=30\nRange=6\nWarhead=SA\nProjectile=MissileAA\n[MissileAA]\nAA=yes\nAG=no\n";

    fn setup(
        rules_text: &str,
    ) -> (
        Simulation,
        RuleSet,
        crate::rules::overlay_types::OverlayTypeRegistry,
        InternedId,
        InternedId,
    ) {
        let (mut sim, rules, registry) = fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, None, false, 0, 10));
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((15, 15)));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        (sim, rules, registry, player, enemy)
    }

    fn spawn(
        sim: &mut Simulation,
        rules: &RuleSet,
        registry: &crate::rules::overlay_types::OverlayTypeRegistry,
        kind: &str,
        owner: &str,
        rx: u16,
        ry: u16,
    ) -> u64 {
        sim.spawn_object_with_overlay_registry(kind, owner, rx, ry, 0, rules, registry)
            .unwrap()
    }

    fn combat_pass(sim: &mut Simulation, rules: &RuleSet) -> Vec<Command> {
        let mut controller = sim.player_rts.take().expect("controller");
        let mut generated = Vec::new();
        sim.delegated_combat(&mut controller, rules, |command| generated.push(command));
        sim.player_rts = Some(controller);
        generated
    }

    fn actor_of(command: &Command) -> Option<u64> {
        match command {
            Command::Move { entity_id, .. }
            | Command::MoveToObject { entity_id, .. }
            | Command::Stop { entity_id }
            | Command::Attack {
                attacker_id: entity_id,
                ..
            }
            | Command::AttackMove { entity_id, .. }
            | Command::Guard { entity_id, .. } => Some(*entity_id),
            _ => None,
        }
    }

    #[test]
    fn local_delegation_preserves_human_house_and_rejects_network() {
        let mut sim = Simulation::new();
        let player = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 8000, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.player_rts_delegated());
        assert!(sim.set_player_rts_directive(RtsDirective::Autonomous));
        assert!(sim.owner_is_human(player));
        assert!(sim.set_player_rts_delegated(false));
        assert!(!sim.player_rts_delegated());
        assert!(!sim.set_player_rts_directive(RtsDirective::Autonomous));
        assert_eq!(sim.session.current_house(), Some(player));
        assert_eq!(production::credits_for_owner(&sim, "Americans"), 8000);
        sim.session.set_game_mode(ScenarioGameMode::Lan);
        assert!(!sim.set_player_rts_delegated(true));
    }

    #[test]
    fn delegated_starting_yard_builds_with_a_retained_base_center() {
        let Some(retail) =
            crate::rules::retail_ini_fixture::retail_battle_rules_for_map("XMP03T4.MAP")
        else {
            return;
        };
        let rules = retail.rules;
        let registry = rules.overlay_registry();
        let mut sim = Simulation::with_seed(31);
        sim.intern_rule_type_ids(&rules);
        sim.resolve_type_handles(&rules);
        let player = sim.interner.intern("Americans");
        let rival = sim.interner.intern("Russians");
        let mut house = HouseState::new(player, 0, Some(player), true, 10_000, 10);
        let start = (16, 16);
        house.set_base_center(start);
        house.anchor_base_plan(start);
        sim.houses.register(house);
        sim.houses
            .register(HouseState::new(rival, 1, Some(rival), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        sim.session.game_options_mut_for_test().short_game = false;
        crate::sim::arena_fixture::flat_arena(&mut sim, &rules);
        assert!(sim.map_cell_in_bounds((start.0 as i16, start.1 as i16)));
        let yard = sim
            .spawn_object_with_overlay_registry(
                "GACNST",
                "Americans",
                start.0,
                start.1,
                0,
                &rules,
                registry,
            )
            .expect("starting construction yard");
        sim.spawn_object_with_overlay_registry("NACNST", "Russians", 25, 24, 0, &rules, registry)
            .expect("rival construction yard");
        assert!(sim.houses[&player].base_plan().nodes().is_empty());
        assert_ne!(sim.houses[&player].base_plan_center(), (0, 0));
        assert!(sim.set_player_rts_delegated(true));
        for _ in 0..900 {
            sim.advance_master_frame(
                &[],
                &rules,
                Some(registry),
                67,
                TickLane::Ordinary,
                false,
                FrameEffects::default(),
            )
            .unwrap();
            if sim.substrate.entities.values().any(|building| {
                building.owner() == player
                    && building.stable_id() != yard
                    && building.category() == EntityCategory::Structure
                    && sim.order_actor_admits(building.stable_id())
            }) {
                assert!(sim.owner_is_human(player));
                return;
            }
        }
        let house = &sim.houses[&player];
        let ready = production::ready_buildings_for_owner(&sim, &rules, "Americans");
        let options = production::build_options_for_owner(&sim, &rules, "Americans");
        let enabled: Vec<_> = options
            .iter()
            .filter(|option| option.enabled)
            .map(|option| sim.interner.resolve(option.type_id))
            .collect();
        panic!(
            "RTS delegate did not place its first building at tick {}. Delegated: {}. Yards: {:?}. Plan: {:?}. Money: {}. Factory: {:?}. Ready: {:?}. Enabled: {:?}.",
            sim.session.tick(),
            sim.player_rts_delegated(),
            house.build_const_order(),
            house.base_plan().nodes(),
            production::credits_for_owner(&sim, "Americans"),
            sim.production
                .factories()
                .view(player, ProductionCategory::Building)
                .map(|slot| (
                    slot.progress,
                    slot.on_hold,
                    slot.suspended,
                    slot.object.is_some()
                )),
            ready
                .iter()
                .map(|building| sim.interner.resolve(building.type_id))
                .collect::<Vec<_>>(),
            enabled,
        );
    }

    #[test]
    fn rts_orders_skip_the_fps_unit_until_it_is_released() {
        let (mut sim, rules, registry) = fixture_with_rules(SOLDIER_RULES);
        let first = sim
            .spawn_object_with_overlay_registry(
                "SOLDIER",
                "Americans",
                15,
                15,
                0,
                &rules,
                &registry,
            )
            .unwrap();
        let second = sim
            .spawn_object_with_overlay_registry(
                "SOLDIER",
                "Americans",
                16,
                15,
                0,
                &rules,
                &registry,
            )
            .unwrap();
        let order = |entity_id| Command::Move {
            entity_id,
            target_rx: 18,
            target_ry: 15,
        };
        sim.take_fps_unit_control(first, &rules);
        assert_eq!(sim.click_order_receivers(&[first, second], false), [second]);
        assert!(!sim.apply_command("Americans", &order(first), Some(&rules)));
        assert!(!sim.apply_command(
            "Americans",
            &Command::Stop { entity_id: first },
            Some(&rules)
        ));
        assert!(sim.apply_command("Americans", &order(second), Some(&rules)));
        sim.set_fps_controlled_entity(None);
        assert!(sim.apply_command("Americans", &order(first), Some(&rules)));
        sim.session.set_game_mode(ScenarioGameMode::Lan);
        sim.take_fps_unit_control(first, &rules);
        assert_eq!(
            sim.click_order_receivers(&[first, second], false),
            [first, second]
        );
        assert!(sim.apply_command("Americans", &order(first), Some(&rules)));
    }

    #[test]
    fn attack_never_drags_the_home_and_mining_guards() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((10, 18)));
        let friendlies: Vec<u64> = [
            (10, 18),
            (11, 18),
            (9, 18),
            (10, 19),
            (11, 19),
            (12, 18),
            (12, 19),
            (13, 18),
        ]
        .into_iter()
        .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
        .collect();
        let _enemy_unit = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 22);
        assert!(sim.map_cell_in_bounds((26, 22)));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Autonomous));
        let generated = combat_pass(&mut sim, &rules);
        let mut guarding = BTreeSet::new();
        let mut attacking = BTreeSet::new();
        for command in &generated {
            match command {
                Command::Guard { entity_id, .. } => {
                    guarding.insert(*entity_id);
                }
                Command::Attack { attacker_id, .. }
                | Command::AttackMove {
                    entity_id: attacker_id,
                    ..
                } => {
                    attacking.insert(*attacker_id);
                }
                _ => {}
            }
        }
        assert!(!attacking.is_empty(), "the attack squad advances");
        assert!(!guarding.is_empty(), "home and mining guards stay posted");
        assert!(attacking.iter().all(|id| friendlies.contains(id)));
        assert!(guarding.iter().all(|id| friendlies.contains(id)));
        assert!(attacking.is_disjoint(&guarding));
        let controller = sim.player_rts.as_ref().unwrap();
        for id in &attacking {
            assert_eq!(controller.squads[id].role, SquadRole::Attack);
        }
        for id in &guarding {
            assert!(matches!(
                controller.squads[id].role,
                SquadRole::HomeGuard | SquadRole::Patrol
            ));
        }
        // Both tasks emitted in the same pass, so they run in parallel.
        assert_eq!(guarding.len() + attacking.len(), friendlies.len());
    }

    #[test]
    fn defend_sends_the_nearest_capable_squad_for_an_air_threat() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SQUAD_RULES);
        let ground = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 16, 15);
        let anti_air = spawn(&mut sim, &rules, &registry, "AAGI", "Americans", 18, 15);
        let _far = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let aircraft = spawn(&mut sim, &rules, &registry, "HORNET", "Russians", 17, 15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Autonomous));
        let generated = combat_pass(&mut sim, &rules);
        let attackers: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::Attack {
                    attacker_id,
                    target_id,
                } if *target_id == aircraft => Some(*attacker_id),
                _ => None,
            })
            .collect();
        assert_eq!(attackers, [anti_air], "only the anti-air squad answers");
        assert!(!attackers.contains(&ground));
        let controller = sim.player_rts.as_ref().unwrap();
        assert_eq!(controller.defenders.get(&anti_air), Some(&aircraft));
    }

    #[test]
    fn guard_intercepts_a_threat_then_returns_to_its_post() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _guards: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let threat = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 17, 15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Autonomous));
        let generated = combat_pass(&mut sim, &rules);
        let interceptors: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::Attack {
                    attacker_id,
                    target_id,
                } if *target_id == threat => Some(*attacker_id),
                _ => None,
            })
            .collect();
        assert!(!interceptors.is_empty(), "guards engage a nearby threat");
        sim.uninit_with_rules(threat, &rules);
        let generated = combat_pass(&mut sim, &rules);
        let returned: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::Guard { entity_id, .. } if interceptors.contains(entity_id) => {
                    Some(*entity_id)
                }
                _ => None,
            })
            .collect();
        let expected: BTreeSet<u64> = interceptors.into_iter().collect();
        let actual: BTreeSet<u64> = returned.into_iter().collect();
        assert_eq!(actual, expected, "the guards resume their posts");
    }

    #[test]
    fn escort_follows_fps_unit_and_fights_nearby_threats() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        // Three home-side guards and two mobile escort units; the piloted one
        // is excluded from every squad and followed automatically via Escort(None).
        let home: Vec<u64> = [(15, 15), (16, 15), (14, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let fps = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let follower = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12);
        let other = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 13);
        let far_foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 29, 29);
        sim.take_fps_unit_control(fps, &rules);
        assert_eq!(sim.fps_controlled_entity, Some(fps));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.player_rts_directive_admits(RtsDirective::Escort(None)));
        assert!(!sim.player_rts_directive_admits(RtsDirective::Escort(Some(far_foe))));
        assert!(sim.set_player_rts_directive(RtsDirective::Escort(None)));
        let generated = combat_pass(&mut sim, &rules);
        let followers: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::MoveToObject {
                    entity_id,
                    target_id,
                } if *target_id == fps => Some(*entity_id),
                _ => None,
            })
            .collect();
        assert_eq!(followers, [follower, other]);
        assert!(
            generated
                .iter()
                .all(|command| actor_of(command) != Some(fps))
        );
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Guard { entity_id, .. } if home.contains(entity_id)
        )));
        // When a threat gets within 12 cells of the FPS unit, escorts assist in combat.
        let near_foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 12, 18);
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Attack { attacker_id, target_id }
                if followers.contains(attacker_id) && *target_id == near_foe
        )));
        assert_eq!(sim.substrate.entities.get(fps).unwrap().owner(), player);
    }

    #[test]
    fn a_dead_attack_target_falls_back_to_the_next_enemy() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let friendlies: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14), (15, 16), (14, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let first = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 22, 22);
        let second = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 23, 22);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(RtsTarget::Entity(first))));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Attack { target_id, .. } if *target_id == first
        )));
        sim.uninit_with_rules(first, &rules);
        let generated = combat_pass(&mut sim, &rules);
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::Autonomous)
        );
        let second_cell = (
            sim.substrate.entities.get(second).unwrap().position.rx(),
            sim.substrate.entities.get(second).unwrap().position.ry(),
        );
        assert!(generated.iter().any(|command| match command {
            Command::Attack { target_id, .. } => *target_id == second,
            Command::AttackMove {
                destination: Some(TargetKind::Cell(rx, ry)),
                ..
            } => (*rx, *ry) == second_cell,
            _ => false,
        }));
        assert!(
            generated
                .iter()
                .all(|command| { actor_of(command).is_none_or(|id| friendlies.contains(&id)) })
        );
    }

    #[test]
    fn precision_strike_cell_drives_attack_squad_to_target_cell() {
        let mut rules_with_amove = String::from(SOLDIER_RULES);
        rules_with_amove.push_str("[SOLDIER]\nCanPassiveAquire=yes\n");
        let (mut sim, rules, registry, _player, _enemy) = setup(&rules_with_amove);
        let friendlies: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let target_cell = RtsTarget::Cell { rx: 24, ry: 20 };
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(target_cell)));
        let generated = combat_pass(&mut sim, &rules);
        let directed = generated.iter().any(|command| match command {
            Command::AttackMove {
                entity_id,
                destination: Some(TargetKind::Cell(24, 20)),
                ..
            }
            | Command::Move {
                entity_id,
                target_rx: 24,
                target_ry: 20,
            } => friendlies.contains(entity_id),
            _ => false,
        });
        assert!(directed, "attack squad advances to aimed ground cell: {generated:?}");
    }

    #[test]
    fn planned_attack_stages_scattered_forces_before_assaulting() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((10, 18)));
        let _home: Vec<u64> = [(10, 18), (11, 18), (9, 18), (10, 19)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        // Scattered stragglers far from forward staging point (~16, 20), and enemy > DEFEND_RADIUS away.
        let straggler_a = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 8);
        let straggler_b = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 8);
        let enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 22);
        assert!(sim.map_cell_in_bounds((26, 22)));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PlannedAttack));
        let generated = combat_pass(&mut sim, &rules);
        assert!(
            !generated.iter().any(|c| matches!(c, Command::Attack { target_id, .. } if *target_id == enemy)),
            "scattered stragglers should stage together before attacking the enemy"
        );
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Move { entity_id, .. } if *entity_id == straggler_a || *entity_id == straggler_b
        )));
    }

    #[test]
    fn occupy_moves_into_zone_and_guards_or_defends_zone() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 15);
        let far = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 20, 20);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 24, ry: 20 })));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Guard { entity_id, target: Some(TargetKind::Cell(24, 20)) } if *entity_id == far
        )));

        // Far outside radius moves first before guarding.
        let mover = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 4, 4);
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Move { entity_id, target_rx: 24, target_ry: 20 }
            | Command::AttackMove { entity_id, destination: Some(TargetKind::Cell(24, 20)), .. }
            if *entity_id == mover
        )));
    }

    #[test]
    fn area_defense_reinforces_and_counterattacks_threat_near_zone() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 15);
        let defender = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 22, 22);
        let threat = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 25, 22);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::AreaDefense(RtsTarget::Cell { rx: 24, ry: 22 })));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Attack { attacker_id, target_id } if *attacker_id == defender && *target_id == threat
        )));
    }

    #[test]
    fn mcv_deploy_evacuates_blocking_units_and_keeps_guard_posts_outside() {
        let mcv_rules = concat!(
            "[AI]\nBuildConst=GACNST\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[InfantryTypes]\n2=SOLDIER\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[AMCV]\nCost=3000\nStrength=600\nSpeed=4\nSpeedType=Track\nTechLevel=1\nOwner=Americans\nDeploysInto=GACNST\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=4x4\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                mcv_rules,
                &art,
            );
        let player = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let _mcv = spawn(&mut sim, &rules, &registry, "AMCV", "Americans", 16, 16);
        let blocker = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 16, 17);
        assert!(sim.set_player_rts_delegated(true));

        let prod_cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            !prod_cmds.iter().any(|c| matches!(c, Command::DeployMcv { .. })),
            "do not spam DeployMcv while friendly blocker still occupies foundation"
        );

        let combat_cmds = combat_pass(&mut sim, &rules);
        let evac_move = combat_cmds.iter().find_map(|c| match c {
            Command::Move {
                entity_id,
                target_rx,
                target_ry,
            } if *entity_id == blocker => Some((*target_rx, *target_ry)),
            _ => None,
        });
        let post = evac_move.expect("blocking soldier must evacuate MCV footprint");
        assert!(
            !cell_in_mcv_exclusion(post, (15, 15, 4, 4)),
            "evacuation target {post:?} must be outside MCV deploy footprint"
        );
    }

    #[test]
    fn delegated_production_saves_for_war_factory_instead_of_spamming_cheap_infantry() {
        let tech_rules = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n",
            "[VehicleTypes]\n0=HARV\n1=MTNK\n",
            "[InfantryTypes]\n2=E1\n3=GGI\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=200\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[GGI]\nCost=400\nStrength=130\nSpeed=4\nPrimary=HeavyCannon\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[MTNK]\nCost=700\nStrength=350\nSpeed=7\nPrimary=HeavyCannon\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=15\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
            "[HeavyCannon]\nDamage=90\nRange=6\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                tech_rules,
                &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((15, 15)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 12, 17);
        spawn(&mut sim, &rules, &registry, "HARV", "Americans", 10, 18);
        // Existing early garrison >= cap and treasury sits at 1500 while saving
        // for the 2000-credit War Factory (`GAWEAP`).
        for (rx, ry) in [(18, 12), (18, 13), (18, 14)] {
            spawn(&mut sim, &rules, &registry, "E1", "Americans", rx, ry);
        }
        // Advance one frame before delegating so PowerStates reflects existing plants.
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 1500 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            cmds.is_empty(),
            "must save 1500 credits for 2000-credit GAWEAP instead of draining cash on E1: {cmds:?}"
        );

        // Once income brings credits to 2000, GAWEAP queues immediately.
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 2000 - cur);
        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAWEAP")),
            "expected GAWEAP to queue once 2000 credits reached: {cmds:?}"
        );

        // Once GAWEAP stands and power is sufficient, 1000 credits queues MTNK (700), not E1 (100).
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 12);
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 1000 - cur);
        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        let opts: Vec<_> = production::build_options_for_owner(&sim, &rules, "Americans")
            .into_iter()
            .map(|o| (sim.interner.resolve(o.type_id).to_owned(), o.enabled, o.reason, o.cost))
            .collect();
        let eb = sim.delegated_economy_expansion(player, &rules);
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "MTNK")),
            "expected GAWEAP to prioritize MTNK over cheap infantry: cmds={cmds:?} opts={opts:?} eb={eb:?}"
        );
    }

    #[test]
    fn delegated_production_skips_walls_and_builds_real_defenses() {
        let base_rules = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\nBuildDefenses=GAPILL\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n6=GAWALL\n7=GAPILL\n",
            "[VehicleTypes]\n0=HARV\n",
            "[InfantryTypes]\n2=E1\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=300\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GAWALL]\nCost=100\nStrength=200\nWall=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILL]\nCost=500\nStrength=400\nPower=-10\nBuildCat=Combat\nPrimary=Rifle\nAntiInfantryValue=5\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n[GAWALL]\nFoundation=1x1\n[GAPILL]\nFoundation=1x1\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                base_rules, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((15, 15)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 12, 17);
        spawn(&mut sim, &rules, &registry, "HARV", "Americans", 10, 18);
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 12);
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 3000 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = sim.delegated_production_for_test(
            player,
            &rules,
            Some(&registry),
            FrameEffects::default(),
        );
        assert!(
            !cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAWALL")),
            "must never queue wall blocks (GAWALL): {cmds:?}"
        );
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAPILL")),
            "expected first base defense turret (GAPILL) after War Factory: {cmds:?}"
        );
    }

    #[test]
    fn autonomous_stages_small_strike_group_before_marching_across_map() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n",
            "[InfantryTypes]\n2=SOLDIER\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nTechLevel=1\nOwner=Americans\n",
            "[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nCanPassiveAquire=yes\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let rival = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(rival, 1, None, false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        // Fixed Construction Yard keeps the defense anchor at (8, 15) inside the isometric diamond.
        let _yard = spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 8, 15);
        // Far enemy (25, 22) is 11 cells from forward stage ~(14, 17), outside NEAR_ENGAGE_RADIUS (10).
        let enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 25, 22);
        let _home: Vec<u64> = [(10, 15), (11, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        // Only 2 attackers near forward rally -> below AUTO_STRIKE_MIN (4) -> must stage first.
        let s1 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 14, 17);
        let s2 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 17);
        assert!(sim.set_player_rts_delegated(true));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == enemy
            ) || matches!(
                c,
                Command::AttackMove { destination: Some(TargetKind::Cell(rx, ry)), .. } if (*rx, *ry) == (25, 22)
            )),
            "2 lone attackers should not trickle-charge across the map: {cmds:?}"
        );

        // Reinforce up to >= 4 staged Attack-role units at the forward rally cell -> coordinated strike launches!
        let _s3 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 14, 18);
        let _s4 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 18);
        let _s5 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 16, 18);
        let _home2 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 10, 16);
        let _home3 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 11, 16);
        let _ = (s1, s2);
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == enemy
            ) || matches!(
                c,
                Command::AttackMove { destination: Some(TargetKind::Cell(rx, ry)), .. } if (*rx, *ry) == (25, 22)
            )),
            "4 staged attackers should launch together: {cmds:?}"
        );
    }

    #[test]
    fn deployable_infantry_automatically_deploys_when_holding_post() {
        let gi_rules = concat!(
            "[AI]\nBuildConst=GACNST\n",
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n",
            "[InfantryTypes]\n2=E1\n",
            "[E1]\nStrength=130\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nSecondary=Rifle\nDeployer=yes\nDeployFire=yes\nUndeployDelay=-1\nTechLevel=1\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=25\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let (mut sim, rules, registry, player, _enemy) = setup(gi_rules);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((12, 12)));
        let gi = spawn(&mut sim, &rules, &registry, "E1", "Americans", 12, 12);
        assert!(sim.set_player_rts_delegated(true));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::ToggleInfantryDeploy { entity_id } if *entity_id == gi
            )),
            "stationary guarding GI should auto-deploy: {cmds:?}"
        );
    }

    #[test]
    fn escort_without_target_falls_back_cleanly_to_autonomous_when_fps_unit_missing() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12);
        assert!(sim.set_player_rts_delegated(true));
        sim.take_fps_unit_control(leader, &rules);
        assert!(sim.set_player_rts_directive(RtsDirective::Escort(None)));
        sim.set_fps_controlled_entity(None);
        let _ = combat_pass(&mut sim, &rules);
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::Autonomous)
        );
    }

    #[test]
    fn area_defense_engages_across_16_cell_zone_and_keeps_home_defenders() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((4, 4)));
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 4, 4);
        let defender = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 14, 14);
        // Threat 15 cells from defense center (inside 16-cell AREA_DEFENSE_ENGAGE_RADIUS, beyond old 10-cell radius).
        let threat = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 29, 14);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::AreaDefense(RtsTarget::Cell { rx: 14, ry: 14 })));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { attacker_id, target_id }
                if *attacker_id == defender && *target_id == threat
            )),
            "area defense should engage threats up to 16 cells from zone center: {cmds:?}"
        );
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle delegated AI vs Hard AI"]
    fn retail_arctic_circle_delegated_ai_simulation() {
        use crate::assets::asset_manager::{AssetManager, MediaArchiveMode};
        use crate::headless_scenario::{battle_session, load_session};
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        use std::collections::BTreeMap;

        let ra2 = std::path::PathBuf::from(
            std::env::var("RA2_DIR").expect("set RA2_DIR to retail directory"),
        );
        let mut assets = AssetManager::new(&ra2, MediaArchiveMode::STOCK_DIGITAL).unwrap();
        let records = crate::map::scenario_sources::list_skirmish_scenario_records_with_assets(
            &ra2,
            &mut assets,
            None,
        )
        .unwrap();
        let arctic = records
            .iter()
            .find(|r| {
                r.file_name.eq_ignore_ascii_case("XMP32S8.MAP")
                    || r.display_name.to_ascii_lowercase().contains("arctic")
                    || r.file_name.to_ascii_lowercase().contains("arctic")
                    || r.display_name.contains("冰天")
            })
            .map(|r| r.file_name.clone());
        eprintln!("Found maps ({} total), arctic={arctic:?}", records.len());
        let map_name = arctic.unwrap_or_else(|| "XMP03T4.MAP".to_string());
        let session = battle_session(
            &map_name,
            &[(LaunchCountry::Russia, AiDifficulty::Hard)],
        );
        let mut scenario = load_session(&ra2, &map_name, 0x1234_5678, session).unwrap();
        {
            let rules = &scenario.runtime.resources.rules;
            eprintln!("build_tech_types: {:?}", rules.build_tech_types);
            eprintln!("build_radar_types: {:?}", rules.build_radar_types);
            eprintln!("allied_base_defense_types: {:?}", rules.allied_base_defense_types);
            eprintln!("soviet_base_defense_types: {:?}", rules.soviet_base_defense_types);
            eprintln!("third_base_defense_types: {:?}", rules.third_base_defense_types);
            for id in ["GAPOWR", "GAREFN", "GAPILE", "GAWEAP", "GAAIRC", "AMRADR", "GATECH", "GAPILL", "NASAM", "ATESLA", "NAPOWR", "NAREFN", "NAHAND", "NAWEAP", "NARADR", "NATECH", "NALASR", "NAFLAK", "TESLA", "YAPOWR", "YAREFN", "YABRCK", "YAWEAP", "NAPSIS", "YATECH", "YAGGUN", "YAPSYT"] {
                if let Some(ty) = rules.object(id) {
                    eprintln!(
                        "  BLD {id}: cost={} pwr={} fac={:?} ref={} weap={} radar={} tech={} turret={} sw={:?}",
                        ty.cost, ty.power, ty.factory_type(), is_refinery_building(rules, ty), ty.weapons_factory, ty.radar, is_tech_center(rules, ty), is_defense_turret(rules, ty), ty.super_weapon
                    );
                }
            }
            for id in ["E1", "GGI", "MTNK", "FV", "MGTK", "SREF", "ORCA", "E2", "FLAKT", "HTK", "HTNK", "TTNK", "APOC", "INIT", "LTNK", "YTNK", "DISK"] {
                if let Some(ty) = rules.object(id) {
                    let w0 = ty.weapon_at(0).and_then(|n| rules.weapon(n));
                    let dmg = w0.map_or(0, |w| w.damage);
                    let rof = w0.map_or(0, |w| w.rof);
                    let rng = w0.map_or(0, |w| w.range_leptons);
                    let score0 = strategic_army_score(rules, ty, 0, 2, 10, 1);
                    eprintln!(
                        "  UNIT {id}: cost={} hp={} tech={} cat={:?} dmg={dmg} rof={rof} rng={rng} score0={score0} elig={}",
                        ty.cost, ty.strength, ty.tech_level, ty.category, delegated_combat_unit_eligible(rules, ty)
                    );
                }
            }
        }
        let sim = &mut scenario.runtime.simulation;
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Autonomous));

        let mut player_houses = Vec::new();
        for (&id, h) in &sim.houses {
            if !h.multiplay_passive() {
                player_houses.push((id, sim.interner.resolve(id).to_string(), h.is_controlled_by_human(true)));
            }
        }
        eprintln!("Active houses on {map_name}: {player_houses:?}");

        for frame in 1..=30_000u32 {
            scenario.tick();
            if frame % 1500 == 0 || frame == 600 {
                let sim = scenario.sim();
                let rules = &scenario.runtime.resources.rules;
                eprintln!("=== FRAME {frame} ===");
                for (hid, hname, is_human) in &player_houses {
                    let house = &sim.houses[hid];
                    let mut blds: BTreeMap<String, usize> = BTreeMap::new();
                    let mut units: BTreeMap<String, usize> = BTreeMap::new();
                    for e in sim.substrate.entities.values() {
                        if e.owner() == *hid && sim.order_actor_admits(e.stable_id()) {
                            let name = sim.interner.resolve(e.type_ref()).to_string();
                            if e.category() == EntityCategory::Structure {
                                *blds.entry(name).or_default() += 1;
                            } else {
                                *units.entry(name).or_default() += 1;
                            }
                        }
                    }
                    let ready: Vec<String> = production::ready_buildings_for_owner(sim, rules, hname)
                        .into_iter()
                        .map(|b| sim.interner.resolve(b.type_id).to_string())
                        .collect();
                    let slot_b = sim.production.factories().view(*hid, ProductionCategory::Building)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_d = sim.production.factories().view(*hid, ProductionCategory::Defense)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_v = sim.production.factories().view(*hid, ProductionCategory::Vehicle)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_i = sim.production.factories().view(*hid, ProductionCategory::Infantry)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_a = sim.production.factories().view(*hid, ProductionCategory::Aircraft)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let (pout, pdrain) = sim.power_states.get(hid).map_or((0, 0), |p| (p.total_output(), p.total_drain()));
                    let credits = production::credits_for_owner(sim, hname);
                    eprintln!(
                        "  [{hname} human={is_human}] $={credits} pwr={pout}/{pdrain} defeated={} slotB={slot_b:?} slotD={slot_d:?} slotV={slot_v:?} slotI={slot_i:?} slotA={slot_a:?} ready={ready:?} blds={blds:?} units={units:?}",
                        house.is_defeated()
                    );
                }
                if player_houses.iter().filter(|(_, _, is_h)| !*is_h).all(|(id, _, _)| sim.houses[id].is_defeated())
                    || player_houses.iter().find(|(_, _, is_h)| *is_h).is_some_and(|(id, _, _)| sim.houses[id].is_defeated())
                {
                    break;
                }
            }
        }
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle 1v3 (Hard+2 Normal, $10k start)"]
    fn retail_arctic_circle_1v3_delegated_ai_simulation() {
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        run_arctic_1v3_sim(
            "1v3(Hard+2Norm)",
            [
                (LaunchCountry::Russia, AiDifficulty::Hard, 1),
                (LaunchCountry::Yuri, AiDifficulty::Normal, 2),
                (LaunchCountry::France, AiDifficulty::Normal, 3),
            ],
        );
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle 1v3 (3 Normal, $10k start)"]
    fn retail_arctic_circle_1v3_normal_delegated_ai_simulation() {
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        run_arctic_1v3_sim(
            "1v3(3Norm)",
            [
                (LaunchCountry::Russia, AiDifficulty::Normal, 1),
                (LaunchCountry::Yuri, AiDifficulty::Normal, 2),
                (LaunchCountry::France, AiDifficulty::Normal, 3),
            ],
        );
    }

    fn run_arctic_1v3_sim(
        label: &str,
        enemies: [(crate::skirmish_launch::LaunchCountry, crate::skirmish_launch::AiDifficulty, u8); 3],
    ) {
        use crate::headless_scenario::load_session;
        use crate::skirmish_launch::{
            BATTLE_MODE_ID, LaunchCountry, LaunchHumanRole, LaunchStartPosition, LaunchTeam,
            SkirmishAiSlot, SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions,
            SkirmishLaunchSession, SkirmishLocalSlot,
        };
        use std::collections::BTreeMap;

        let ra2 = std::path::PathBuf::from(
            std::env::var("RA2_DIR").expect("set RA2_DIR to retail directory"),
        );
        let map_name = "XMP32S8.MAP";
        let session = SkirmishLaunchSession::from_rows(
            SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
            Some(map_name.to_string()),
            vec![SkirmishHumanSlot {
                raw_slot_index: Some(0),
                name: "Player".to_string(),
                slot: SkirmishLocalSlot {
                    country: LaunchCountry::America,
                    country_random: false,
                    color_index: 0,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(0),
                },
                role: LaunchHumanRole::from_observer(false),
            }],
            0,
            enemies
                .into_iter()
                .map(|(country, difficulty, idx)| SkirmishAiSlot {
                    raw_slot_index: idx,
                    country,
                    country_random: false,
                    color_index: idx,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(1),
                    difficulty,
                })
                .collect(),
            SkirmishLaunchOptions::default(),
        );
        let mut scenario = load_session(&ra2, map_name, 0x1234_5678, session).unwrap();
        let sim = &mut scenario.runtime.simulation;
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Autonomous));

        let mut player_houses = Vec::new();
        for (&id, h) in &sim.houses {
            if !h.multiplay_passive() {
                player_houses.push((id, sim.interner.resolve(id).to_string(), h.is_controlled_by_human(true)));
            }
        }
        eprintln!("{label} Active houses on {map_name}: {player_houses:?}");

        for frame in 1..=30_000u32 {
            scenario.tick();
            if frame % 3000 == 0 || frame == 1500 {
                let sim = scenario.sim();
                eprintln!("=== {label} FRAME {frame} ===");
                for (hid, hname, is_human) in &player_houses {
                    let house = &sim.houses[hid];
                    let mut blds: BTreeMap<String, usize> = BTreeMap::new();
                    let mut units: BTreeMap<String, usize> = BTreeMap::new();
                    for e in sim.substrate.entities.values() {
                        if e.owner() == *hid && sim.order_actor_admits(e.stable_id()) {
                            let name = sim.interner.resolve(e.type_ref()).to_string();
                            if e.category() == EntityCategory::Structure {
                                *blds.entry(name).or_default() += 1;
                            } else {
                                *units.entry(name).or_default() += 1;
                            }
                        }
                    }
                    let (pout, pdrain) = sim.power_states.get(hid).map_or((0, 0), |p| (p.total_output(), p.total_drain()));
                    let credits = production::credits_for_owner(sim, hname);
                    eprintln!(
                        "  [{hname} human={is_human}] $={credits} pwr={pout}/{pdrain} defeated={} blds={blds:?} units={units:?}",
                        house.is_defeated()
                    );
                }
                if player_houses.iter().filter(|(_, _, is_h)| !*is_h).all(|(id, _, _)| sim.houses[id].is_defeated())
                    || player_houses.iter().find(|(_, _, is_h)| *is_h).is_some_and(|(id, _, _)| sim.houses[id].is_defeated())
                {
                    break;
                }
            }
        }
    }
}
