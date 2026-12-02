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
    Attack(Option<u64>),
    Guard,
    Defend,
    Rally(RtsTarget),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttackMode {
    /// No named target: seek enemy objects nearest the attack squad.
    Hunt,
    /// Attack this object; when it dies, fall back to [`AttackMode::Hunt`].
    Target(u64),
}

/// A named rally point. The followers' last target cell lives in
/// [`PlayerRts::ordered`], so a pass that cannot emit its order does not
/// advance the follow distance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RallyState {
    target: RtsTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuedTask {
    Guard,
    Intercept,
    Attack,
    Defend,
    Rally,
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
    /// The last player-visible order. It labels the HUD; the tasks below run
    /// independently, so Guard/Defend keep working under an Attack or Rally.
    directive: Option<RtsDirective>,
    attack: Option<AttackMode>,
    defend: bool,
    rally: Option<RallyState>,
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

    pub fn active_player_rts_directive(&self) -> Option<RtsDirective> {
        let rts = self.player_rts.as_ref()?;
        let directive = rts.directive.unwrap_or(RtsDirective::Attack(None));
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
                rally: None,
                squads: BTreeMap::new(),
                defenders: BTreeMap::new(),
                ordered: BTreeMap::new(),
                explicit: false,
                next_visit: self.session.tick(),
            });
        }
        true
    }

    /// Set the player-visible order and its task. The other task fields stay
    /// untouched: Attack and Rally share the mobile half, while the always-on
    /// Guard task and any active Defend response keep running.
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
        match directive {
            RtsDirective::Attack(Some(target)) => {
                controller.attack = Some(AttackMode::Target(target));
                controller.clear_task(IssuedTask::Attack);
            }
            RtsDirective::Attack(None) => {
                controller.attack = Some(AttackMode::Hunt);
                controller.clear_task(IssuedTask::Attack);
            }
            RtsDirective::Defend => {
                controller.defend = true;
                controller.defenders.clear();
                controller.clear_task(IssuedTask::Defend);
            }
            RtsDirective::Guard => {
                controller.clear_task(IssuedTask::Guard);
                controller.clear_task(IssuedTask::Intercept);
            }
            RtsDirective::Rally(target) => {
                controller.rally = Some(RallyState { target });
                controller.clear_task(IssuedTask::Rally);
            }
        }
        controller.next_visit = self.session.tick();
        true
    }

    /// Return to auto play: no explicit attack/defend/rally task. The always-on
    /// guard squads remain, and [`Self::active_player_rts_directive`] reports
    /// the implicit free hunt again.
    pub fn clear_player_rts_directive(&mut self) {
        if let Some(controller) = &mut self.player_rts {
            controller.directive = None;
            controller.attack = None;
            controller.defend = false;
            controller.rally = None;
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

    /// Whether [`Self::set_player_rts_directive`] would take `directive` now,
    /// without changing anything: the client asks before it prefers an
    /// escort pick over the ground cell under the cursor.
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
            RtsDirective::Attack(Some(id)) => {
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
            RtsDirective::Rally(RtsTarget::Entity(id)) => {
                self.substrate.entities.get(id).is_some_and(|actor| {
                    self.order_actor_admits(id)
                        && (actor.owner() == owner || self.fps_controlled_entity == Some(id))
                })
            }
            RtsDirective::Rally(RtsTarget::Cell { rx, ry }) => {
                self.map_cell_in_bounds((rx as i16, ry as i16))
            }
            _ => true,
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
            if let Some(mcv) = self.substrate.entities.values().find(|actor| {
                actor.owner() == owner
                    && self.order_actor_admits(actor.stable_id())
                    && self.fps_controlled_entity != Some(actor.stable_id())
                    && self
                        .entity_object_type(actor, rules)
                        .and_then(|ty| ty.deploys_into.as_deref())
                        .and_then(|id| rules.object(id))
                        .is_some_and(ObjectType::build_const_eligible)
                    && self.can_deploy_slash_unload(actor.stable_id(), rules)
            }) {
                send(Command::DeployMcv {
                    entity_id: mcv.stable_id(),
                });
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
        let building_type = self.houses[&owner].ai_production().building_choice();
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
        // A recovery/expansion reservation may not be spent on anything but
        // its own item: this is what lets the last harvester's replacement,
        // an expansion refinery or a war factory be saved for instead of
        // being drained by cheap combat units.
        let may_spend = |budget: i32, cost: i32, priority: bool| {
            cost <= budget
                && (priority
                    || economy_budget
                        .is_none_or(|plan| budget.saturating_sub(cost) >= plan.reserve))
        };
        let eligible_building = choices.iter().find(|option| {
            option.enabled
                && !option.at_build_limit
                && building_name == Some(self.interner.resolve(option.type_id))
        });
        let ready_to_queue = eligible_building.filter(|option| {
            let priority = economy_budget.is_some_and(|plan| {
                plan.protects_building(rules, self.interner.resolve(option.type_id))
            });
            may_spend(spendable, option.cost, priority) && can_queue(self, option.queue_category)
        });
        if let Some(building) = ready_to_queue {
            send(Command::QueueProduction {
                type_id: building.type_id,
            });
            spendable = spendable.saturating_sub(building.cost);
        }
        if eligible_building.is_none() || ready_to_queue.is_some() {
            self.houses
                .get_mut(&owner)
                .unwrap()
                .ai_production_mut()
                .clear_building_choice();
        }
        // A local player's current Army has no generated TeamType demand.
        // Let the stock chooser supply any existing demand; otherwise choose
        // an affordable combat unit from the ordinary, buildable sidebar list.
        for (kind, category) in [
            (UnitChoiceKind::Infantry, ProductionCategory::Infantry),
            (UnitChoiceKind::Unit, ProductionCategory::Vehicle),
            (UnitChoiceKind::Aircraft, ProductionCategory::Aircraft),
            (UnitChoiceKind::NavalUnit, ProductionCategory::Ship),
        ] {
            if !can_queue(self, category) {
                continue;
            }
            crate::sim::ai_unit_choice::choose(self, rules, owner, kind);
            let wanted = self.houses[&owner].ai_unit_choices().get(kind);
            let wanted = rules
                .type_array_at(kind.category(), wanted)
                .map(|ty| ty.id.as_str());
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
                    may_spend(spendable, option.cost, priority)
                })
                .filter_map(|option| {
                    let name = self.interner.resolve(option.type_id);
                    let preferred = Some(name) == wanted;
                    let ty = rules.object(name)?;
                    (preferred || combat_type(ty)).then_some((
                        !preferred,
                        option.cost,
                        option.type_id,
                    ))
                })
                .min_by_key(|&(other, cost, id)| (other, cost, id));
            if let Some((_, cost, type_id)) = choice {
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
        // A named target that left the map, died, changed sides, or became
        // allied falls back to free hunt instead of freezing the attack squad.
        if let Some(AttackMode::Target(id)) = rts.attack
            && !self.rts_directive_target_is_valid(rts.owner, RtsDirective::Attack(Some(id)))
        {
            rts.attack = Some(AttackMode::Hunt);
            if rts.directive == Some(RtsDirective::Attack(Some(id))) {
                rts.directive = Some(RtsDirective::Attack(None));
            }
        }
        if let Some(rally) = rts.rally
            && !self.rts_directive_target_is_valid(rts.owner, RtsDirective::Rally(rally.target))
        {
            rts.rally = None;
            if matches!(rts.directive, Some(RtsDirective::Rally(_))) {
                rts.directive = None;
            }
        }

        let units = self.rts_combat_units(rts.owner, rules);
        let by_id: BTreeMap<u64, UnitFacts> = units.iter().map(|unit| (unit.id, *unit)).collect();
        rts.ordered.retain(|id, _| {
            self.order_actor_admits(*id) && self.fps_controlled_entity != Some(*id)
        });

        // Entering auto play still hunts, as before, but only the mobile half.
        let auto_hunt = rts.directive.is_none() && rts.attack.is_none();
        let attack = rts.attack.or(auto_hunt.then_some(AttackMode::Hunt));
        let rally = rts.rally;
        let mobile = match (attack.is_some(), rally.is_some()) {
            (true, true) => MobileMode::Split,
            (true, false) => MobileMode::AttackOnly,
            (false, true) => MobileMode::ReserveOnly,
            (false, false) => MobileMode::Idle,
        };

        let geometry = self.rts_squad_geometry(rts.owner, rules, &units);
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

        let mut defend = Vec::new();
        let mut guard = Vec::new();
        let mut attack_orders = Vec::new();
        let mut rally_orders = Vec::new();
        self.plan_defense(rts, &units, &threats, &mut defend);
        self.plan_guard(rts, &units, &threats, &mut guard);
        if let Some(mode) = attack {
            self.plan_attack(rts, &units, mode, &mut attack_orders);
        }
        if let Some(rally) = rally {
            self.plan_rally(rts, &units, rally, &mut rally_orders);
        }

        let mut queues = [defend, guard, attack_orders, rally_orders];
        let mut emitted = 0;
        'pass: loop {
            let mut progressed = false;
            for queue in &mut queues {
                let Some(unit) = queue.first().map(|order| order.unit) else {
                    continue;
                };
                let Some(facts) = by_id.get(&unit) else {
                    queue.remove(0);
                    progressed = true;
                    continue;
                };
                if !self.rts_may_retask(rts, facts) {
                    queue.remove(0);
                    progressed = true;
                    continue;
                }
                let order = queue.remove(0);
                // The FPS unit is excluded from `units`; this is the final
                // guard against any future planner regression.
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
    ) -> SquadGeometry {
        let anchor = self.rts_defense_anchor(owner, units);
        let mut defensive = vec![anchor];
        let mut patrol = Vec::new();
        let push_unique = |points: &mut Vec<(u16, u16)>, point: (u16, u16)| {
            if !points.contains(&point) {
                points.push(point);
            }
        };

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

    fn plan_attack(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        mode: AttackMode,
        orders: &mut Vec<PlannedOrder>,
    ) {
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
            AttackMode::Target(target) => {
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
        }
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

    fn plan_rally(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        rally: RallyState,
        orders: &mut Vec<PlannedOrder>,
    ) {
        for unit in units {
            if rts.defenders.contains_key(&unit.id)
                || !rts
                    .squads
                    .get(&unit.id)
                    .is_some_and(|assignment| assignment.role == SquadRole::Reserve)
            {
                continue;
            }
            match rally.target {
                RtsTarget::Entity(target) if target != unit.id => {
                    let Some(entity) = self.substrate.entities.get(target) else {
                        continue;
                    };
                    let target_cell = (entity.position.rx(), entity.position.ry());
                    if let Some(IssuedOrder {
                        task: IssuedTask::Rally,
                        objective: Some(previous),
                        post: Some(last_cell),
                    }) = rts.ordered.get(&unit.id).copied()
                        && previous == target
                        && squads::cell_distance(last_cell, target_cell) <= FOLLOW_REISSUE_CELLS
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Rally,
                        objective: Some(target),
                        post: Some(target_cell),
                        command: Command::MoveToObject {
                            entity_id: unit.id,
                            target_id: target,
                        },
                    });
                }
                RtsTarget::Entity(_) => {}
                RtsTarget::Cell { rx, ry } => {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Rally,
                            objective: None,
                            post: Some((rx, ry)),
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Rally,
                        objective: None,
                        post: Some((rx, ry)),
                        command: Command::Move {
                            entity_id: unit.id,
                            target_rx: rx,
                            target_ry: ry,
                        },
                    });
                }
            }
        }
    }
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

impl PlayerRts {
    fn clear_task(&mut self, task: IssuedTask) {
        self.ordered.retain(|_, order| order.task != task);
    }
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
        assert!(sim.set_player_rts_directive(RtsDirective::Guard));
        assert!(sim.owner_is_human(player));
        assert!(sim.set_player_rts_delegated(false));
        assert!(!sim.player_rts_delegated());
        assert!(!sim.set_player_rts_directive(RtsDirective::Guard));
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
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let friendlies: Vec<u64> = [
            (15, 15),
            (16, 15),
            (14, 15),
            (15, 14),
            (15, 16),
            (14, 14),
            (16, 16),
            (14, 16),
        ]
        .into_iter()
        .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
        .collect();
        let _enemy_unit = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 22);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Attack(None)));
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
        assert!(sim.set_player_rts_directive(RtsDirective::Defend));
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
        assert!(sim.set_player_rts_directive(RtsDirective::Guard));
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
        {
            let controller = sim.player_rts.as_ref().unwrap();
            for id in &interceptors {
                assert_eq!(controller.ordered[id].task, IssuedTask::Intercept);
            }
        }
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
        assert_eq!(returned, interceptors, "the guards resume their posts");
    }

    #[test]
    fn rally_only_mobilises_the_reserve_and_follows_the_fps_unit() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        // Three home-side guards and three mobile units; the piloted one is
        // excluded from every squad.
        let home: Vec<u64> = [(15, 15), (16, 15), (14, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let fps = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let follower = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12);
        let other = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 13);
        let foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 22);
        sim.take_fps_unit_control(fps, &rules);
        assert_eq!(sim.fps_controlled_entity, Some(fps));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.player_rts_directive_admits(RtsDirective::Rally(RtsTarget::Entity(fps))));
        assert!(!sim.player_rts_directive_admits(RtsDirective::Rally(RtsTarget::Entity(foe))));
        assert!(sim.set_player_rts_directive(RtsDirective::Rally(RtsTarget::Entity(fps))));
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
        let controller = sim.player_rts.as_ref().unwrap();
        assert!(!controller.squads.contains_key(&fps));
        assert!(!controller.ordered.contains_key(&fps));
        for id in &followers {
            assert_eq!(controller.squads[id].role, SquadRole::Reserve);
        }
        // The player's piloted unit still belongs to the player's House.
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
        assert!(sim.set_player_rts_directive(RtsDirective::Attack(Some(first))));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Attack { target_id, .. } if *target_id == first
        )));
        sim.uninit_with_rules(first, &rules);
        let generated = combat_pass(&mut sim, &rules);
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::Attack(None))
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
}
