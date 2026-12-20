//! Hunt's no-target arm (`0x004D54EE..0x004D557C`) through the Foot
//! dispatcher: `IsControlledByHuman(owner)` (`0x0050B730`) or a nonzero
//! `g_GameMode` (`0x00A8B238`) takes the idle-action virtual (`vt+0x478`);
//! only a computer house in a campaign marches on the player instead.

use crate::sim::house_state::HouseState;
use crate::sim::mission::state::MissionTestFixture;
use crate::sim::mission::{MissionDispatchTimer, MissionId, MissionType};
use crate::sim::world::{ObjectAiCtx, Simulation};

/// On retail rules a rifleman (`E1`) hunting a map with no enemy runs its
/// idle action for every owner in a non-campaign match, computer included,
/// and for a human in a campaign; a campaign computer's does not.
#[test]
fn a_hunter_without_a_target_idles_unless_a_campaign_computer_owns_it() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules_for_map("XMP03T4.MAP")
    else {
        return;
    };
    let rules = retail.rules;
    assert!(!rules.object("E1").unwrap().stupid_hunt);
    for (owner, game_mode_nonzero, idles) in [
        ("Russians", true, true),
        ("Americans", true, true),
        ("Americans", false, true),
        ("Russians", false, false),
    ] {
        let mut sim = Simulation::with_seed(9);
        sim.intern_rule_type_ids(&rules);
        sim.resolve_type_handles(&rules);
        for (name, side, human) in [("Americans", 0, true), ("Russians", 1, false)] {
            let id = sim.interner.intern(name);
            sim.houses
                .register(HouseState::new(id, side, None, human, 0, 10));
        }
        sim.session.set_game_mode(
            crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(game_mode_nonzero),
        );
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        let hunter = sim
            .spawn_object_at_height("E1", owner, 10, 10, 0, 0, &rules)
            .unwrap();
        // The idle receiver admits only a standing man (Doing Ready, Guard or
        // Tread); the ordinary Do_Action receiver puts him there.
        assert!(
            sim.infantry_do_action(
                hunter,
                crate::sim::movement::infantry_action::DO_READY,
                false,
                &rules,
                &mut crate::sim::world::FrameEffects::default(),
            )
            .unwrap()
        );
        let now = sim.session.binary_frame();
        let entity = sim.substrate.entities.get_mut(hunter).unwrap();
        entity.mission.apply_test_fixture(MissionTestFixture {
            current: MissionId::from_known(MissionType::Hunt),
            queued: MissionId::NONE,
            suspended: MissionId::NONE,
            movement_bypass_latch: 0,
            handler_state: 0,
            mission_start_frame: now,
            ai_counter: 0,
            dispatch_timer: MissionDispatchTimer::at_frame(now),
        });
        let idle_timer = entity.infantry.as_ref().unwrap().idle_action_timer();
        assert!(idle_timer.due(now), "a fresh rifleman is ready to idle");

        crate::sim::world::dispatch_foot_mission(
            &mut sim,
            hunter,
            &rules,
            &mut ObjectAiCtx::default(),
        )
        .unwrap();

        let entity = sim.substrate.entities.get(hunter).unwrap();
        assert_eq!(entity.attack_target.target(), None, "no enemy to hunt");
        assert_eq!(entity.mission.current().known(), Some(MissionType::Hunt));
        assert_eq!(
            !entity
                .infantry
                .as_ref()
                .unwrap()
                .idle_action_timer()
                .due(now),
            idles,
            "{owner}, game mode nonzero {game_mode_nonzero}: idle action re-arms its timer"
        );
    }
}

