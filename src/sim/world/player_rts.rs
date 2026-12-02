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
use crate::rules::object_type::ObjectType;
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
const INTERCEPT_RADIUS: u32 = 9;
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
    /// Alt+1: seek enemy objects nearest the attack squad.
    Hunt,
    /// Alt+2: strike the specific named target or coordinate.
    Precision(RtsTarget),
    /// Alt+3: stage attack squads into a wave before pushing out.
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
                controller.attack = Some(AttackMode::Hunt);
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
                        self.order_actor_admits(id)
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
            self.delegated_production(owner, rules, registry, effects, &mut send);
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
        mut send: impl FnMut(Command),
    ) {
        let expansion_owns_mcv = matches!(
            expansion::phase(self, owner),
            ExpansionPhase::AwaitMcv { .. }
                | ExpansionPhase::McvOutbound { .. }
                | ExpansionPhase::NewBase { .. }
        );
        let house = &self.houses[&owner];
        if house.build_const_order().is_empty() {
            if expansion_owns_mcv {
                // The expansion state machine produces, moves and deploys its
                // own MCV. Deploying it here as the base maker would fight
                // that state machine; still run the director so it can drive
                // the MCV to its site when no yard remains.
                expansion::delegated_economy_tick(self, rules, owner, registry);
                return;
            }
            // The normal deploy receiver owns every placement and MCV transition.
            if let Some((mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, yard)) =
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
            return;
        }
        if house.base_plan().nodes().is_empty() {
            self.initialize_house_base_from_build_const(owner, rules, registry, effects);
        }
        let owner_name = self.interner.resolve(owner).to_owned();
        for building in production::ready_buildings_for_owner(self, rules, &owner_name) {
            let name = self.interner.resolve(building.type_id);
            let Some(ty) = rules.object(name) else {
                continue;
            };
            // A refinery the expansion director queued goes to its planned
            // ore site first. The ordinary plan site remains the fallback when
            // the expansion site is out of bounds or out of the build area.
            let planned = ty
                .resource_destination
                .then(|| expansion::planned_refinery_site(self, owner))
                .flatten()
                .filter(|&(x, y)| {
                    self.map_cell_in_bounds((x as i16, y as i16))
                        && production::is_within_build_area(self, rules, &owner_name, ty, x, y)
                });
            let (x, y) = match planned {
                Some((x, y)) => (x as i16, y as i16),
                None => {
                    find_base_building_site(self, rules, owner, ty, SiteKey::Ordinary, registry)
                }
            };
            if (x, y) != (0, 0)
                && self.map_cell_in_bounds((x, y))
                && production::is_within_build_area(
                    self,
                    rules,
                    &owner_name,
                    ty,
                    x as u16,
                    y as u16,
                )
            {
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
            }
        }

        // Pull from stock AI choices, but consume them through the ordinary
        // House factory queues that the sidebar already owns.
        crate::sim::ai_base_building::choose_building(self, rules, owner, registry);
        // The director's rate-limited pass ran inside `choose_building`; this
        // seam exposes the credits it must keep before anything else spends.
        let economy_budget = self.delegated_economy_expansion(owner, rules);
        let house = &self.houses[&owner];
        let tracking = house.tracking();
        let war_factories = tracking.war_factories();
        let refineries = tracking.resource_destinations();
        let power_short = self.power_states.get(&owner).is_some_and(|power| {
            power.total_drain() > power.total_output()
                || power.blackout_remaining(self.session.binary_frame()) > 0
        });
        let building_type = house.ai_production().building_choice();
        let building_name = rules
            .building_type_at(building_type)
            .map(|ty| ty.id.as_str());
        let choices = production::build_options_for_owner(self, rules, &owner_name);
        let money = production::credits_for_owner(self, &owner_name);
        // Local wallet copy: commands are only queued here, so subtract each
        // queued cost to keep later categories from spending the same credits.
        let mut spendable = money;
        let can_queue = |sim: &Self, category| {
            sim.production
                .factories()
                .view(owner, category)
                .is_none_or(|slot| slot.object.is_none())
        };
        let building_slot_idle = can_queue(self, ProductionCategory::Building);
        let eligible_building = choices.iter().find(|option| {
            option.enabled
                && !option.at_build_limit
                && building_name == Some(self.interner.resolve(option.type_id))
        });
        let find_building = |pred: &dyn Fn(&ObjectType) -> bool| {
            choices.iter().find(|option| {
                option.queue_category == ProductionCategory::Building
                    && option.enabled
                    && !option.at_build_limit
                    && rules
                        .object(self.interner.resolve(option.type_id))
                        .is_some_and(pred)
            })
        };
        let refinery_opt = find_building(&|ty| ty.refinery);
        let power_opt = find_building(&|ty| ty.power > 0);
        let war_factory_opt = find_building(&|ty| ty.weapons_factory);
        let economy_reserve = economy_budget.map_or(0, |plan| plan.reserve);
        let economy_building_opt = economy_budget.and_then(|plan| {
            choices.iter().find(|option| {
                option.queue_category == ProductionCategory::Building
                    && option.enabled
                    && !option.at_build_limit
                    && plan.protects_building(rules, self.interner.resolve(option.type_id))
            })
        });
        // Prioritize essential economy/power/war-factory tech ahead of optional
        // base clutter (walls, duplicate power/barracks, or low-priority defenses).
        // When `economy_budget` protects a critical building (e.g. Refinery or
        // WarFactory), prefer it directly so non-protected buildings never
        // deadlock against `economy_reserve`.
        let desired_building = if building_slot_idle {
            if let Some(protected_bldg) = economy_building_opt {
                if power_short
                    && let Some(pwr) = power_opt
                    && spendable.saturating_sub(pwr.cost) >= economy_reserve
                {
                    Some(pwr)
                } else {
                    Some(protected_bldg)
                }
            } else if refineries == 0 {
                eligible_building
                    .filter(|option| {
                        rules
                            .object(self.interner.resolve(option.type_id))
                            .is_some_and(|ty| ty.refinery || ty.power > 0)
                    })
                    .or(refinery_opt)
                    .or(eligible_building)
            } else if power_short && power_opt.is_some() {
                power_opt
            } else if war_factories == 0 && war_factory_opt.is_some() {
                war_factory_opt
            } else {
                eligible_building
            }
        } else {
            None
        };
        // Always reserve credits for an idle Construction Yard's planned/essential
        // building (e.g. a 2000-credit War Factory or Refinery) so cheap 100-credit
        // infantry never bleeds the treasury dry before construction starts.
        let mut building_reserve = 0;
        let ready_to_queue = desired_building.filter(|option| {
            let name = self.interner.resolve(option.type_id);
            let priority = economy_budget.is_some_and(|plan| plan.protects_building(rules, name));
            option.cost <= spendable
                && (priority || spendable.saturating_sub(option.cost) >= economy_reserve)
                && building_slot_idle
        });
        if let Some(building) = ready_to_queue {
            send(Command::QueueProduction {
                type_id: building.type_id,
            });
            spendable = spendable.saturating_sub(building.cost);
        } else if let Some(waiting) = desired_building {
            building_reserve = waiting.cost;
        }
        if eligible_building.is_none() || ready_to_queue.is_some() {
            self.houses
                .get_mut(&owner)
                .unwrap()
                .ai_production_mut()
                .clear_building_choice();
        }

        let base_reserve = economy_reserve.max(building_reserve);
        let may_spend_reserved = |budget: i32, cost: i32, reserve: i32, priority: bool| {
            cost <= budget && (priority || budget.saturating_sub(cost) >= reserve)
        };

        let (infantry_count, vehicle_count, aa_count, owned_type_counts) =
            self.delegated_force_snapshot(owner, rules);
        let combat_total = infantry_count + vehicle_count;

        // When a War Factory stands and is ready to produce, reserve up to one
        // desired combat vehicle's cost so Infantry does not spend those credits
        // right before an armor unit becomes affordable.
        let vehicle_reserve = if war_factories > 0 && can_queue(self, ProductionCategory::Vehicle) {
            choices
                .iter()
                .filter(|option| {
                    option.queue_category == ProductionCategory::Vehicle
                        && option.enabled
                        && !option.at_build_limit
                })
                .filter_map(|option| {
                    let ty = rules.object(self.interner.resolve(option.type_id))?;
                    combat_type(ty).then_some((
                        strategic_unit_score(
                            rules,
                            ty,
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0),
                            aa_count,
                            combat_total,
                        ),
                        option.cost,
                    ))
                })
                .max_by_key(|&(score, cost)| (score, cost))
                .map(|(_, cost)| cost.min(2500))
                .unwrap_or(0)
        } else {
            0
        };

        // Prioritize vehicles once a War Factory exists instead of burning every
        // early credit drip on tier-1 infantry.
        let categories: [(UnitChoiceKind, ProductionCategory); 4] = if war_factories > 0 {
            [
                (UnitChoiceKind::Unit, ProductionCategory::Vehicle),
                (UnitChoiceKind::Infantry, ProductionCategory::Infantry),
                (UnitChoiceKind::Aircraft, ProductionCategory::Aircraft),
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
            crate::sim::ai_unit_choice::choose(self, rules, owner, kind);
            let wanted = self.houses[&owner].ai_unit_choices().get(kind);
            let wanted = rules
                .type_array_at(kind.category(), wanted)
                .map(|ty| ty.id.as_str());
            // Cap unscripted infantry spam: before War Factory only build a tiny
            // early guard if surplus allows; after War Factory keep a balanced
            // vehicle-to-infantry army mix.
            if category == ProductionCategory::Infantry && wanted.is_none() {
                let cap = if war_factories == 0 {
                    3
                } else {
                    vehicle_count.saturating_mul(2).max(6)
                };
                let surplus_boom = war_factories > 0 && spendable >= base_reserve + 2500;
                let need_aa_infantry = war_factories == 0 && aa_count == 0;
                if infantry_count >= cap && !surplus_boom && !need_aa_infantry {
                    continue;
                }
            }
            let category_reserve = if category == ProductionCategory::Infantry {
                base_reserve.max(vehicle_reserve)
            } else {
                base_reserve
            };
            let choice = choices
                .iter()
                .filter(|option| {
                    if option.queue_category != category || !option.enabled || option.at_build_limit
                    {
                        return false;
                    }
                    let name = self.interner.resolve(option.type_id);
                    let priority =
                        economy_budget.is_some_and(|plan| plan.protects_unit(rules, name));
                    may_spend_reserved(spendable, option.cost, category_reserve, priority)
                })
                .filter_map(|option| {
                    let name = self.interner.resolve(option.type_id);
                    let preferred = Some(name) == wanted;
                    let ty = rules.object(name)?;
                    if preferred {
                        Some((0_i32, 0_i32, -option.cost, option.cost, option.type_id))
                    } else if combat_type(ty) {
                        let count_owned =
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0);
                        let score =
                            strategic_unit_score(rules, ty, count_owned, aa_count, combat_total);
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
        self.delegated_production(owner, rules, registry, effects, |command| {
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
            rts.attack = Some(AttackMode::Hunt);
            if rts.directive == Some(RtsDirective::PrecisionStrike(RtsTarget::Entity(id))) {
                rts.directive = Some(RtsDirective::Autonomous);
            }
        }
        if let Some(AttackMode::Precision(cell @ RtsTarget::Cell { .. })) = rts.attack
            && !self.rts_directive_target_is_valid(rts.owner, RtsDirective::PrecisionStrike(cell))
        {
            rts.attack = Some(AttackMode::Hunt);
            if rts.directive == Some(RtsDirective::PrecisionStrike(cell)) {
                rts.directive = Some(RtsDirective::Autonomous);
            }
        }
        match rts.reserve {
            Some(ReserveMode::Occupy(target))
                if !self.rts_directive_target_is_valid(rts.owner, RtsDirective::Occupy(target)) =>
            {
                rts.reserve = None;
                rts.attack = Some(AttackMode::Hunt);
                if matches!(rts.directive, Some(RtsDirective::Occupy(_))) {
                    rts.directive = Some(RtsDirective::Autonomous);
                }
            }
            Some(ReserveMode::AreaDefense(target))
                if !self
                    .rts_directive_target_is_valid(rts.owner, RtsDirective::AreaDefense(target)) =>
            {
                rts.reserve = None;
                rts.attack = Some(AttackMode::Hunt);
                if matches!(rts.directive, Some(RtsDirective::AreaDefense(_))) {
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
            rts.attack = Some(AttackMode::Hunt);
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
        let threats = self.rts_threats(rts.owner, &geometry);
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
        self.plan_defense(rts, &non_evac_units, &threats, &mut defend);
        self.plan_guard(rts, &non_evac_units, &threats, &mut guard);
        self.plan_attack(rts, &non_evac_units, &mut attack_orders);
        if let Some(reserve_mode) = reserve {
            self.plan_reserve(rts, &non_evac_units, reserve_mode, &mut reserve_orders);
        }

        let mut queues = [evacuate, defend, guard, attack_orders, reserve_orders];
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
        let mut anchor = self.rts_defense_anchor(owner, units);
        let mut defensive = Vec::new();
        let mut patrol = Vec::new();
        let push_unique = |points: &mut Vec<(u16, u16)>, point: (u16, u16)| {
            if !points.contains(&point) {
                points.push(point);
            }
        };
        if let Some(zone) = defense_zone {
            anchor = zone;
            push_unique(&mut defensive, zone);
            push_unique(&mut patrol, zone);
            for (dx, dy) in [(3_i16, 0), (-3, 0), (0, 3), (0, -3)] {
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

    fn rts_threats(&self, owner: InternedId, geometry: &SquadGeometry) -> Vec<RtsThreat> {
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
                        // Attack keeps pushing; patrols and reserves answer.
                        SquadRole::Patrol | SquadRole::Reserve => true,
                        SquadRole::Attack => false,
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
                let local_target = objectives
                    .iter()
                    .find(|obj| squads::cell_distance((rx, ry), (obj.rx, obj.ry)) <= INTERCEPT_RADIUS);
                for unit in attackers {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some((rx, ry)),
                        })
                    {
                        continue;
                    }
                    let command = if unit.can_attack_move {
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(rx, ry)),
                        }
                    } else if let Some(obj) = local_target {
                        Command::Attack {
                            attacker_id: unit.id,
                            target_id: obj.id,
                        }
                    } else {
                        Command::Move {
                            entity_id: unit.id,
                            target_rx: rx,
                            target_ry: ry,
                        }
                    };
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some((rx, ry)),
                        command,
                    });
                }
            }
            AttackMode::Hunt => {
                let objectives = self.rts_enemy_objectives(rts.owner, &attackers);
                for unit in attackers {
                    let previous = rts.ordered.get(&unit.id).copied();
                    let previous_target = match previous {
                        Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: Some(target),
                            ..
                        }) => Some(target),
                        _ => None,
                    };
                    let distance_to = |objective: &RtsObjective| {
                        squads::cell_distance((unit.rx, unit.ry), (objective.rx, objective.ry))
                    };
                    // Leave a surviving local target alone; after it dies the
                    // squad picks the next nearest enemy, so an aggressive
                    // order continues instead of freezing.
                    let pick = objectives
                        .iter()
                        .find(|objective| previous_target != Some(objective.id))
                        .or_else(|| {
                            objectives.iter().find(|objective| {
                                previous_target == Some(objective.id) && distance_to(objective) > 4
                            })
                        });
                    let Some(objective) = pick else {
                        continue;
                    };
                    if previous_target == Some(objective.id) && distance_to(objective) <= 4 {
                        continue;
                    }
                    let command = if unit.can_attack_move {
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(objective.rx, objective.ry)),
                        }
                    } else {
                        Command::Attack {
                            attacker_id: unit.id,
                            target_id: objective.id,
                        }
                    };
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: Some(objective.id),
                        post: None,
                        command,
                    });
                }
            }
            AttackMode::Planned {
                mut launched,
                mut target,
            } => {
                const PLANNED_WAVE_MIN: usize = 4;
                const STAGING_RADIUS: u32 = 8;
                let objectives = self.rts_enemy_objectives(rts.owner, &attackers);
                let anchor = self.rts_defense_anchor(rts.owner, units);
                let stage = self.planned_staging_cell(anchor, &attackers, objectives.first());
                let staged_count = attackers
                    .iter()
                    .filter(|u| squads::cell_distance((u.rx, u.ry), stage) <= STAGING_RADIUS)
                    .count();
                let wave_threshold = attackers.len().min(PLANNED_WAVE_MIN).max(1);
                if launched {
                    let target_alive = target
                        .is_some_and(|tid| objectives.iter().any(|obj| obj.id == tid));
                    if !target_alive || attackers.is_empty() {
                        launched = false;
                        target = None;
                    }
                }
                if !launched && staged_count >= wave_threshold && let Some(first) = objectives.first() {
                    launched = true;
                    target = Some(first.id);
                }
                rts.attack = Some(AttackMode::Planned { launched, target });
                if launched {
                    let obj = target
                        .and_then(|tid| objectives.iter().find(|o| o.id == tid))
                        .or_else(|| objectives.first());
                    let Some(obj) = obj else {
                        return;
                    };
                    for unit in attackers {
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
                    for unit in attackers {
                        let dist = squads::cell_distance((unit.rx, unit.ry), stage);
                        if dist <= 5 {
                            if rts.ordered.get(&unit.id).copied()
                                == Some(IssuedOrder {
                                    task: IssuedTask::Guard,
                                    objective: None,
                                    post: Some(stage),
                                })
                            {
                                continue;
                            }
                            orders.push(PlannedOrder {
                                unit: unit.id,
                                task: IssuedTask::Guard,
                                objective: None,
                                post: Some(stage),
                                command: Command::Guard {
                                    entity_id: unit.id,
                                    target: Some(TargetKind::Cell(stage.0, stage.1)),
                                },
                            });
                            continue;
                        }
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Attack,
                                objective: None,
                                post: Some(stage),
                            })
                        {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(stage),
                            command: Command::Move {
                                entity_id: unit.id,
                                target_rx: stage.0,
                                target_ry: stage.1,
                            },
                        });
                    }
                }
            }
        }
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
        let mut objectives = Vec::new();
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
            objectives.push(RtsObjective {
                id,
                rx: point.0,
                ry: point.1,
                mobile: actor.category() != EntityCategory::Structure,
            });
        }
        objectives.sort_by_key(|objective| {
            (
                !objective.mobile,
                squads::cell_distance(centre, (objective.rx, objective.ry)),
                objective.id,
            )
        });
        objectives.truncate(MAX_ATTACK_OBJECTIVES);
        objectives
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
                let objectives = self.rts_enemy_objectives(rts.owner, &reserve_units);
                for unit in reserve_units {
                    let dist = squads::cell_distance((unit.rx, unit.ry), (rx, ry));
                    let can_hit = |obj: &RtsObjective| {
                        let airborne = self
                            .substrate
                            .entities
                            .get(obj.id)
                            .is_some_and(|e| e.category() == EntityCategory::Aircraft);
                        if airborne { unit.anti_air } else { unit.ground }
                    };
                    let local_threat = (dist <= 4).then(|| {
                        objectives
                            .iter()
                            .filter(|obj| can_hit(obj))
                            .filter(|obj| {
                                squads::cell_distance((rx, ry), (obj.rx, obj.ry)) <= INTERCEPT_RADIUS
                            })
                            .min_by_key(|obj| (squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)), obj.id))
                    }).flatten();
                    if let Some(threat) = local_threat {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Occupy,
                                objective: Some(threat.id),
                                post: None,
                            })
                        {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Occupy,
                            objective: Some(threat.id),
                            post: None,
                            command: Command::Attack {
                                attacker_id: unit.id,
                                target_id: threat.id,
                            },
                        });
                    } else if dist > 4 {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Occupy,
                                objective: None,
                                post: Some((rx, ry)),
                            })
                        {
                            continue;
                        }
                        let command = if unit.can_attack_move {
                            Command::AttackMove {
                                entity_id: unit.id,
                                target: None,
                                destination: Some(TargetKind::Cell(rx, ry)),
                            }
                        } else {
                            Command::Move {
                                entity_id: unit.id,
                                target_rx: rx,
                                target_ry: ry,
                            }
                        };
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Occupy,
                            objective: None,
                            post: Some((rx, ry)),
                            command,
                        });
                    } else {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Guard,
                                objective: None,
                                post: Some((rx, ry)),
                            })
                        {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Guard,
                            objective: None,
                            post: Some((rx, ry)),
                            command: Command::Guard {
                                entity_id: unit.id,
                                target: Some(TargetKind::Cell(rx, ry)),
                            },
                        });
                    }
                }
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
                let objectives = self.rts_enemy_objectives(rts.owner, &reserve_units);
                for unit in reserve_units {
                    let local_threat = objectives
                        .iter()
                        .filter(|obj| {
                            let airborne = self
                                .substrate
                                .entities
                                .get(obj.id)
                                .is_some_and(|e| e.category() == EntityCategory::Aircraft);
                            (if airborne { unit.anti_air } else { unit.ground })
                                && squads::cell_distance((rx, ry), (obj.rx, obj.ry)) <= INTERCEPT_RADIUS
                        })
                        .min_by_key(|obj| (squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)), obj.id));
                    if let Some(threat) = local_threat {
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
                    } else if squads::cell_distance((unit.rx, unit.ry), (rx, ry)) > 5 {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Reinforce,
                                objective: None,
                                post: Some((rx, ry)),
                            })
                        {
                            continue;
                        }
                        let command = if unit.can_attack_move {
                            Command::AttackMove {
                                entity_id: unit.id,
                                target: None,
                                destination: Some(TargetKind::Cell(rx, ry)),
                            }
                        } else {
                            Command::Move {
                                entity_id: unit.id,
                                target_rx: rx,
                                target_ry: ry,
                            }
                        };
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Reinforce,
                            objective: None,
                            post: Some((rx, ry)),
                            command,
                        });
                    } else {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Guard,
                                objective: None,
                                post: Some((rx, ry)),
                            })
                        {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Guard,
                            objective: None,
                            post: Some((rx, ry)),
                            command: Command::Guard {
                                entity_id: unit.id,
                                target: Some(TargetKind::Cell(rx, ry)),
                            },
                        });
                    }
                }
            }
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
    ) -> (usize, usize, usize, BTreeMap<InternedId, usize>) {
        let mut infantry_count = 0_usize;
        let mut vehicle_count = 0_usize;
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
                _ => continue,
            }
            let (anti_air, _, _) = weapon_capabilities(rules, ty);
            if anti_air {
                aa_count += 1;
            }
            *counts.entry(actor.type_ref()).or_insert(0) += 1;
        }
        (infantry_count, vehicle_count, aa_count, counts)
    }
}

