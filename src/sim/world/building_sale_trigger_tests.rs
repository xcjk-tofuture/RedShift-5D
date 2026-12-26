//! ALL01's authored SpySat_Boom through a physical building sale.
//!
//! This is a Rust composition regression: campaign loading, SELL delivery,
//! build-down, the live Tag callback and its map effects run their ordinary
//! owners. The explored-map prior is supplied through Map::Reveal; the earlier
//! playthrough that explored those cells and whole-match native RNG parity are
//! outside this test. No authored trigger or map actor is replaced.

use super::{DefinitionReference, TagAttachment};
use crate::headless_scenario::HeadlessScenario;
use crate::map::resolved_terrain::{ResolvedTerrainGrid, SharedCellDummy};
use crate::map::tile_variant_selector::TileVariantSelectorCache;
use crate::rules::rule_policy::RulePolicy;
use crate::sim::command::{Command, CommandEnvelope};
use crate::sim::mission::MissionType;
use crate::sim::scenario_bootstrap::{
    FreshScenarioPrefix, NativeStartBounds, ScenarioBootstrapRng,
};
use crate::sim::scenario_session::ScenarioDescriptor;
use crate::sim::world::UninitContext;

const MAP: &str = "ALL01UMD.MAP";
const TAG: &str = "0BE0AB4C";
const TRIGGER: &str = "061FF03C";
const WAYPOINT: (u16, u16) = (53, 69);

fn campaign_scene(map_name: &str, remove_home: bool) -> HeadlessScenario {
    campaign_scene_with_seed(map_name, remove_home, 0x44A1_EF)
}