/// The same stock YTNK used by ALL06's Wave4 must march after a scan miss.
/// This cropped world supplies retained House base cells; the connected
/// Action6 producer and original branch have separate executable controls.
#[test]
fn campaign_hunt_marches_to_the_current_players_primary_or_alternate_base() {
    use crate::sim::components::NavTargetRef;

    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules_for_map("XMP03T4.MAP")
    else {
        return;
    };
    let rules = retail.rules;
    for (game_mode_nonzero, human, player_control, primary, alternate, destination) in [
        (false, false, false, (20, 20), (0, 0), Some((20, 20))),
        (false, false, false, (20, 20), (24, 22), Some((24, 22))),
        (false, false, false, (0, 0), (24, 22), Some((24, 22))),
        (false, false, false, (0, 0), (0, 0), None),
        (true, false, false, (20, 20), (0, 0), None),
        (false, true, false, (20, 20), (0, 0), None),
        (false, false, true, (20, 20), (0, 0), None),
    ] {
        let mut sim = Simulation::with_seed(31);
        sim.intern_rule_type_ids(&rules);
        sim.resolve_type_handles(&rules);
        sim.session.set_game_mode(
            crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(game_mode_nonzero),
        );
        let player = sim.intern("Americans");
        let owner = sim.intern("YuriCountry");
        let mut player_house = HouseState::new(player, 0, None, true, 0, 10);
        player_house.set_base_center(primary);
        player_house.set_alternate_base(alternate);
        sim.houses.register(player_house);
        let mut ai_house = HouseState::new(owner, 2, None, human, 0, 10);
        ai_house.set_player_control_for_test(player_control);
        // The AI's own base must not be mistaken for the player's.
        ai_house.set_base_center((30, 30));
        sim.houses.register(ai_house);
        sim.session.set_current_house_for_test(Some(player));
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        let hunter = sim
            .spawn_object("YTNK", "YuriCountry", 10, 10, 0, &rules)
            .unwrap();
        let now = sim.session.binary_frame();
        sim.substrate
            .entities
            .get_mut(hunter)
            .unwrap()
            .mission
            .apply_test_fixture(MissionTestFixture {
                current: MissionId::from_known(MissionType::Hunt),
                queued: MissionId::NONE,
                suspended: MissionId::NONE,
                movement_bypass_latch: 0,
                handler_state: 0,
                mission_start_frame: now,
                ai_counter: 0,
                dispatch_timer: MissionDispatchTimer::at_frame(now),
            });

        crate::sim::world::dispatch_foot_mission(
            &mut sim,
            hunter,
            &rules,
            &mut ObjectAiCtx::default(),
        )
        .unwrap();

        let actor = sim.entities().get(hunter).unwrap();
        assert_eq!(actor.attack_target.target(), None);
        assert_eq!(
            actor.navigation.nav_com(),
            destination.map(|(x, y)| NavTargetRef::cell(x, y))
        );
        assert_eq!(
            actor.mission.current().known(),
            Some(if destination.is_some() {
                MissionType::Move
            } else {
                MissionType::Hunt
            }),
            "mode={game_mode_nonzero}, human={human}, player_control={player_control}, primary={primary:?}, alternate={alternate:?}",
        );
    }
}

#[test]
fn skirmish_hunt_march_prefers_same_zone_target_over_closer_cross_zone_target() {
    use crate::sim::components::NavTargetRef;

    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules_for_map("XMP03T4.MAP")
    else {
        return;
    };
    let rules = retail.rules;
    let mut sim = Simulation::with_seed(42);
    sim.intern_rule_type_ids(&rules);
    sim.resolve_type_handles(&rules);
    sim.session
        .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Skirmish);
    let ai = sim.intern("Americans");
    let enemy = sim.intern("Russians");
    sim.houses.register(HouseState::new(ai, 0, None, false, 0, 10));
    sim.houses
        .register(HouseState::new(enemy, 1, None, false, 0, 10));
    crate::sim::ai_base_building::expansion::set_tactical_ai(&mut sim, ai, true);
    crate::sim::arena_fixture::flat_ground(&mut sim, &rules);

    let hunter = sim
        .spawn_object("MTNK", "Americans", 10, 15, 0, &rules)
        .unwrap();
    // Put a wall across x=15 splitting the map into left (x<15) and right (x>15) zones.
    if let Some(mut grid) = sim.path_grid.as_deref().cloned() {
        for y in 0..grid.height() {
            grid.set_blocked(15, y, true);
        }
        sim.rebuild_zone_grid(&grid);
        sim.path_grid = Some(std::sync::Arc::new(grid));
    }

    // Closer hostile across the barrier at (18, 15), farther reachable hostile on same side at (2, 15).
    let _cross_zone = sim
        .spawn_object("E1", "Russians", 18, 15, 0, &rules)
        .unwrap();
    let _same_zone = sim
        .spawn_object("E1", "Russians", 2, 15, 0, &rules)
        .unwrap();

    let now = sim.session.binary_frame();
    sim.substrate
        .entities
        .get_mut(hunter)
        .unwrap()
        .mission
        .apply_test_fixture(MissionTestFixture {
            current: MissionId::from_known(MissionType::Hunt),
            queued: MissionId::NONE,
            suspended: MissionId::NONE,
            movement_bypass_latch: 0,
            handler_state: 0,
            mission_start_frame: now,
            ai_counter: 0,
            dispatch_timer: MissionDispatchTimer::at_frame(now),
        });

    super::skirmish_hunt_march(&mut sim, hunter, &rules, &mut ObjectAiCtx::default());
    let actor = sim.entities().get(hunter).unwrap();
    assert_eq!(
        actor.navigation.nav_com(),
        Some(NavTargetRef::cell(2, 15)),
        "skirmish_hunt_march must pick reachable same-zone enemy instead of closer unreachable cross-zone enemy"
    );
}
