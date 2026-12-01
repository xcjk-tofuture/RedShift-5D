//! Local RTS delegation uses the same House queues and movement orders as
//! manual play. The controller is independent of House identity and FPS input.

use std::collections::BTreeMap;

use crate::map::entities::EntityCategory;
use crate::rules::object_type::ObjectType;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::ai_base_site::{SiteKey, find_base_building_site};
use crate::sim::ai_unit_choice::UnitChoiceKind;
use crate::sim::combat::TargetKind;
use crate::sim::command::{Command, CommandEnvelope};
use crate::sim::intern::InternedId;
use crate::sim::mission::MissionType;
use crate::sim::production::{self, ProductionCategory};
use crate::sim::scenario_session::ScenarioGameMode;

use super::{FrameEffects, Simulation};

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

#[derive(Clone)]
pub(super) struct PlayerRts {
    owner: InternedId,
    directive: Option<RtsDirective>,
    ordered: BTreeMap<u64, Option<u64>>,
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
                ordered: BTreeMap::new(),
                next_visit: self.session.tick(),
            });
        }
        true
    }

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
        controller.ordered.clear();
        controller.next_visit = self.session.tick();
        true
    }

    pub fn clear_player_rts_directive(&mut self) {
        if let Some(controller) = &mut self.player_rts {
            controller.directive = None;
            controller.ordered.clear();
            controller.next_visit = self.session.tick();
        }
    }

    pub(super) fn restore_rts_unit_control(&mut self, id: u64) {
        if let Some(controller) = &mut self.player_rts {
            controller.ordered.remove(&id);
        }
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
            rts.next_visit = now.saturating_add(15);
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
        let house = &self.houses[&owner];
        if house.build_const_order().is_empty() {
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
            let (x, y) =
                find_base_building_site(self, rules, owner, ty, SiteKey::Ordinary, registry);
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
        let building_type = self.houses[&owner].ai_production().building_choice();
        let building_name = rules
            .building_type_at(building_type)
            .map(|ty| ty.id.as_str());
        let choices = production::build_options_for_owner(self, rules, &owner_name);
        let money = production::credits_for_owner(self, &owner_name);
        let can_queue = |sim: &Self, category| {
            sim.production
                .factories()
                .view(owner, category)
                .is_none_or(|slot| slot.object.is_none())
        };
        let eligible_building = choices.iter().find(|option| {
            option.enabled
                && !option.at_build_limit
                && building_name == Some(self.interner.resolve(option.type_id))
        });
        let ready_to_queue = eligible_building
            .filter(|option| option.cost <= money && can_queue(self, option.queue_category));
        if let Some(building) = ready_to_queue {
            send(Command::QueueProduction {
                type_id: building.type_id,
            });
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
                    option.queue_category == category
                        && option.enabled
                        && !option.at_build_limit
                        && option.cost <= money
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
            if let Some((_, _, type_id)) = choice {
                send(Command::QueueProduction { type_id });
                self.houses
                    .get_mut(&owner)
                    .unwrap()
                    .ai_unit_choices_mut()
                    .clear(kind);
            }
        }
    }

    fn delegated_combat(
        &self,
        rts: &mut PlayerRts,
        rules: &RuleSet,
        mut send: impl FnMut(Command),
    ) {
        let directive = rts.directive.unwrap_or(RtsDirective::Attack(None));
        if !self.rts_directive_target_is_valid(rts.owner, directive) {
            // A unit or object can disappear between the order and the next
            // pass. Keep already issued orders and wait for a new directive.
            return;
        }
        rts.ordered.retain(|&id, _| self.order_actor_admits(id));
        let own_base = self.houses[&rts.owner].base_origin();
        let aggressive = directive == RtsDirective::Attack(None);
        let objectives = if aggressive {
            self.substrate
                .entities
                .values()
                .filter_map(|enemy| {
                    let owner = enemy.owner();
                    let id = enemy.stable_id();
                    let rx = enemy.position.rx();
                    let ry = enemy.position.ry();
                    (owner != rts.owner
                        && self.houses.get(&owner).is_some_and(|house| {
                            !house.is_defeated() && !house.multiplay_passive()
                        })
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, rts.owner, owner)
                        && self.order_actor_admits(id)
                        && self.map_cell_in_bounds((rx as i16, ry as i16)))
                    .then_some((enemy.category() != EntityCategory::Structure, id, rx, ry))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut issued = 0;
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != rts.owner
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                )
                || self.fps_controlled_entity == Some(id)
                || !self.order_actor_admits(id)
            {
                continue;
            }
            let Some(ty) = self
                .entity_object_type(actor, rules)
                .filter(|ty| combat_type(ty))
            else {
                continue;
            };
            let previous = rts.ordered.get(&id);
            if previous.is_some() && !aggressive {
                continue;
            }
            // Entry into Auto RTS never interrupts existing orders. A
            // first explicit directive can retask those same troops. After
            // that, let attack-move finish its native mission before retasking.
            if (rts.directive.is_none() || previous.is_some())
                && (!matches!(
                    actor.mission.effective().known(),
                    Some(MissionType::Guard | MissionType::AreaGuard)
                ) || actor.navigation.nav_com().is_some()
                    || actor.attack_target.target().is_some()
                    || actor.mega_mission.is_attack_move())
            {
                continue;
            }
            let mut objective = None;
            let payload = match directive {
                RtsDirective::Attack(Some(target_id)) => Command::Attack {
                    attacker_id: id,
                    target_id,
                },
                RtsDirective::Attack(None) => {
                    let distance = |rx, ry| {
                        actor
                            .position
                            .rx()
                            .abs_diff(rx)
                            .max(actor.position.ry().abs_diff(ry))
                    };
                    // Leave surviving units to engage locally on arrival
                    // instead of ping-ponging between nearby enemy objects.
                    let Some(&(_, target_id, rx, ry)) = objectives
                        .iter()
                        .filter(|&&(_, target, rx, ry)| {
                            previous.is_none()
                                || previous != Some(&Some(target)) && distance(rx, ry) > 4
                        })
                        .min_by_key(|&&(mobile, target, rx, ry)| {
                            (mobile, distance(rx, ry), target)
                        })
                    else {
                        continue;
                    };
                    objective = Some(target_id);
                    if ty.can_attack_move() {
                        Command::AttackMove {
                            entity_id: id,
                            target: None,
                            destination: Some(TargetKind::Cell(rx, ry)),
                        }
                    } else {
                        Command::Attack {
                            attacker_id: id,
                            target_id,
                        }
                    }
                }
                RtsDirective::Guard => Command::Guard {
                    entity_id: id,
                    target: None,
                },
                RtsDirective::Defend => Command::Guard {
                    entity_id: id,
                    target: self
                        .map_cell_in_bounds((own_base.0 as i16, own_base.1 as i16))
                        .then_some(TargetKind::Cell(own_base.0, own_base.1)),
                },
                RtsDirective::Rally(RtsTarget::Entity(target_id)) if target_id != id => {
                    Command::MoveToObject {
                        entity_id: id,
                        target_id,
                    }
                }
                RtsDirective::Rally(RtsTarget::Entity(_)) => continue,
                RtsDirective::Rally(RtsTarget::Cell { rx, ry }) => Command::Move {
                    entity_id: id,
                    target_rx: rx,
                    target_ry: ry,
                },
            };
            send(payload);
            rts.ordered.insert(id, objective);
            issued += 1;
            // Leave the rest of the OutList for production, UI and other
            // generated events. Large platoons receive the order in batches.
            if issued == 16 {
                break;
            }
        }
    }
}