fn cell_in_mcv_exclusion((rx, ry): (u16, u16), (ox, oy, w, h): (i16, i16, i16, i16)) -> bool {
    let x = i16::try_from(rx).unwrap_or(i16::MAX);
    let y = i16::try_from(ry).unwrap_or(i16::MAX);
    x >= ox.saturating_sub(1)
        && x <= ox.saturating_add(w)
        && y >= oy.saturating_sub(1)
        && y <= oy.saturating_add(h)
}

fn strategic_unit_score(
    rules: &RuleSet,
    ty: &ObjectType,
    count_owned: usize,
    aa_count: usize,
    combat_total: usize,
) -> i32 {
    let (anti_air, ground, damage) = weapon_capabilities(rules, ty);
    let aa_bonus = if anti_air && aa_count.saturating_mul(4) < combat_total.max(4) {
        2000
    } else if anti_air {
        150
    } else {
        0
    };
    let ground_bonus = if ground { 200 } else { 0 };
    let hp_score = ty.strength.max(0) / 2;
    let power_score = damage.max(0).saturating_mul(4) + hp_score + aa_bonus + ground_bonus;
    let repeat_penalty = i32::try_from(count_owned).unwrap_or(100).saturating_mul(65);
    power_score.saturating_sub(repeat_penalty)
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
}