fn campaign_scene_with_seed(map_name: &str, remove_home: bool, seed: u32) -> HeadlessScenario {
    let (root, mut assets) = crate::rules::retail_ini_fixture::retail_assets()
        .expect("run with RA2_DIR and VERA20K_REQUIRE_RETAIL_ASSETS=1");
    let mut map =
        crate::map::source::load_map_by_name_or_path_with_assets(&root, map_name, &assets)
            .expect("physical campaign map")
            .map;
    if remove_home {
        let home = map.basic.home_cell.unwrap_or(699);
        map.ini = map
            .ini
            .without_entry_for_test("Waypoints", &home.to_string());
        map.waypoints = crate::map::waypoints::parse_waypoints(&map.ini);
        assert!(!map.waypoints.contains_key(&(home as u32)));
    }
    let audio = crate::rules::audio_sources::AudioDefinitions::select(&assets);
    let mut native_rules = crate::rules::retail_ini_fixture::retail_rules_owner(&assets);
    let named = assets
        .resolve_ref(&map_name.replace(".MAP", ".INI"))
        .map(|_| {
            crate::rules::retail_sources::select_ini(&assets, &map_name.replace(".MAP", ".INI"))
                .expect("optional campaign basename INI")
                .ini
        });
    let (mut rules, _, art_ini, native_rules_receipt) = native_rules
        .load_scenario(
            crate::rules::process_owner::NativeScenarioRulesPrefix::Campaign(named.as_ref()),
            &map.ini,
        )
        .expect("campaign Rules process prefix")
        .into_parts();
    let teams = crate::rules::team_ai_ini::TeamAiIniRegistry::load_retail(
        &assets,
        &map.ini,
        RulePolicy::stock_campaign(),
    )
    .expect("campaign AI definitions");
    let theater =
        crate::map::theater::load_theater(&mut assets, &map.header.theater).expect("ALL01 theater");
    rules.install_art_data(crate::rules::art_data::ArtRegistry::from_ini(&art_ini));
    let roster =
        crate::map::houses::parse_house_roster(&map.ini, &rules.color_schemes, Some(&rules));
    let lighting = crate::map::lighting::parse_lighting_profiles(&map.ini);
    let bounds = NativeStartBounds::from_map_header(&map.header).expect("ALL01 cell-array bounds");
    map.special_flags.resolve_campaign_defaults(None);
    let descriptor = ScenarioDescriptor {
        seed,
        map_name: map_name.into(),
        theater: map.header.theater.clone(),
        rule_policy: crate::rules::rule_policy::RulePolicy::stock_campaign(),
        free_radar: map.basic.free_radar.unwrap_or(false),
        ignore_global_ai_triggers: map.basic.ignore_global_ai_triggers.unwrap_or(false),
        train_crate: map.basic.train_crate.unwrap_or(false),
        truck_crate: map.basic.truck_crate.unwrap_or(false),
        ice_growth_enabled: map.basic.ice_growth_enabled,
        vein_growth_enabled: map.basic.vein_growth_enabled,
        tiberium_grows_flag: map.special_flags.tiberium_grows.unwrap(),
        tiberium_spreads_flag: map.special_flags.tiberium_spreads.unwrap(),
        harvester_immune: map.special_flags.harvester_immune.unwrap(),
        map_width: bounds.min_rx + bounds.width,
        map_height: bounds.min_rx + bounds.width,
        lighting: crate::sim::scenario_session::ScenarioLightingState::from_map(&lighting),
        ..Default::default()
    };
    let (mut sim, projection) = ScenarioBootstrapRng::new(descriptor.seed)
        .into_fresh_staged_simulation(
            &descriptor,
            FreshScenarioPrefix::Campaign {
                network: None,
                native_rules_receipt,
                rules: &rules,
                map_data: &map,
                house_roster: &roster,
                difficulty: 1,
                mission_counter: 1,
                game_options: None,
                campaign_index: 0,
                restart_carry_over: crate::sim::campaign_carry_over::CampaignCarryOver::CLEARED,
            },
        )
        .expect("actual campaign House and current-player construction");
    assert!(
        projection.is_none(),
        "campaign has no skirmish start projection"
    );
    let dummy = SharedCellDummy::fresh();
    dummy.reconstruct_for_map_resize();
    sim.bind_shared_cell_dummy(dummy.clone());
    sim.session.install_waypoints(&map.waypoints);
    sim.initialize_trigger_definitions(
        &map,
        &teams,
        Some(audio.eva()),
        Some(audio.sounds().as_ref()),
        None,
    );
    let (mut fill_rng, main_rng) = sim.terrain_load_draws();
    let mut fill_draw = |lo, hi| fill_rng.next_range_u32_inclusive(lo, hi);
    let mut variant_draw = move || main_rng.next_u32();
    let mut cache = TileVariantSelectorCache::default();
    let mut selector = cache.begin_load(&mut variant_draw);
    let terrain_fill =
        ResolvedTerrainGrid::build_pending_authored_with_variant_selector_and_shared_dummy(
            &map,
            Some(&theater),
            Some(&assets),
            Some(&rules.terrain_rules),
            Some(rules.overlay_registry()),
            true,
            rules.general.cliff_back_impassability,
            &mut fill_draw,
            &mut selector,
            dummy,
        );
    drop(variant_draw);
    let mut roots = crate::map::resolved_terrain::scheduler_anim_roots(&rules, &[]);
    roots.extend(crate::map::actions::trigger_anim_class_roots(
        &rules,
        &map.actions,
    ));
    rules.bind_scheduler_anim_assets(&roots, &assets, theater.extension, &map.header.theater);
    let tolerant = crate::rules::effect_asset_catalog::tolerant_anim_class_roots(&rules);
    rules.bind_anim_class_assets(&tolerant, &assets, theater.extension, &map.header.theater);
    rules.populate_anim_frame_dims(&assets, theater.extension, &map.header.theater);
    rules.bind_effect_assets(&assets, theater.extension, &map.header.theater);
    rules.bind_building_buildup_assets(&assets, &map.header.theater);
    rules.bind_building_rubble_assets(&assets, theater.extension, &map.header.theater);
    rules.bind_terrain_assets(
        &assets,
        theater.extension,
        crate::rules::terrain_asset_catalog::TerrainAssetLoadPhase::Fresh,
    );
    let overlay_shps = crate::rules::effect_asset_catalog::resolved_overlay_shp_ids(
        rules.overlay_registry(),
        &assets,
        theater.extension,
        &map.header.theater,
    );
    sim.construct_native_map_tubes(&map.ini)
        .expect("authored Tubes");
    let format = map.basic.new_ini_format.unwrap_or(0);
    let cliff = rules.general.cliff_back_impassability;
    crate::sim::runtime::finalize_and_populate_staged_authored_scenario(
        &mut sim,
        &mut map,
        terrain_fill,
        &theater,
        &assets,
        &mut rules,
        &mut native_rules,
        &overlay_shps,
        format,
        true,
        cliff,
        theater.extension,
        &descriptor.theater,
        crate::map::basic::BridgeDestroyabilityMode::CampaignOrEditor,
        &descriptor,
        |_, _| {}, // FreshScenarioPrefix already constructed the authored House roster.
    )
    .expect("physical terrain, objects and their authored Tags");
    sim.intern_rule_type_ids(&rules);
    sim.resolve_type_handles(&rules);
    sim.install_team_ai_registry(&teams, &rules);
    let post = crate::sim::runtime::finalize_constructed_scenario(
        &mut sim,
        &map,
        &rules,
        &roster,
        crate::rules::rule_policy::RulePolicy::stock_campaign(),
        None,
        None,
    )
    .unwrap();
    assert!(post.navigation_published && sim.path_grid().is_some());
    if remove_home {
        assert_eq!((map.header.width, map.header.height), (65, 120));
        assert_eq!(post.opening_view_cell, Some((92, 92)));
    }
    sim.session.publish_started();
    sim.hash_state_every(std::num::NonZeroU64::new(10_000).unwrap());
    HeadlessScenario {
        source: crate::map::source::LoadedMapSource::LegacyFallback {
            label: map_name.to_owned(),
        },
        runtime: crate::sim::runtime::SimRuntime {
            simulation: sim,
            resources: std::sync::Arc::new(crate::sim::runtime::SimResources::new(rules)),
        },
        map,
    }
}

/// The common authored finalizer must publish the fallback into the same
/// waypoint table used by the opening view, trigger coordinates and saves.
#[test]
#[ignore = "physical retail ALL01 campaign and missing-Home map variant"]
fn campaign_missing_home_reaches_opening_and_waypoint_consumers() {
    let original = campaign_scene(MAP, false);
    let missing = campaign_scene(MAP, true);
    assert_eq!(original.sim().session().waypoint_cell(14), Some((100, 110)));
    let waypoint = missing.map.waypoints.get(&14).unwrap();
    assert_eq!((waypoint.rx, waypoint.ry), (92, 92));
    assert_eq!(missing.sim().session().waypoint_cell(14), Some((92, 92)));
    assert_eq!(
        &missing.sim().trigger_waypoint_ground_coord(14).unwrap()[..2],
        &[23680, 23680]
    );
    assert_eq!(
        missing.sim().rng_state(),
        original.sim().rng_state(),
        "the missing-Home fallback must not draw from any simulation RNG"
    );
    let bytes = crate::sim::snapshot::GameSnapshot::save_validated(missing.sim(), 0, 0, "home", 0);
    let loaded = crate::sim::snapshot::GameSnapshot::load(&bytes).unwrap();
    assert_eq!(loaded.sim.session().waypoint_cell(14), Some((92, 92)));
}