fn combat_type(ty: &ObjectType) -> bool {
    !ty.resource_gatherer
        && (0..ty.weapon_record_count()).any(|index| ty.weapon_at(index).is_some())
}

#[cfg(all(test, tests_sim_world_p_s))]
mod tests {
    use super::*;
    use crate::sim::house_state::HouseState;
    use crate::sim::mission::{MissionId, authority::LiveReadyInputProvider};
    use crate::sim::world::TickLane;
    use crate::sim::world::entry_test_fixture::fixture_with_rules;

    const SOLDIER_RULES: &str = "[InfantryTypes]\n2=SOLDIER\n[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n";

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
    fn rally_follows_the_controlled_unit_without_ordering_it() {
        let (mut sim, rules, registry) = fixture_with_rules(SOLDIER_RULES);
        let player = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 8000, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let mut spawn = |kind, rx, ry| {
            sim.spawn_object_with_overlay_registry(kind, "Americans", rx, ry, 0, &rules, &registry)
                .unwrap()
        };
        let controlled = spawn("SOLDIER", 15, 15);
        let follower = spawn("SOLDIER", 16, 15);
        let engineer = spawn("ENGINEER", 17, 15);
        sim.set_fps_controlled_entity(Some(controlled));
        assert!(sim.set_player_rts_delegated(true));
        assert!(!sim.set_player_rts_directive(RtsDirective::Attack(Some(engineer))));
        assert!(sim.set_player_rts_directive(RtsDirective::Rally(RtsTarget::Entity(controlled))));
        let mut generated = Vec::new();
        sim.update_player_rts(
            &rules,
            player,
            Some(&registry),
            FrameEffects::default(),
            &mut generated,
        );
        assert_eq!(
            generated,
            vec![CommandEnvelope::new(
                player,
                1,
                Command::MoveToObject {
                    entity_id: follower,
                    target_id: controlled,
                }
            )],
        );
        assert!(sim.set_player_rts_delegated(false));
        generated.clear();
        sim.update_player_rts(
            &rules,
            player,
            Some(&registry),
            FrameEffects::default(),
            &mut generated,
        );
        assert!(generated.is_empty());
    }

    #[test]
    fn aggressive_orders_continue_after_an_objective_is_destroyed() {
        let (mut sim, rules, registry) = fixture_with_rules(SOLDIER_RULES);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, None, false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let mut spawn = |kind, owner, rx, ry| {
            sim.spawn_object_with_overlay_registry(kind, owner, rx, ry, 0, &rules, &registry)
                .unwrap()
        };
        let soldier = spawn("SOLDIER", "Americans", 15, 15);
        let first = spawn("CABHUT", "Russians", 17, 15);
        let _second = spawn("CABHUT", "Russians", 23, 15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Attack(None)));
        let mut controller = sim.player_rts.take().unwrap();
        let mut generated = Vec::new();
        sim.delegated_combat(&mut controller, &rules, |cmd| generated.push(cmd));
        let attack_move = |rx| Command::AttackMove {
            entity_id: soldier,
            target: None,
            destination: Some(TargetKind::Cell(rx, 15)),
        };
        assert_eq!(generated.as_slice(), &[attack_move(17)]);
        sim.uninit_with_rules(first, &rules);
        generated.clear();
        // Model the state returned by the native mission on arrival.
        sim.mission_queue_exact(
            soldier,
            MissionId::from_known(MissionType::Guard),
            1,
            sim.session.binary_frame(),
            &LiveReadyInputProvider { rules: &rules },
        )
        .unwrap();
        sim.delegated_combat(&mut controller, &rules, |cmd| generated.push(cmd));
        assert_eq!(generated.as_slice(), &[attack_move(23)]);
        generated.clear();
        sim.delegated_combat(&mut controller, &rules, |cmd| generated.push(cmd));
        assert!(generated.is_empty(), "the same objective is not reissued");
    }
}
