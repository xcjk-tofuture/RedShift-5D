//! Focused regression tests for the VERA economy director, expansion state
//! machine and exit-preserving walls.

use super::*;
use std::collections::BTreeSet;

use crate::rules::ini_parser::IniFile;
use crate::rules::object_type::ObjectCategory;
use crate::sim::arena_fixture::{clear_ground_ini, flat_arena};
use crate::sim::base_plan::{BasePlanNode, pack_base_plan_cell, unpack_base_plan_cell};
use crate::sim::credit_income::add_credits;
use crate::sim::miner::ResourceType;
use crate::sim::scenario_session::ScenarioGameMode;
use crate::sim::tiberium::test_support::{place_tiberium_on_map, tiberium_rules_text};

const RULES: &str = "[General]\nHarvesterUnit=HARV\nBaseUnit=MCV\n\
    HarvestersPerRefinery=1,1,1\nAIBaseSpacing=2\n\
    [AI]\nBuildConst=YARD\nBuildRefinery=REF\nBuildWeapons=WEAP\nBuildPower=POW\n\
    ConcreteWalls=WALL\n\
    [Countries]\n0=Americans\n[Americans]\nSide=GDI\n\
    [InfantryTypes]\n[AircraftTypes]\n\
    [VehicleTypes]\n0=HARV\n1=MCV\n2=TANK\n\
    [BuildingTypes]\n0=YARD\n1=REF\n2=WEAP\n3=POW\n4=WALL\n5=TECH\n\
    [YARD]\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nCost=3000\nTechLevel=1\n\
    ProtectWithWall=yes\nPower=-50\nOwner=Americans\n\
    [REF]\nStrength=1000\nRefinery=yes\nResourceDestination=yes\nCost=2000\nTechLevel=1\n\
    Owner=Americans\nAdjacent={adjacent}\n\
    [WEAP]\nStrength=1000\nWeaponsFactory=yes\nFactory=UnitType\nCost=2000\nTechLevel=1\n\
    Owner=Americans\n\
    [POW]\nStrength=750\nPower=100\nCost=600\nTechLevel=1\nOwner=Americans\n\
    [WALL]\nStrength=300\nWall=yes\nAIBasePlanningSide=0\nCost=100\nTechLevel=1\nOwner=Americans\n\
    [TECH]\nStrength=1000\nCost=1500\nTechLevel=1\nOwner=Americans\n\
    [HARV]\nStrength=600\nHarvester=yes\nResourceGatherer=yes\nCost=1400\nTechLevel=1\n\
    Owner=Americans\nSpeed=4\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
    [MCV]\nStrength=1000\nCost=2000\nTechLevel=1\nOwner=Americans\nDeploysInto=YARD\nSpeed=4\n\
    Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
    [TANK]\nStrength=300\nCost=700\nTechLevel=1\nOwner=Americans\nPrimary=Rifle\nSpeed=6\n\
    Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
    [Rifle]\nDamage=10\nROF=30\nRange=5\nProjectile=Invisible\nWarhead=SA\n\
    [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n";

const ART: &str = "[YARD]\nFoundation=3x3\n[REF]\nFoundation=3x2\n\
    [WEAP]\nFoundation=3x2\n[POW]\nFoundation=2x2\n[WALL]\nFoundation=1x1\n\
    [TECH]\nFoundation=3x3\n[TANK]\nFoundation=1x1\n";

fn rules_with(adjacent: i32) -> RuleSet {
    let text = RULES.replace("{adjacent}", &adjacent.to_string());
    let ini = clear_ground_ini(&format!("{text}{}", tiberium_rules_text()));
    RuleSet::from_ini_with_fixed_art_for_test(&ini, &IniFile::from_str(ART))
        .expect("economy-expansion test rules parse")
}

fn fixture(credits: i32, adjacent: i32) -> (Simulation, RuleSet, InternedId, PathGrid) {
    let rules = rules_with(adjacent);
    let mut sim = Simulation::new();
    let grid = flat_arena(&mut sim, &rules);
    sim.intern_rule_type_ids(&rules);
    sim.resolve_type_handles(&rules);
    sim.overlay_grid = Some(crate::sim::overlay_grid::OverlayGrid::new(32, 32));
    sim.session
        .set_game_mode(ScenarioGameMode::from_legacy_nonzero(true));
    let owner = sim.interner.intern("Americans");
    let country = sim.interner.intern("Americans");
    let mut house = HouseState::new(owner, 0, Some(country), false, credits, 10);
    house.set_base_center((12, 12));
    house.anchor_base_plan((12, 12));
    sim.houses.register(house);
    (sim, rules, owner, grid)
}

fn spawn(sim: &mut Simulation, rules: &RuleSet, kind: &str, x: u16, y: u16) -> u64 {
    sim.spawn_object(kind, "Americans", x, y, 0, rules)
        .expect("fixture object spawns")
}

fn economy(sim: &mut Simulation, owner: InternedId, gatherers: i32, destinations: i32, war: i32) {
    sim.houses
        .get_mut(&owner)
        .expect("fixture house")
        .tracking_mut_for_test()
        .set_economy_for_test(gatherers, destinations, war);
}

fn enable(sim: &mut Simulation, owner: InternedId) {
    sim.houses
        .get_mut(&owner)
        .expect("fixture house")
        .ai_production_mut()
        .economy_expansion_mut()
        .enhanced = true;
}

fn base_buildings(sim: &mut Simulation, rules: &RuleSet) {
    spawn(sim, rules, "YARD", 12, 12);
    spawn(sim, rules, "REF", 16, 12);
    spawn(sim, rules, "WEAP", 12, 16);
}

fn harvester_index(rules: &RuleSet) -> i32 {
    rules
        .type_array_index(ObjectCategory::Vehicle, "HARV")
        .expect("HARV registered")
}

#[test]
fn last_harvester_loss_budgets_a_replacement_first() {
    let (mut sim, rules, owner, _grid) = fixture(5_000, 3);
    base_buildings(&mut sim, &rules);
    // The refinery stands, the war factory stands, and the last harvester
    // just died: zero gatherers on the map.
    economy(&mut sim, owner, 0, 1, 1);
    enable(&mut sim, owner);
    sim.session.set_binary_frame_for_test(1_000);

    let report = diagnose(&sim, &rules, owner).expect("house exists");
    assert!(
        matches!(report.diagnosis, EconomyDiagnosis::HarvesterLoss { .. }),
        "{:?}",
        report.diagnosis
    );
    assert_eq!(report.budget.priority, BudgetPriority::Harvester);
    assert_eq!(report.budget.reserve, report.budget.harvester_price);

    computer_economy_tick(&mut sim, &rules, owner, None);

    let house = &sim.houses[&owner];
    assert_eq!(
        house.ai_unit_choices().get(UnitChoiceKind::Unit),
        harvester_index(&rules),
        "the Unit choice is the harvester"
    );
    assert_eq!(house.ai_production().mode(), 2, "harvester production mode");
}

#[test]
fn three_economy_failures_are_distinguished() {
    // (a) Last harvester lost.
    {
        let (mut sim, rules, owner, _grid) = fixture(5_000, 3);
        base_buildings(&mut sim, &rules);
        economy(&mut sim, owner, 0, 1, 1);
        let report = diagnose(&sim, &rules, owner).unwrap();
        assert!(matches!(
            report.diagnosis,
            EconomyDiagnosis::HarvesterLoss {
                gatherers: 0,
                refinery_missing: false,
                ..
            }
        ));
        assert_eq!(report.budget.priority, BudgetPriority::Harvester);
    }
    // (b) Harvesters and ore exist, but no credit has arrived.
    {
        let (mut sim, rules, owner, _grid) = fixture(5_000, 3);
        base_buildings(&mut sim, &rules);
        spawn(&mut sim, &rules, "HARV", 16, 15);
        for cell in [(19, 13), (20, 13), (19, 14), (20, 14)] {
            place_tiberium_on_map(&mut sim, cell, ResourceType::Ore, 6);
        }
        economy(&mut sim, owner, 1, 1, 1);
        sim.houses
            .get_mut(&owner)
            .unwrap()
            .ai_production_mut()
            .economy_expansion_mut()
            .seed_income_for_test(-5_000, 0);
        let report = diagnose(&sim, &rules, owner).unwrap();
        assert!(
            matches!(report.diagnosis, EconomyDiagnosis::RouteBlocked { .. }),
            "{:?}",
            report.diagnosis
        );
        assert!(
            report.budget.priority != BudgetPriority::Harvester,
            "a blocked route does not ask for another harvester"
        );
    }
    // (c) The near-base field is exhausted; ore remains farther out.
    {
        let (mut sim, rules, owner, _grid) = fixture(5_000, 3);
        base_buildings(&mut sim, &rules);
        spawn(&mut sim, &rules, "HARV", 16, 15);
        for cell in [(27, 27), (28, 27), (27, 28), (28, 28)] {
            place_tiberium_on_map(&mut sim, cell, ResourceType::Ore, 6);
        }
        economy(&mut sim, owner, 1, 1, 1);
        let report = diagnose(&sim, &rules, owner).unwrap();
        match report.diagnosis {
            EconomyDiagnosis::FieldDepleted { far_ore_cells, .. } => {
                assert!(far_ore_cells > 0, "the far field is visible")
            }
            other => panic!("expected depletion, got {other:?}"),
        }
    }
}

fn far_ore(sim: &mut Simulation, center: (u16, u16)) {
    for dy in 0..3 {
        for dx in 0..3 {
            place_tiberium_on_map(sim, (center.0 + dx, center.1 + dy), ResourceType::Ore, 6);
        }
    }
}

#[test]
fn in_build_range_expansion_queues_a_refinery_at_the_new_field() {
    let (mut sim, rules, owner, _grid) = fixture(20_000, 24);
    spawn(&mut sim, &rules, "YARD", 12, 12);
    far_ore(&mut sim, (27, 27));
    economy(&mut sim, owner, 1, 1, 1);

    let memory = *sim.houses[&owner].ai_production().economy_expansion();
    let plan = plan_expansion(&sim, &rules, owner, None, &memory).expect("an expansion plan");
    assert_eq!(plan.method, ExpansionMethod::Refinery, "{plan:?}");
    assert!(
        chebyshev(plan.site, (27, 27)) <= 8,
        "the refinery site is near the new field: {plan:?}"
    );
    assert!(plan.cost > 0, "the start cost is reported");
}

#[test]
fn out_of_range_expansion_requires_an_mcv_and_completes_only_on_income() {
    let (mut sim, rules, owner, _grid) = fixture(20_000, 3);
    spawn(&mut sim, &rules, "YARD", 12, 12);
    spawn(&mut sim, &rules, "WEAP", 12, 16);
    spawn(&mut sim, &rules, "HARV", 16, 15);
    spawn(&mut sim, &rules, "TANK", 17, 15);
    spawn(&mut sim, &rules, "TANK", 18, 15);
    economy(&mut sim, owner, 1, 1, 1);
    sim.houses
        .get_mut(&owner)
        .unwrap()
        .tracking_mut_for_test()
        .set_naval_land_for_test(4, 0, 0);
    far_ore(&mut sim, (25, 25));

    let memory = *sim.houses[&owner].ai_production().economy_expansion();
    let plan = plan_expansion(&sim, &rules, owner, None, &memory).expect("an expansion plan");
    assert_eq!(plan.method, ExpansionMethod::Mcv, "{plan:?}");

    // The deployed MCV becomes a Construction Yard at the expansion cell.
    spawn(&mut sim, &rules, "YARD", plan.site.0, plan.site.1);
    {
        let memory = sim
            .houses
            .get_mut(&owner)
            .expect("fixture house")
            .ai_production_mut()
            .economy_expansion_mut();
        memory.phase = ExpansionPhase::NewBase {
            site: plan.site,
            started: 0,
        };
    }
    sim.session.set_binary_frame_for_test(100);
    super::step_expansion(&mut sim, &rules, owner, None, 100);
    assert!(
        matches!(
            sim.houses[&owner]
                .ai_production()
                .economy_expansion()
                .phase(),
            ExpansionPhase::Refinery { .. }
        ),
        "the new base queues a refinery"
    );

    let refinery_cell = [(-4_i32, 0), (4, 0), (0, -4), (0, 4)]
        .into_iter()
        .filter_map(|(dx, dy)| {
            Some((
                u16::try_from(i32::from(plan.site.0) + dx).ok()?,
                u16::try_from(i32::from(plan.site.1) + dy).ok()?,
            ))
        })
        .find(|&(x, y)| {
            sim.spawn_object("REF", "Americans", x, y, 0, &rules)
                .is_some()
        })
        .expect("expansion refinery spawns near new yard");
    sim.session.set_binary_frame_for_test(150);
    super::step_expansion(&mut sim, &rules, owner, None, 150);
    assert!(
        matches!(
            sim.houses[&owner]
                .ai_production()
                .economy_expansion()
                .phase(),
            ExpansionPhase::AwaitIncome { .. }
        ),
        "a refinery alone does not complete the expansion"
    );

    spawn(
        &mut sim,
        &rules,
        "HARV",
        refinery_cell.0.saturating_sub(1),
        refinery_cell.1.saturating_add(3),
    );
    sim.session.set_binary_frame_for_test(200);
    super::step_expansion(&mut sim, &rules, owner, None, 200);
    assert!(
        matches!(
            sim.houses[&owner]
                .ai_production()
                .economy_expansion()
                .phase(),
            ExpansionPhase::AwaitIncome { .. }
        ),
        "a harvester near the new refinery is not income yet"
    );

    add_credits(&mut sim.houses, owner, 200);
    super::step_expansion(&mut sim, &rules, owner, None, 201);
    assert_eq!(
        sim.houses[&owner]
            .ai_production()
            .economy_expansion()
            .phase(),
        ExpansionPhase::Idle,
        "income at the new refinery completes the expansion"
    );
}

#[test]
fn allied_wall_plan_never_covers_the_war_factory_exit() {
    let (mut sim, rules, owner, grid) = fixture(10_000, 3);
    let yard = spawn(&mut sim, &rules, "YARD", 12, 12);
    let factory = spawn(&mut sim, &rules, "WEAP", 15, 13);
    let _ = (yard, factory);
    economy(&mut sim, owner, 0, 0, 1);
    let yard_index = rules.building_type_index("YARD").unwrap();
    let wall_index = rules.building_type_index("WALL").unwrap();
    sim.houses
        .get_mut(&owner)
        .unwrap()
        .base_plan_mut()
        .set_nodes_for_test(vec![
            BasePlanNode {
                type_or_control: yard_index,
                packed_cell: pack_base_plan_cell(12, 12),
                filled: false,
                retry_count: 0,
            },
            BasePlanNode {
                type_or_control: -1,
                packed_cell: 0,
                filled: false,
                retry_count: 0,
            },
        ]);

    let built = super::super::build_walls(
        &sim.interner,
        &sim.substrate,
        Some(&grid),
        &mut sim.houses,
        &rules,
        owner,
        1,
        WallMode::Stock,
    );
    assert!(built, "the stock policy still builds safe walls");

    let nodes = sim.houses[&owner].base_plan().nodes();
    let wall_cells: BTreeSet<(u16, u16)> = nodes
        .iter()
        .filter(|node| node.type_or_control == wall_index)
        .filter_map(|node| {
            let (x, y) = unpack_base_plan_cell(node.packed_cell);
            Some((u16::try_from(x).ok()?, u16::try_from(y).ok()?))
        })
        .collect();
    assert!(!wall_cells.is_empty(), "the yard is still walled");

    // The Allied war factory footprint and its one-cell exit ring.
    let (width, height) = rules.object("WEAP").unwrap().foundation.dimensions();
    let footprint: BTreeSet<(u16, u16)> = (15..15 + width)
        .flat_map(|x| (13..13 + height).map(move |y| (x, y)))
        .collect();
    let mut exit_ring = BTreeSet::new();
    for &(x, y) in &footprint {
        for (dx, dy) in crate::util::direction::DIRECTION_DELTAS {
            if let (Ok(nx), Ok(ny)) = (
                u16::try_from(i32::from(x) + dx),
                u16::try_from(i32::from(y) + dy),
            ) {
                if !footprint.contains(&(nx, ny)) {
                    exit_ring.insert((nx, ny));
                }
            }
        }
    }
    assert!(
        wall_cells.is_disjoint(&exit_ring),
        "no wall cell may sit in the factory exit ring: {:?}",
        wall_cells.intersection(&exit_ring).collect::<Vec<_>>()
    );
    assert!(
        wall_cells_leave_exits_open(
            &sim.interner,
            &sim.substrate,
            Some(&grid),
            &rules,
            owner,
            &wall_cells,
        ),
        "the planned walls still leave the factory an open route"
    );
}

#[test]
fn delegated_house_skips_automatic_walls_until_explicitly_allowed() {
    let (mut sim, rules, owner, _grid) = fixture(10_000, 3);
    spawn(&mut sim, &rules, "YARD", 8, 8);
    sim.session.set_game_mode(ScenarioGameMode::Skirmish);
    sim.session.set_current_house_for_test(Some(owner));
    sim.houses
        .get_mut(&owner)
        .unwrap()
        .set_is_human_for_test(true);
    assert!(sim.set_player_rts_delegated(true));

    assert_eq!(wall_mode(&sim, owner), WallMode::Disabled);
    assert!(!autofill_allowed(&sim, owner));
    assert!(!perimeter_walls_allowed(&sim, owner));

    let memory = sim
        .houses
        .get_mut(&owner)
        .expect("fixture house")
        .ai_production_mut()
        .economy_expansion_mut();
    memory.wall_protection = WallProtection::KeyBuildingsOnly;
    assert_eq!(wall_mode(&sim, owner), WallMode::KeyBuildingsOnly);
    let yard = rules.object("YARD").unwrap();
    let refinery = rules.object("REF").unwrap();
    assert!(is_key_wall_building(&rules, yard));
    assert!(!is_key_wall_building(&rules, refinery));

    // An unmanaged computer house keeps the stock policy.
    let (sim, _rules, computer, _grid) = fixture(10_000, 3);
    assert_eq!(wall_mode(&sim, computer), WallMode::Stock);
}

fn delegated_house(sim: &mut Simulation, owner: InternedId) {
    sim.session.set_game_mode(ScenarioGameMode::Skirmish);
    sim.session.set_current_house_for_test(Some(owner));
    sim.houses
        .get_mut(&owner)
        .expect("fixture house")
        .set_is_human_for_test(true);
    assert!(sim.set_player_rts_delegated(true));
}

fn queued_types(sim: &Simulation, commands: &[Command]) -> Vec<String> {
    commands
        .iter()
        .filter_map(|command| match command {
            Command::QueueProduction { type_id } => Some(sim.interner.resolve(*type_id).to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn delegated_recovery_saves_for_the_last_harvester_instead_of_buying_a_tank() {
    let (mut sim, rules, owner, _grid) = fixture(700, 3);
    base_buildings(&mut sim, &rules);
    // Refinery and war factory stand, the last gatherer is gone, and the
    // wallet holds exactly one cheap tank's price (TANK=700, HARV=1400).
    economy(&mut sim, owner, 0, 1, 1);
    delegated_house(&mut sim, owner);
    sim.session.set_binary_frame_for_test(1_000);

    let commands = sim.delegated_production_for_test(owner, &rules, None, FrameEffects::default());
    let queued = queued_types(&sim, &commands);
    assert!(
        !queued.iter().any(|name| name.eq_ignore_ascii_case("TANK")),
        "the reserved harvester budget must not be spent on a tank: {queued:?}"
    );

    // Once the wallet reaches the harvester price, the same delegated pass
    // queues the replacement gatherer.
    add_credits(&mut sim.houses, owner, 700);
    sim.session.set_binary_frame_for_test(1_100);
    let commands = sim.delegated_production_for_test(owner, &rules, None, FrameEffects::default());
    let queued = queued_types(&sim, &commands);
    assert!(
        queued.iter().any(|name| name.eq_ignore_ascii_case("HARV")),
        "the saved credits buy the replacement harvester: {queued:?}"
    );
}

#[test]
fn route_clearance_and_idle_mcv_selection_never_take_the_fps_unit() {
    let (mut sim, rules, owner, _grid) = fixture(10_000, 3);
    base_buildings(&mut sim, &rules);
    far_ore(&mut sim, (19, 14));
    economy(&mut sim, owner, 1, 1, 1);
    let fps_tank = spawn(&mut sim, &rules, "TANK", 18, 15);
    let escort = spawn(&mut sim, &rules, "TANK", 17, 15);
    sim.take_fps_unit_control(fps_tank, &rules);
    assert_eq!(sim.fps_controlled_entity, Some(fps_tank));

    let escorts = route_clearance_escorts(&sim, &rules, owner, (19, 14));
    assert_eq!(escorts, vec![escort], "the piloted tank is not an escort");
    assert!(!escorts.contains(&fps_tank));

    let mcv = spawn(&mut sim, &rules, "MCV", 21, 12);
    sim.take_fps_unit_control(mcv, &rules);
    assert_eq!(
        idle_mcv_near(&sim, &rules, owner, (12, 12)),
        None,
        "a piloted MCV is not an idle expansion MCV"
    );
    sim.set_fps_controlled_entity(None);
    assert_eq!(idle_mcv_near(&sim, &rules, owner, (12, 12)), Some(mcv));
}

#[test]
fn a_blocked_route_posts_the_guards_on_the_ore_cell() {
    let (mut sim, rules, owner, _grid) = fixture(5_000, 3);
    base_buildings(&mut sim, &rules);
    spawn(&mut sim, &rules, "HARV", 16, 15);
    for cell in [(19, 13), (20, 13), (19, 14), (20, 14)] {
        place_tiberium_on_map(&mut sim, cell, ResourceType::Ore, 6);
    }
    economy(&mut sim, owner, 1, 1, 1);
    sim.houses
        .get_mut(&owner)
        .unwrap()
        .ai_production_mut()
        .economy_expansion_mut()
        .seed_income_for_test(-5_000, 0);

    let points = sim.rts_economy_support_points(owner, &rules);
    let blocked = points
        .iter()
        .find(|point| point.entity_id == 0)
        .expect("the blocked ore cell is a support point");
    assert!(blocked.needs_escort);
    assert!(
        chebyshev((blocked.rx, blocked.ry), (19, 13)) <= 1,
        "the patrol post is the blocked ore cell"
    );
    assert_eq!(
        points.first().map(|point| point.entity_id),
        Some(0),
        "guards prioritise the blocked mining line"
    );
}

fn producer_exit_ring(rules: &RuleSet, name: &str, origin: (u16, u16)) -> BTreeSet<(u16, u16)> {
    let ty = rules.object(name).expect("producer type");
    let mut footprint = BTreeSet::new();
    for (dx, dy) in ty.foundation.cell_offsets() {
        let (Ok(x), Ok(y)) = (
            u16::try_from(i32::from(origin.0) + i32::from(dx)),
            u16::try_from(i32::from(origin.1) + i32::from(dy)),
        ) else {
            continue;
        };
        footprint.insert((x, y));
    }
    let mut ring = BTreeSet::new();
    for &(x, y) in &footprint {
        for (dx, dy) in crate::util::direction::DIRECTION_DELTAS {
            if let (Ok(nx), Ok(ny)) = (
                u16::try_from(i32::from(x) + dx),
                u16::try_from(i32::from(y) + dy),
            ) && !footprint.contains(&(nx, ny))
            {
                ring.insert((nx, ny));
            }
        }
    }
    ring
}

#[test]
fn autofill_filter_never_seals_weapons_factory_or_refinery_exits() {
    let (mut sim, rules, owner, _grid) = fixture(10_000, 3);
    spawn(&mut sim, &rules, "YARD", 12, 12);
    spawn(&mut sim, &rules, "WEAP", 15, 13);
    spawn(&mut sim, &rules, "REF", 9, 16);
    let factory_ring = producer_exit_ring(&rules, "WEAP", (15, 13));
    let refinery_ring = producer_exit_ring(&rules, "REF", (9, 16));
    assert!(!factory_ring.is_empty() && !refinery_ring.is_empty());

    let mut gap: Vec<(u16, u16)> = factory_ring
        .iter()
        .copied()
        .chain(refinery_ring.iter().copied())
        .collect();
    gap.push((10, 11));
    let filtered = filter_autofill_cells(&sim, &rules, owner, gap);
    assert_eq!(
        filtered,
        vec![(10, 11)],
        "autofill may not fill a producer exit ring"
    );
    let walls: BTreeSet<(u16, u16)> = filtered.into_iter().collect();
    assert!(wall_cells_leave_exits_open(
        &sim.interner,
        &sim.substrate,
        sim.path_grid.as_deref(),
        &rules,
        owner,
        &walls,
    ));
}