#[test]
#[ignore = "physical retail ALL01 campaign, authored SpySat_Boom and complete sale"]
fn stock_all01_spy_satellite_sale_reshrouds_then_reveals_waypoint() {
    let mut scene = campaign_scene(MAP, false);
    let authored = scene
        .map
        .entities
        .iter()
        .find(|entity| entity.type_id == "GASPYSAT")
        .expect("ALL01's map-placed Spy Satellite");
    assert_eq!(authored.owner, "Americans");
    assert_eq!((authored.cell_x, authored.cell_y), (85, 110));
    assert_eq!(authored.trigger_tag.as_deref(), Some(TAG));
    let runtime = &mut scene.runtime;
    let sim = &mut runtime.simulation;
    let rules = &runtime.resources.rules;
    let player = sim.session.current_house().expect("campaign Player");
    assert_eq!(sim.interner.resolve(player), "Americans");
    assert!(!sim.session.game_mode_nonzero());
    assert!(
        sim.houses[&player]
            .is_controlled_by_human(crate::rules::rule_policy::RulePolicy::stock_campaign())
    );
    assert_eq!(
        sim.session.waypoint_cell(496),
        Some((WAYPOINT.0 as i16, WAYPOINT.1 as i16))
    );
    let id = sim
        .entities()
        .iter_sorted()
        .find_map(|(id, entity)| {
            (sim.interner.resolve(entity.type_ref()) == "GASPYSAT"
                && entity.owner() == player
                && (entity.position.rx(), entity.position.ry()) == (85, 110))
                .then_some(id)
        })
        .expect("constructed authored Spy Satellite");
    let tag = sim.trigger_runtime.attachments[&TagAttachment::Object(id)];
    assert_eq!(
        sim.trigger_runtime.definitions.tag_types[sim.trigger_runtime.tag(tag).unwrap().type_index]
            .id,
        TAG
    );
    let live = sim
        .trigger_runtime
        .tag(tag)
        .unwrap()
        .triggers
        .iter()
        .copied()
        .find(|&live| {
            let trigger = sim.trigger_runtime.trigger(live).unwrap();
            sim.trigger_runtime.definitions.trigger_types[trigger.type_index].id == TRIGGER
        })
        .expect("actual SpySat_Boom live trigger");
    let trigger = sim.trigger_runtime.trigger(live).unwrap();
    assert!(trigger.enabled);
    let trigger_type = trigger.type_index;
    let definition = &sim.trigger_runtime.definitions.trigger_types[trigger_type];
    assert_eq!(definition.events.len(), 1);
    assert_eq!(definition.events[0].condition.kind, 48);
    assert_eq!(
        definition
            .actions
            .iter()
            .map(|action| action.entry.kind)
            .collect::<Vec<_>>(),
        [51, 18, 54]
    );
    assert_eq!(definition.actions[1].value, Some(496));
    assert_eq!(
        definition.actions[2].reference,
        Some(DefinitionReference::Trigger(trigger_type))
    );
    let expected_actions: Vec<_> = definition
        .actions
        .iter()
        .map(|action| (action.entry.kind, action.value.unwrap_or(0)))
        .collect();
    let object = rules.object("GASPYSAT").unwrap();
    assert_eq!((rules.type_cost(object), object.soylent), (1500, 0));
    let factors = sim.houses[&player].cost_factors();
    let slot = object.factor_slot();
    assert_eq!(
        factors.country[slot],
        crate::util::native_x87::NativeF32Bits::ONE
    );
    assert_eq!(
        factors.factory_plant[slot],
        crate::util::native_x87::NativeF32Bits::ONE
    );
    assert_eq!(rules.general.refund_percent.bits(), 0.5_f64.to_bits());
    assert_eq!(
        crate::sim::production::techno_refund(sim, rules, id),
        Some(750)
    );
    assert!(crate::sim::production::can_sell_building(sim, rules, id));

    // Supply only prior exploration. Select outside current friendly sight and
    // well beyond action18's waypoint reveal, before Map::Reveal touches cells.
    let far = sim
        .resolved_terrain()
        .unwrap()
        .cells()
        .iter()
        .find_map(|cell| {
            let distance = (i32::from(cell.rx) - i32::from(WAYPOINT.0)).abs()
                + (i32::from(cell.ry) - i32::from(WAYPOINT.1)).abs();
            (distance > 60
                && sim.map_cell_in_bounds((cell.rx as i16, cell.ry as i16))
                && !sim.fog.is_cell_visible(player, cell.rx, cell.ry))
            .then_some((cell.rx, cell.ry))
        })
        .expect("allocated cell outside friendly sight and waypoint reveal");
    sim.reveal_entire_map(Some(player), UninitContext::new(rules));
    assert!(sim.fog.is_ground_unshrouded(player, far.0, far.1));
    assert!(sim.fog.is_ground_unshrouded(player, WAYPOINT.0, WAYPOINT.1));
    sim.trigger_runtime.action_trace.clear();
    sim.trigger_runtime.dispatch_trace.clear();
    let lost_before = sim.houses[&player].stats().buildings_lost();
    sim.queue_command(CommandEnvelope::new(
        player,
        sim.session.tick(),
        Command::SellBuilding { entity_id: id },
    ));
    let mut saw_selling = false;
    let mut saw_build_down = false;
    let mut sale_credit_delta = None;
    for _ in 0..600 {
        let before = scene.sim().houses[&player].economy().credits();
        let due = scene.runtime.simulation.take_due_commands();
        scene
            .runtime
            .advance_frame_for_tooling(&due, 22)
            .expect("ordinary campaign frame");
        let sim = scene.sim();
        let Some(entity) = sim.entities().get(id) else {
            sale_credit_delta = Some(sim.houses[&player].economy().credits() - before);
            break;
        };
        saw_selling |= entity.mission.current().known() == Some(MissionType::Selling);
        saw_build_down |= entity.building_down();
    }
    let sim = scene.sim();
    assert!(
        saw_selling && saw_build_down,
        "SELL must run ordinary Selling and physical buildup-down"
    );
    assert!(
        !sim.entities().contains(id),
        "physical buildup-down must finish within 600 frames"
    );
    assert_eq!(
        sale_credit_delta,
        Some(750),
        "completion frame pays the actual human refund"
    );
    assert_eq!(
        sim.houses[&player].stats().buildings_lost(),
        lost_before,
        "selling is not a combat loss"
    );
    assert!(
        sim.trigger_runtime.dispatch_trace.contains(&(tag, 48)),
        "sale must raise the actual object Tag's event48"
    );
    assert!(
        sim.trigger_runtime
            .action_trace
            .windows(3)
            .any(|window| window == expected_actions),
        "authored actions51/18/54 must execute in order: {:?}",
        sim.trigger_runtime.action_trace
    );
    assert!(
        !sim.trigger_runtime
            .trigger(live)
            .is_some_and(|trigger| trigger.enabled),
        "SpySat_Boom disables itself before the object attachment retires"
    );
    assert!(
        !sim.fog.is_ground_unshrouded(player, far.0, far.1),
        "action51 reshrouds explored cell {far:?}"
    );
    assert!(
        sim.fog.is_ground_unshrouded(player, WAYPOINT.0, WAYPOINT.1),
        "action18 then reveals authored waypoint496"
    );
}

/// Full retail FullInit/FillInData composition, including authored terrain and
/// structures. The outside-LocalSize player Flak has no initial discovery;
/// Building440D25/440E5C therefore never admits GrandOpening445F80. Its turret
/// also blocks UpdateAnimation451145's independent ready write.
#[test]
#[ignore = "physical retail ALL02 campaign load and discovery"]
fn stock_all02_hidden_player_flak_waits_for_discovery() {
    let mut scene = campaign_scene("ALL02UMD.MAP", false);
    let player = scene.sim().session.current_house().unwrap();
    let flak_type = scene.runtime.resources.rules.object("NAFLAK").unwrap();
    assert!(flak_type.has_turret);
    assert_eq!(flak_type.sight, 5);
    let find = |scene: &HeadlessScenario, kind: &str, cell: (u16, u16)| {
        scene
            .sim()
            .entities()
            .iter_sorted()
            .find_map(|(id, entity)| {
                (entity.owner() == player
                    && scene.sim().interner.resolve(entity.type_ref()) == kind
                    && (entity.position.rx(), entity.position.ry()) == cell)
                    .then_some(id)
            })
            .expect("authored player building")
    };
    let flak = find(&scene, "NAFLAK", (159, 165));
    let barricade = find(&scene, "CABARR02", (137, 103));
    let entity = scene.sim().entities().get(flak).unwrap();
    assert!(!entity.in_playfield());
    assert!(!entity.seldom.discovery.discovered_by_current_house());
    assert!(
        !entity.building_art.actually_placed(),
        "unseen player turret must not GrandOpen"
    );
    assert_eq!(entity.building_ready_latch(), 0);
    assert_eq!(entity.mission.current().raw(), -1);
    assert_eq!(entity.mission.queued().known(), Some(MissionType::Guard));
    for _ in 0..2 {
        scene
            .runtime
            .advance_frame_for_tooling(&[], 22)
            .expect("ordinary campaign frame");
    }
    let entity = scene.sim().entities().get(flak).unwrap();
    assert!(!entity.building_art.actually_placed());
    assert_eq!(entity.building_ready_latch(), 0);
    assert_eq!(entity.mission.current().raw(), -1);
    assert_eq!(entity.mission.queued().known(), Some(MissionType::Guard));
    // A non-turret reaches the separate UpdateAnimation ready write, even
    // before discovery. Do not hold all hidden human buildings in None.
    assert_eq!(
        scene
            .sim()
            .entities()
            .get(barricade)
            .unwrap()
            .mission
            .current()
            .known(),
        Some(MissionType::Guard)
    );
    let runtime = &mut scene.runtime;
    runtime
        .simulation
        .reveal_entire_map(Some(player), UninitContext::new(&runtime.resources.rules));
    let entity = runtime.simulation.entities().get(flak).unwrap();
    assert!(entity.seldom.discovery.discovered_by_current_house());
    assert!(
        entity.building_art.actually_placed(),
        "real discovery must run the shared opening"
    );
    assert_ne!(entity.building_ready_latch(), 0);
    runtime
        .advance_frame_for_tooling(&[], 22)
        .expect("first revealed campaign frame");
    assert_eq!(
        runtime
            .simulation
            .entities()
            .get(flak)
            .unwrap()
            .mission
            .current()
            .known(),
        Some(MissionType::Guard)
    );
}

#[test]
#[ignore = "physical retail ALL01 campaign mid-join snapshot determinism soak"]
fn all01umd_mid_join_snapshot_matches_live_through_frame_5000() {
    use crate::sim::command::{
        CommandEnvelope, CrewRoleSwapAction, CrewRoleSwapRecord, MidJoinRecord,
    };
    use crate::sim::scenario_session::ScenarioGameMode;
    use crate::sim::snapshot::mid_join_snapshot::{
        MidJoinLocalIdentity, MultiplayerMidJoinSnapshot, MultiplayerMidJoinSnapshotRef,
    };
    use crate::util::save_codec;

    // Exact seed from user's ALL01UMD desync replay (replay_tick10106_1798224638.json).
    let mut scene = campaign_scene_with_seed(MAP, false, 439_939_405);
    let terrain_template = scene
        .sim()
        .resolved_terrain()
        .expect("resolved terrain")
        .clone();
    let rules = scene.runtime.resources.rules.clone();
    let terrain_speed = *scene.sim().terrain_speed_config();
    let owner = scene.sim().session().current_house().expect("player house");
    let player_name = Some(scene.sim().interner().resolve(owner).to_owned());

    // Configure online campaign crew (Host = RTS on source 0), matching live WOL campaign.
    scene.runtime.simulation.session.set_game_mode(ScenarioGameMode::Wol);
    scene.runtime.simulation.session.install_shared_house_sources(vec![0], Some(0));
    scene.runtime.simulation.session.install_network_timing(60);
    scene.runtime.simulation.session.install_network_command_timing(
        0,
        std::num::NonZeroU8::new(1).unwrap(),
        [0],
    );
    scene.runtime.simulation.install_campaign_crew(
        owner,
        &[false],
        None,
        crate::skirmish_launch::CoopOptions::default(),
    );

    let yield_record = CrewRoleSwapRecord {
        house_id: 0,
        frame: 1687,
        target_house: 0,
        action: CrewRoleSwapAction::YieldRtsToAi,
    }
    .encode()
    .expect("encode YieldRtsToAi");
    let mid_join_record = MidJoinRecord {
        source: 65,
        frame: 3505,
        target_house: 0x80,
        role: 1,
    }
    .encode()
    .expect("encode MidJoin");

    // Advance live host simulation to committed_frame = 2170 (binary_frame = 2171).
    let snap_committed_frame: u32 = 2170;
    while scene.sim().session().binary_frame() <= snap_committed_frame {
        let f = scene.sim().session().binary_frame();
        let cmds: Vec<CommandEnvelope> = if f == 1687 {
            vec![CommandEnvelope::synchronized(yield_record.clone(), f as u64)]
        } else {
            Vec::new()
        };
        scene
            .runtime
            .advance_frame_for_tooling(&cmds, 22)
            .expect("host frame before snapshot");
    }
    assert_eq!(scene.sim().session().binary_frame(), snap_committed_frame + 1);
    assert!(
        scene.sim().network_ai_operator(owner),
        "YieldRtsToAi must have activated PlayerRts AI operator before snapshot"
    );

    let snap_ref = MultiplayerMidJoinSnapshotRef::capture(scene.sim(), snap_committed_frame)
        .expect("capture mid-join snapshot");
    let bytes = save_codec::serialize(&snap_ref).expect("serialize mid-join snapshot");
    let decoded: MultiplayerMidJoinSnapshot =
        save_codec::deserialize(&bytes).expect("deserialize mid-join snapshot");
    let (restored_sim, _) = decoded
        .restore_for_mid_join(
            &rules,
            Some(terrain_template),
            terrain_speed,
            MidJoinLocalIdentity {
                local_sim_sender: 65,
                target_house_index: 0,
                fallback_followed_house: player_name,
            },
        )
        .expect("restore mid-join snapshot");

    let mut restored_rt = crate::sim::runtime::SimRuntime {
        simulation: restored_sim,
        resources: scene.runtime.resources.clone(),
    };
    assert!(
        restored_rt.simulation.session().started(),
        "mid-join snapshot restore must publish ScenarioSession.started"
    );
    assert_eq!(
        scene.sim().state_hash(),
        restored_rt.simulation.state_hash(),
        "initial restored state_hash mismatch"
    );

    let target_frame: u32 = 5000;
    while scene.sim().session().binary_frame() < target_frame {
        let f = scene.sim().session().binary_frame();
        let cmds: Vec<CommandEnvelope> = if f == 3505 {
            vec![CommandEnvelope::synchronized(mid_join_record.clone(), f as u64)]
        } else {
            Vec::new()
        };
        scene
            .runtime
            .advance_frame_for_tooling(&cmds, 22)
            .expect("host frame");
        restored_rt
            .advance_frame_for_tooling(&cmds, 22)
            .expect("restored frame");
        let h_live = scene.sim().state_hash();
        let h_rest = restored_rt.simulation.state_hash();
        if h_live != h_rest {
            let live_owners = scene.sim().state_hash_owners();
            let rest_owners = restored_rt.simulation.state_hash_owners();
            let diffs: Vec<String> = live_owners
                .iter()
                .zip(rest_owners.iter())
                .filter(|((_, a), (_, b))| a != b)
                .map(|((k, a), (_, b))| format!("{k}: live={a:#018x} rest={b:#018x}"))
                .collect();
            panic!(
                "DESYNC at binary_frame={} (after stepping frame {f}): live={h_live:#018x} rest={h_rest:#018x}\n  started: live={} rest={}\n  diffs:\n  {}",
                scene.sim().session().binary_frame(),
                scene.sim().session().started(),
                restored_rt.simulation.session().started(),
                diffs.join("\n  ")
            );
        }
    }
    println!(
        "[ALL01UMD PASS] frames {}..{} bit-identical! final state_hash={:#018x}",
        snap_committed_frame + 1,
        target_frame,
        scene.sim().state_hash()
    );
}

#[test]
#[ignore = "physical retail ALL01 4-peer 30,000-frame mid-join stability & performance soak"]
fn all01umd_4peer_30000_frame_mid_join_stability_and_perf_soak() {
    use std::time::Instant;

    use crate::net::live_commands::SequencedCheckpoint;
    use crate::net::mid_join_snapshot::{compress_raw, decode_compressed, encode_raw};
    use crate::sim::command::{
        CommandEnvelope, CrewRoleSwapAction, CrewRoleSwapRecord, FpsInput, FpsPossessRecord,
        MidJoinRecord,
    };
    use crate::sim::scenario_session::ScenarioGameMode;
    use crate::sim::snapshot::mid_join_snapshot::MidJoinLocalIdentity;
    use vera20k_relay_protocol::MAX_PEERS;

    let total_started = Instant::now();
    let mut p1 = campaign_scene_with_seed(MAP, false, 439_939_405);
    let terrain_template = p1
        .sim()
        .resolved_terrain()
        .expect("resolved terrain")
        .clone();
    let rules = p1.runtime.resources.rules.clone();
    let terrain_speed = *p1.sim().terrain_speed_config();
    let owner = p1.sim().session().current_house().expect("player house");
    let player_name = Some(p1.sim().interner().resolve(owner).to_owned());

    // Configure online campaign crew (Host = RTS on source 0).
    p1.runtime.simulation.session.set_game_mode(ScenarioGameMode::Wol);
    p1.runtime.simulation.session.install_shared_house_sources(vec![0], Some(0));
    p1.runtime.simulation.session.install_network_timing(60);
    p1.runtime.simulation.session.install_network_command_timing(
        0,
        std::num::NonZeroU8::new(1).unwrap(),
        [0],
    );
    p1.runtime.simulation.install_campaign_crew(
        owner,
        &[false],
        None,
        crate::skirmish_launch::CoopOptions::default(),
    );

    let yield_record = CrewRoleSwapRecord {
        house_id: 0,
        frame: 1687,
        target_house: 0,
        action: CrewRoleSwapAction::YieldRtsToAi,
    }
    .encode()
    .expect("encode YieldRtsToAi");

    let mk_mid_join = |source: i8, frame: u32| {
        MidJoinRecord {
            source,
            frame: frame as i32,
            target_house: 0x80,
            role: 1,
        }
        .encode()
        .expect("encode MidJoin")
    };

    let p2_snap_frame: u32 = 5_000;
    let p2_join_frame: u32 = 5_080;
    let p3_snap_frame: u32 = 12_000;
    let p3_join_frame: u32 = 12_080;
    let p4_snap_frame: u32 = 20_000;
    let p4_join_frame: u32 = 20_080;
    let target_frame: u32 = 30_000;

    let p2_join_rec = mk_mid_join(65, p2_join_frame);
    let p3_join_rec = mk_mid_join(66, p3_join_frame);
    let p4_join_rec = mk_mid_join(67, p4_join_frame);

    let mut peers: Vec<(&'static str, crate::sim::runtime::SimRuntime)> = Vec::new();
    let mut tick_us: Vec<u64> = Vec::with_capacity(target_frame as usize);
    let mut checks_passed: u64 = 0;

    let shared_resources = p1.runtime.resources.clone();
    let restore_peer = |donor_label: &str,
                        donor_sim: &crate::sim::world::Simulation,
                        committed_frame: u32,
                        local_sim_sender: i8|
     -> crate::sim::runtime::SimRuntime {
        let mut houses = [None; MAX_PEERS as usize];
        houses[0] = Some(0);
        let cp = SequencedCheckpoint {
            committed_frame,
            next_sequence: committed_frame as u64 + 1,
            houses,
            last_batch: [0; MAX_PEERS as usize],
            refused: 0,
            pace_fps: 45,
            pause_paused: false,
            pause_frame: 0,
            pause_epoch: 0,
            pause_supported_sources: 0b1,
            pause_active_sources: 0b1,
            pause_refused: false,
            latest_samples: Vec::new(),
        };
        let t0 = Instant::now();
        let raw = encode_raw(donor_sim, &cp).expect("encode_raw");
        let encode_ms = t0.elapsed().as_secs_f64() * 1e3;

        let t_comp = Instant::now();
        let compressed = compress_raw(&raw).expect("compress_raw");
        let compress_ms = t_comp.elapsed().as_secs_f64() * 1e3;

        let t1 = Instant::now();
        let pkg = decode_compressed(&compressed).expect("decode_compressed");
        let decode_ms = t1.elapsed().as_secs_f64() * 1e3;
        assert_eq!(pkg.sequenced.committed_frame, committed_frame);

        let t2 = Instant::now();
        let (restored_sim, _) = pkg
            .world
            .restore_for_mid_join(
                &rules,
                Some(terrain_template.clone()),
                terrain_speed,
                MidJoinLocalIdentity {
                    local_sim_sender,
                    target_house_index: 0,
                    fallback_followed_house: player_name.clone(),
                },
            )
            .expect("restore_for_mid_join");
        let restore_ms = t2.elapsed().as_secs_f64() * 1e3;

        let objects = donor_sim.entities().len();
        println!(
            "[SOAK SNAP @ f={committed_frame} from {donor_label} -> sender {local_sim_sender}] objects={objects} raw={}B deflate={}B ({:.1}%) encode_raw={encode_ms:.1}ms deflate={compress_ms:.1}ms decode={decode_ms:.1}ms restore={restore_ms:.1}ms",
            raw.len(),
            compressed.len(),
            (compressed.len() as f64 / raw.len().max(1) as f64) * 100.0,
        );
        assert_eq!(
            donor_sim.state_hash(),
            restored_sim.state_hash(),
            "immediate post-restore state_hash mismatch at f={committed_frame}"
        );
        assert_eq!(
            donor_sim.crew_checksum(),
            restored_sim.crew_checksum(),
            "immediate post-restore crew_checksum mismatch at f={committed_frame}"
        );
        crate::sim::runtime::SimRuntime {
            simulation: restored_sim,
            resources: shared_resources.clone(),
        }
    };

    let pick_fps_unit = |sim: &crate::sim::world::Simulation, skip: Option<u64>| -> Option<u64> {
        sim.entities()
            .iter_sorted()
            .find(|&(id, e)| {
                e.is_alive()
                    && !e.in_limbo()
                    && e.owner() == owner
                    && Some(id) != skip
                    && matches!(
                        e.category(),
                        crate::map::entities::EntityCategory::Infantry
                            | crate::map::entities::EntityCategory::Unit
                    )
            })
            .map(|(id, _)| id)
    };

    let mut p2_unit: Option<u64> = None;
    let mut p3_unit: Option<u64> = None;
    let mut tail_catchup_us_sum: u64 = 0;
    let mut tail_catchup_frames: u64 = 0;

    while p1.sim().session().binary_frame() < target_frame {
        let f = p1.sim().session().binary_frame();
        let mut cmds: Vec<CommandEnvelope> = Vec::new();
        if f == 1687 {
            cmds.push(CommandEnvelope::synchronized(yield_record.clone(), f as u64));
        }
        if f == p2_join_frame {
            cmds.push(CommandEnvelope::synchronized(p2_join_rec.clone(), f as u64));
        }
        if f == p3_join_frame {
            cmds.push(CommandEnvelope::synchronized(p3_join_rec.clone(), f as u64));
        }
        if f == p4_join_frame {
            cmds.push(CommandEnvelope::synchronized(p4_join_rec.clone(), f as u64));
        }
        // Exercise real synchronized FPS possession & movement inputs from P2 and P3 after mid-join.
        if f == p2_join_frame + 10 && p2_unit.is_none() {
            if let Some(uid) = pick_fps_unit(p1.sim(), None) {
                let rec = FpsPossessRecord {
                    house_id: 65,
                    frame: f as i32,
                    entity_id: uid,
                }
                .encode()
                .expect("encode p2 possess");
                cmds.push(CommandEnvelope::synchronized(rec, f as u64));
                p2_unit = Some(uid);
            }
        }
        if f == p3_join_frame + 10 && p3_unit.is_none() {
            if let Some(uid) = pick_fps_unit(p1.sim(), p2_unit) {
                let rec = FpsPossessRecord {
                    house_id: 66,
                    frame: f as i32,
                    entity_id: uid,
                }
                .encode()
                .expect("encode p3 possess");
                cmds.push(CommandEnvelope::synchronized(rec, f as u64));
                p3_unit = Some(uid);
            }
        }
        if let Some(uid) = p2_unit
            && f > p2_join_frame + 15
            && f < p2_join_frame + 220
            && f % 5 == 0
            && let Some(rec) = (FpsInput::Move {
                x: 0.75,
                z: 0.25,
                facing: ((f * 192) & 0xFFFF) as u16,
            })
            .encode(65, f as i32, uid)
        {
            cmds.push(CommandEnvelope::synchronized(rec, f as u64));
        }
        if let Some(uid) = p3_unit
            && f > p3_join_frame + 15
            && f < p3_join_frame + 220
            && f % 5 == 0
            && let Some(rec) = (FpsInput::Move {
                x: -0.5,
                z: 0.6,
                facing: ((f * 256) & 0xFFFF) as u16,
            })
            .encode(66, f as i32, uid)
        {
            cmds.push(CommandEnvelope::synchronized(rec, f as u64));
        }

        let t_tick = Instant::now();
        p1.runtime
            .advance_frame_for_tooling(&cmds, 22)
            .expect("p1 frame");
        let elapsed_us = t_tick.elapsed().as_micros() as u64;
        tick_us.push(elapsed_us);

        let in_tail_window = (f >= p2_snap_frame + 1 && f <= p2_join_frame)
            || (f >= p3_snap_frame + 1 && f <= p3_join_frame)
            || (f >= p4_snap_frame + 1 && f <= p4_join_frame);
        if in_tail_window {
            tail_catchup_us_sum += elapsed_us;
            tail_catchup_frames += 1;
        }

        for (label, peer_rt) in &mut peers {
            peer_rt
                .advance_frame_for_tooling(&cmds, 22)
                .unwrap_or_else(|e| panic!("{label} advance failed at f={f}: {e:#}"));
        }

        let cur_f = p1.sim().session().binary_frame();
        // Spawn P2 from P1 @ 5000, P3 from P2 @ 12000 (donor handover!), P4 from P3 @ 20000!
        if cur_f == p2_snap_frame + 1 {
            let p2_rt = restore_peer("P1(Host)", p1.sim(), p2_snap_frame, 65);
            peers.push(("P2", p2_rt));
        } else if cur_f == p3_snap_frame + 1 {
            let p3_rt = restore_peer("P2(DonorHandover)", &peers[0].1.simulation, p3_snap_frame, 66);
            peers.push(("P3", p3_rt));
        } else if cur_f == p4_snap_frame + 1 {
            let p4_rt = restore_peer("P3(ChainedDonor)", &peers[1].1.simulation, p4_snap_frame, 67);
            peers.push(("P4", p4_rt));
        }

        let hot_window = (cur_f >= p2_snap_frame && cur_f <= p2_join_frame + 120)
            || (cur_f >= p3_snap_frame && cur_f <= p3_join_frame + 120)
            || (cur_f >= p4_snap_frame && cur_f <= p4_join_frame + 120);
        if !peers.is_empty() && (hot_window || cur_f % 50 == 0 || cur_f == target_frame) {
            let h1 = p1.sim().state_hash();
            let c1 = p1.sim().crew_checksum();
            for (label, peer_rt) in &peers {
                let hp = peer_rt.simulation.state_hash();
                let cp = peer_rt.simulation.crew_checksum();
                if h1 != hp || c1 != cp {
                    let live_owners = p1.sim().state_hash_owners();
                    let peer_owners = peer_rt.simulation.state_hash_owners();
                    let diffs: Vec<String> = live_owners
                        .iter()
                        .zip(peer_owners.iter())
                        .filter(|((_, a), (_, b))| a != b)
                        .map(|((k, a), (_, b))| format!("{k}: P1={a:#018x} {label}={b:#018x}"))
                        .collect();
                    let nav_detail = match (p1.sim().zone_grid.as_ref(), peer_rt.simulation.zone_grid.as_ref()) {
                        (Some(z1), Some(z2)) => z1.debug_navigation_diff(z2),
                        _ => "zone_grid missing".to_string(),
                    };
                    let path_diff = match (p1.sim().path_grid(), peer_rt.simulation.path_grid()) {
                        (Some(pa), Some(pb)) => format!("{:?}", pa.diff_cells(pb).map(|v| v.len())),
                        _ => "path_grid missing".to_string(),
                    };
                    panic!(
                        "4-PEER DESYNC at binary_frame={cur_f} ({label}): P1={h1:#018x} {label}={hp:#018x}, crew P1={c1:?} {label}={cp:?}\n  diffs:\n  {}\n  nav_detail: {nav_detail}\n  path_diff_cells: {path_diff}",
                        diffs.join("\n  ")
                    );
                }
                checks_passed += 1;
            }
        }
        if cur_f % 5_000 == 0 {
            println!(
                "[SOAK PROGRESS] frame={cur_f}/{target_frame} active_peers={} objects={} state_hash={:#018x} crew={:?}",
                1 + peers.len(),
                p1.sim().entities().len(),
                p1.sim().state_hash(),
                p1.sim().crew_checksum(),
            );
        }
    }

    tick_us.sort_unstable();
    let n = tick_us.len();
    let sum_us: u64 = tick_us.iter().sum();
    let avg_ms = (sum_us as f64 / n as f64) / 1000.0;
    let p50_ms = tick_us[n / 2] as f64 / 1000.0;
    let p95_ms = tick_us[(n * 95) / 100] as f64 / 1000.0;
    let p99_ms = tick_us[(n * 99) / 100] as f64 / 1000.0;
    let max_ms = tick_us[n - 1] as f64 / 1000.0;
    let tail_fps = if tail_catchup_us_sum > 0 {
        (tail_catchup_frames as f64) / (tail_catchup_us_sum as f64 / 1e6)
    } else {
        0.0
    };
    println!(
        "[4-PEER 30K SOAK PASS] frames=0..{target_frame} peers=4 checks_passed={checks_passed} wall={:.2}s final_hash={:#018x}\n  [SIM PERF] avg={avg_ms:.3}ms p50={p50_ms:.3}ms p95={p95_ms:.3}ms p99={p99_ms:.3}ms max={max_ms:.3}ms (45Hz budget=22.22ms)\n  [TAIL CATCHUP] {tail_catchup_frames} frames -> {tail_fps:.0} sim-fps (80 tail frames ≈ {:.0}ms)",
        total_started.elapsed().as_secs_f64(),
        p1.sim().state_hash(),
        if tail_fps > 0.0 { 80.0 / tail_fps * 1000.0 } else { 0.0 },
    );
}
