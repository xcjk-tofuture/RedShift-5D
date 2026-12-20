//! Opt-in snapshot of the local RTS delegate playing a stock Battle map.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::headless_scenario::{SIM_TICK_MS, battle_session, load_session};
use crate::map::entities::EntityCategory;
use crate::sim::production::{self, ProductionCategory};
use crate::skirmish_launch::{AiDifficulty, LaunchCountry};

use super::{FrameEffects, TickLane};

#[test]
#[ignore = "requires RA2_DIR and runs a retail Arctic Circle match"]
fn retail_arctic_circle_delegated_ai_simulation() {
    // VERA20K_RTS_DIAGNOSTIC_FRAMES allows a shorter trace for smoke tests.
    let frames: u32 = std::env::var("VERA20K_RTS_DIAGNOSTIC_FRAMES")
        .map(|value| {
            value
                .parse()
                .expect("diagnostic frame count must be an integer")
        })
        .unwrap_or(12_000);
    assert!(frames > 0);
    let assets = PathBuf::from(std::env::var_os("RA2_DIR").expect("set RA2_DIR"));
    let map = std::env::var("VERA20K_RTS_DIAGNOSTIC_MAP")
        .unwrap_or_else(|_| "XMP32S8.MAP".to_string());
    eprintln!("=== BENCHMARK MAP: {map} (max_frames={frames}) ===");
    let session = battle_session(&map, &[(LaunchCountry::Russia, AiDifficulty::Hard)]);
    let mut scenario =
        load_session(&assets, &map, 0x1234_5678, session).expect("load map");

    let sim = &mut scenario.runtime.simulation;
    let local = sim.session().current_house().expect("local player");
    assert!(sim.set_player_rts_delegated(true));
    eprintln!(
        "{map}: local RTS mode {:?}",
        sim.active_player_rts_directive()
    );

    let rules = &scenario.runtime.resources.rules;
    eprintln!("Tech buildings: {:?}", rules.build_tech_types);
    eprintln!("Radar buildings: {:?}", rules.build_radar_types);
    eprintln!("Allied defenses: {:?}", rules.allied_base_defense_types);
    eprintln!("Soviet defenses: {:?}", rules.soviet_base_defense_types);
    eprintln!("Yuri defenses: {:?}", rules.third_base_defense_types);

    for frame in 1..=frames {
        // Headless play has no sidebar to publish factory completions.
        let visits = scenario
            .sim()
            .production
            .factories()
            .strip_visits_for_test(local);
        scenario
            .runtime
            .advance_frame(
                &[],
                SIM_TICK_MS,
                TickLane::Ordinary,
                &mut FrameEffects::default().with_production_strip(&visits),
            )
            .expect("advance diagnostic match");

        if frame != 600 && frame % 1500 != 0 && frame != frames {
            continue;
        }
        let sim = scenario.sim();
        let rules = &scenario.runtime.resources.rules;
        eprintln!("=== FRAME {frame} ===");
        for (owner, house) in sim
            .houses
            .iter()
            .filter(|(_, house)| !house.multiplay_passive())
        {
            let name = sim.interner.resolve(*owner);
            let mut buildings = BTreeMap::new();
            let mut units = BTreeMap::new();
            for entity in sim.substrate.entities.values().filter(|entity| {
                entity.owner() == *owner && sim.order_actor_admits(entity.stable_id())
            }) {
                let counts = if entity.category() == EntityCategory::Structure {
                    &mut buildings
                } else {
                    &mut units
                };
                *counts
                    .entry(sim.interner.resolve(entity.type_ref()))
                    .or_insert(0) += 1;
            }
            let factory = |category| {
                let slot = sim.production.factories().view(*owner, category)?;
                let product = slot.object?;
                Some((sim.interner.resolve(product.type_id), slot.progress))
            };
            let ready: Vec<_> = production::ready_buildings_for_owner(sim, rules, name)
                .iter()
                .map(|building| sim.interner.resolve(building.type_id))
                .collect();
            let credits = production::credits_for_owner(sim, name);
            let (power, drain) = production::power_balance_for_owner(sim, rules, name);
            eprintln!(
                "{name} local={} defeated={} credits={credits} power={power}/{drain} building={:?} defense={:?} ready={ready:?} buildings={buildings:?} units={units:?}",
                *owner == local,
                house.is_defeated(),
                factory(ProductionCategory::Building),
                factory(ProductionCategory::Defense),
            );
        }
    }
}

#[test]
#[ignore = "requires RA2_DIR and runs Allied/Iraq/Yuri delegated AI vs Hard AI matches"]
fn retail_multi_faction_delegated_ai_benchmark() {
    use crate::skirmish_launch::{
        BATTLE_MODE_ID, LaunchHumanRole, LaunchStartPosition, LaunchTeam, SkirmishAiSlot,
        SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions, SkirmishLaunchSession,
        SkirmishLocalSlot,
    };

    let frames: u32 = std::env::var("VERA20K_RTS_DIAGNOSTIC_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(24_000);
    let assets = PathBuf::from(std::env::var_os("RA2_DIR").expect("set RA2_DIR"));
    let map = std::env::var("VERA20K_RTS_DIAGNOSTIC_MAP")
        .unwrap_or_else(|_| "XMP32S8.MAP".to_string());
    eprintln!("=== BENCHMARK MAP: {map} (max_frames={frames}) ===");

    let matchups = [
        ("America_vs_NormalRussia", LaunchCountry::America, LaunchCountry::Russia, AiDifficulty::Normal),
        ("Iraq_vs_NormalAmerica", LaunchCountry::Iraq, LaunchCountry::America, AiDifficulty::Normal),
        ("Yuri_vs_NormalRussia", LaunchCountry::Yuri, LaunchCountry::Russia, AiDifficulty::Normal),
        ("America_vs_HardRussia", LaunchCountry::America, LaunchCountry::Russia, AiDifficulty::Hard),
        ("Iraq_vs_HardAmerica", LaunchCountry::Iraq, LaunchCountry::America, AiDifficulty::Hard),
        ("Yuri_vs_HardRussia", LaunchCountry::Yuri, LaunchCountry::Russia, AiDifficulty::Hard),
    ];

    let filter = std::env::var("VERA20K_RTS_DIAGNOSTIC_FILTER").ok();
    for (label, local_country, enemy_country, difficulty) in matchups {
        if let Some(ref f) = filter && !label.contains(f.as_str()) {
            continue;
        }
        let session = SkirmishLaunchSession::from_rows(
            SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
            Some(map.to_string()),
            vec![SkirmishHumanSlot {
                raw_slot_index: Some(0),
                name: "Player".to_string(),
                slot: SkirmishLocalSlot {
                    country: local_country,
                    country_random: false,
                    color_index: 0,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(0),
                },
                role: LaunchHumanRole::from_observer(false),
            }],
            0,
            vec![SkirmishAiSlot {
                raw_slot_index: 1,
                country: enemy_country,
                country_random: false,
                color_index: 1,
                color_random: false,
                start_position: LaunchStartPosition::Auto,
                team: LaunchTeam::Team(1),
                difficulty,
            }],
            SkirmishLaunchOptions::default(),
        );
        let mut scenario = load_session(&assets, &map, 0x1234_5678, session).expect("load map");
        let sim = &mut scenario.runtime.simulation;
        let local = sim.session().current_house().expect("local player");
        assert!(sim.set_player_rts_delegated(true));

        let mut max_deso = 0usize;
        let mut max_seal = 0usize;
        let mut max_tany = 0usize;
        let mut max_basic_inf = 0usize;
        let mut ended_frame = frames;
        for frame in 1..=frames {
            scenario.tick();
            if frame % 1500 == 0 || frame == frames {
                let sim = scenario.sim();
                let mut local_units: BTreeMap<String, usize> = BTreeMap::new();
                let mut local_blds: BTreeMap<String, usize> = BTreeMap::new();
                let mut enemy_units: BTreeMap<String, usize> = BTreeMap::new();
                let mut enemy_blds: BTreeMap<String, usize> = BTreeMap::new();
                for e in sim.substrate.entities.values() {
                    if !sim.order_actor_admits(e.stable_id()) {
                        continue;
                    }
                    let name = sim.interner.resolve(e.type_ref()).to_string();
                    if e.owner() == local {
                        if e.category() == EntityCategory::Structure {
                            *local_blds.entry(name).or_default() += 1;
                        } else {
                            *local_units.entry(name).or_default() += 1;
                        }
                    } else if sim
                        .houses
                        .get(&e.owner())
                        .is_some_and(|h| !h.multiplay_passive())
                    {
                        if e.category() == EntityCategory::Structure {
                            *enemy_blds.entry(name).or_default() += 1;
                        } else {
                            *enemy_units.entry(name).or_default() += 1;
                        }
                    }
                }
                max_deso = max_deso.max(local_units.get("DESO").copied().unwrap_or(0));
                max_seal = max_seal.max(
                    local_units.get("GHOST").copied().unwrap_or(0)
                        + local_units.get("SEAL").copied().unwrap_or(0),
                );
                max_tany = max_tany.max(local_units.get("TANY").copied().unwrap_or(0));
                max_basic_inf = max_basic_inf.max(
                    local_units.get("E1").copied().unwrap_or(0)
                        + local_units.get("E2").copied().unwrap_or(0)
                        + local_units.get("INIT").copied().unwrap_or(0),
                );
                let local_defeated = sim.houses[&local].is_defeated();
                let enemy_defeated = sim
                    .houses
                    .iter()
                    .filter(|&(&id, h)| id != local && !h.multiplay_passive())
                    .all(|(_, h)| h.is_defeated());
                if frame % 1500 == 0 || frame == frames || local_defeated || enemy_defeated {
                    let local_name = sim.interner.resolve(local);
                    let credits = production::credits_for_owner(sim, local_name);
                    let key_blds: BTreeMap<&str, usize> = local_blds
                        .iter()
                        .filter(|(k, _)| {
                            matches!(
                                k.as_str(),
                                "GACNST" | "NACNST" | "YACNST"
                                | "GAREFN" | "NAREFN" | "YAREFN"
                                | "GAWEAP" | "NAWEAP" | "YAWEAP"
                                | "GADEPT" | "NADEPT" | "YAGRND"
                                | "GATECH" | "NATECH" | "YATECH"
                                | "GAOREP" | "NAINDP" | "YAPSYT"
                            )
                        })
                        .map(|(k, &v)| (k.as_str(), v))
                        .collect();
                    let rts_dbg = sim.player_rts_debug_summary(local);
                    eprintln!(
                        "[{label}] F{frame} $={credits} local_def={local_defeated} enemy_def={enemy_defeated} local_blds={}({key_blds:?}) local_units={local_units:?} | enemy_blds={} enemy_units={enemy_units:?}\n    {rts_dbg}",
                        local_blds.values().sum::<usize>(),
                        enemy_blds.values().sum::<usize>(),
                    );
                }
                if local_defeated || enemy_defeated {
                    ended_frame = frame;
                    break;
                }
            }
        }
        let sim = scenario.sim();
        let local_defeated = sim.houses[&local].is_defeated();
        let enemy_defeated = sim
            .houses
            .iter()
            .filter(|&(&id, h)| id != local && !h.multiplay_passive())
            .all(|(_, h)| h.is_defeated());
        eprintln!(
            "=== SUMMARY [{label}] ended=F{ended_frame} local_defeated={local_defeated} enemy_defeated={enemy_defeated} max_basic_inf={max_basic_inf} max_deso={max_deso} max_seal={max_seal} max_tany={max_tany} ==="
        );
        assert!(max_deso <= 2, "{label}: DESO exceeded cap 2 (saw {max_deso})");
        assert!(max_seal <= 2, "{label}: SEAL exceeded cap 2 (saw {max_seal})");
        assert!(max_tany <= 1, "{label}: TANY exceeded cap 1 (saw {max_tany})");
    }
}

/// Fast virtual-army tactical combat arena (no macro buildup).
/// Tests equal-force 10v10, combined arms, outnumbered micro, 3-faction PvP
/// compositions, and fortified Hard-AI base breaches (including 30 Apoc vs Fortress).
#[test]
#[ignore = "requires RA2_DIR and runs 6 virtual-army tactical combat scenarios"]
fn retail_tactical_combat_arena() {
    use crate::rules::terrain_rules::LandType;
    use crate::sim::combat::TargetKind;
    use crate::sim::command::{Command, CommandEnvelope};
    use crate::skirmish_launch::{
        BATTLE_MODE_ID, LaunchHumanRole, LaunchStartPosition, LaunchTeam, SkirmishAiSlot,
        SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions, SkirmishLaunchSession,
        SkirmishLocalSlot,
    };

    struct ScenarioSpec {
        label: &'static str,
        local_country: LaunchCountry,
        enemy_country: LaunchCountry,
        enemy_difficulty: AiDifficulty,
        /// (type_name, count) spawned on our side
        local_units: &'static [(&'static str, usize)],
        /// (type_name, count) mobile defenders on enemy side
        enemy_units: &'static [(&'static str, usize)],
        /// (type_name, dx_from_enemy_center, dy_from_enemy_center) structures on enemy side
        enemy_blds: &'static [(&'static str, i16, i16)],
        /// true = enemy mobile units actively attack-move toward us (open field);
        /// false = enemy holds fortress perimeter and counterattacks within range.
        open_field: bool,
    }

    let scenarios = [
        ScenarioSpec {
            label: "1a_Equal_10v10_Rhino_FairStats",
            local_country: LaunchCountry::Iraq,
            enemy_country: LaunchCountry::Russia,
            enemy_difficulty: AiDifficulty::Normal,
            local_units: &[("HTNK", 10)],
            enemy_units: &[("HTNK", 10)],
            enemy_blds: &[],
            open_field: true,
        },
        ScenarioSpec {
            label: "1b_Equal_10v10_Rhino_vsHardROF",
            local_country: LaunchCountry::Iraq,
            enemy_country: LaunchCountry::Russia,
            enemy_difficulty: AiDifficulty::Hard,
            local_units: &[("HTNK", 10)],
            enemy_units: &[("HTNK", 10)],
            enemy_blds: &[],
            open_field: true,
        },
        ScenarioSpec {
            label: "2_Equal_Combined_Soviet_vs_Allied",
            local_country: LaunchCountry::Iraq,
            enemy_country: LaunchCountry::America,
            enemy_difficulty: AiDifficulty::Normal,
            local_units: &[("HTNK", 8), ("HTK", 2), ("E2", 12)],
            enemy_units: &[("MTNK", 8), ("FV", 2), ("E1", 12)],
            enemy_blds: &[],
            open_field: true,
        },
        ScenarioSpec {
            label: "3_Outnumbered_8v10_Rhino_FairStats",
            local_country: LaunchCountry::Iraq,
            enemy_country: LaunchCountry::Russia,
            enemy_difficulty: AiDifficulty::Normal,
            local_units: &[("HTNK", 8), ("E2", 6)],
            enemy_units: &[("HTNK", 10), ("E2", 6)],
            enemy_blds: &[],
            open_field: true,
        },
        ScenarioSpec {
            label: "4_Allied_PvP_vs_Soviet_HardFort",
            local_country: LaunchCountry::America,
            enemy_country: LaunchCountry::Russia,
            enemy_difficulty: AiDifficulty::Hard,
            local_units: &[("MGTK", 4), ("SREF", 8), ("MTNK", 4), ("FV", 2), ("E1", 8)],
            enemy_units: &[("HTNK", 6), ("E2", 10)],
            enemy_blds: &[
                ("TESLA", -5, -3),
                ("TESLA", -5, 3),
                ("NALASR", -6, 0),
                ("NALASR", -4, -6),
                ("NAFLAK", -3, 5),
                ("NAFLAK", -3, -5),
                ("NAPOWR", 3, -5),
                ("NAPOWR", 3, 0),
                ("NAPOWR", 3, 5),
                ("NAWEAP", 0, -3),
                ("NACNST", 0, 3),
            ],
            open_field: false,
        },
        ScenarioSpec {
            label: "5_Yuri_PvP_vs_Allied_HardFort",
            local_country: LaunchCountry::Yuri,
            enemy_country: LaunchCountry::America,
            enemy_difficulty: AiDifficulty::Hard,
            local_units: &[("YTNK", 6), ("TELE", 4), ("LTNK", 4), ("MIND", 2), ("BRUTE", 8)],
            enemy_units: &[("MTNK", 6), ("MGTK", 2), ("E1", 8)],
            enemy_blds: &[
                ("ATESLA", -5, -3),
                ("ATESLA", -5, 3),
                ("GAPILL", -6, 0),
                ("GAPILL", -4, -6),
                ("NASAM", -3, 5),
                ("NASAM", -3, -5),
                ("GAPOWR", 3, -6),
                ("GAPOWR", 3, -2),
                ("GAPOWR", 3, 2),
                ("GAPOWR", 3, 6),
                ("GAWEAP", 0, -3),
                ("GACNST", 0, 3),
            ],
            open_field: false,
        },
        ScenarioSpec {
            label: "6_30_Apoc_vs_HardAllied_Fortress",
            local_country: LaunchCountry::Iraq,
            enemy_country: LaunchCountry::America,
            enemy_difficulty: AiDifficulty::Hard,
            local_units: &[("APOC", 30)],
            enemy_units: &[("MTNK", 8), ("SREF", 4), ("MGTK", 3), ("E1", 12)],
            enemy_blds: &[
                ("ATESLA", -6, -4),
                ("ATESLA", -6, 0),
                ("ATESLA", -6, 4),
                ("ATESLA", -3, -6),
                ("GAPILL", -7, -2),
                ("GAPILL", -7, 2),
                ("NASAM", -4, 6),
                ("NASAM", -4, -6),
                ("GAPOWR", 4, -6),
                ("GAPOWR", 4, -3),
                ("GAPOWR", 4, 0),
                ("GAPOWR", 4, 3),
                ("GAPOWR", 4, 6),
                ("GAWEAP", 0, -3),
                ("GACNST", 0, 3),
            ],
            open_field: false,
        },
    ];

    let assets = PathBuf::from(std::env::var_os("RA2_DIR").expect("set RA2_DIR"));
    let map = std::env::var("VERA20K_RTS_ARENA_MAP")
        .unwrap_or_else(|_| "XMP03T4.MAP".to_string());
    let max_frames: u32 = std::env::var("VERA20K_RTS_ARENA_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600);
    let trace_scenario = std::env::var("VERA20K_RTS_ARENA_TRACE").ok();

    eprintln!("=== TACTICAL COMBAT ARENA MAP: {map} (max_frames={max_frames}) ===");

    for spec in &scenarios {
        if let Some(ref filter) = trace_scenario
            && !spec.label.contains(filter.as_str())
        {
            continue;
        }
        let mut opts = SkirmishLaunchOptions::default();
        opts.starting_credits = 0;
        opts.unit_count = 0;
        opts.bases = false;
        opts.short_game = false;
        opts.shroud = false;
        opts.fog_of_war = false;

        let session = SkirmishLaunchSession::from_rows(
            SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
            Some(map.clone()),
            vec![SkirmishHumanSlot {
                raw_slot_index: Some(0),
                name: "Player".to_string(),
                slot: SkirmishLocalSlot {
                    country: spec.local_country,
                    country_random: false,
                    color_index: 0,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(0),
                },
                role: LaunchHumanRole::from_observer(false),
            }],
            0,
            vec![SkirmishAiSlot {
                raw_slot_index: 1,
                country: spec.enemy_country,
                country_random: false,
                color_index: 1,
                color_random: false,
                start_position: LaunchStartPosition::Auto,
                team: LaunchTeam::Team(1),
                difficulty: spec.enemy_difficulty,
            }],
            opts,
        );
        let mut scenario = load_session(&assets, &map, 0x2026_1215, session).expect("load arena map");
        let rules = std::sync::Arc::clone(&scenario.runtime.resources);
        let sim = &mut scenario.runtime.simulation;
        let local = sim.session().current_house().expect("local player");
        let enemy = sim
            .houses
            .iter()
            .find(|&(&id, h)| id != local && !h.multiplay_passive())
            .map(|(&id, _)| id)
            .expect("enemy house");
        let local_name = sim.interner.resolve(local).to_string();
        let enemy_name = sim.interner.resolve(enemy).to_string();

        // Find the largest flat clear arena patch on this retail map.
        let (map_w, map_h) = (sim.session().map_width(), sim.session().map_height());
        let is_clear_flat = |sim: &super::Simulation, rx: u16, ry: u16, level: u8| -> bool {
            if !sim.map_cell_in_bounds((rx as i16, ry as i16)) {
                return false;
            }
            if sim.terrain_cell_level(rx, ry) != Some(level) {
                return false;
            }
            if let Some(grid) = sim.resolved_terrain.as_ref() {
                if let Some(cell) = grid.cell(rx, ry) {
                    if cell.land_type != LandType::Clear as u8
                        && cell.land_type != LandType::Road as u8
                    {
                        return false;
                    }
                } else {
                    return false;
                }
            }
            sim.terrain_objects
                .objects()
                .values()
                .all(|t| !t.is_live() || t.cell() != (rx, ry))
                && sim.substrate.entities.values().all(|e| {
                    !sim.order_actor_admits(e.stable_id())
                        || (e.position.rx(), e.position.ry()) != (rx, ry)
                })
        };
        let mut arena_center = (map_w / 2, map_h / 2);
        let mut best_score = 0usize;
        for cy in (20..map_h.saturating_sub(20)).step_by(4) {
            for cx in (24..map_w.saturating_sub(24)).step_by(4) {
                let Some(lvl) = sim.terrain_cell_level(cx, cy) else {
                    continue;
                };
                let mut clear = 0usize;
                for dy in -8_i16..=8 {
                    for dx in -16_i16..=16 {
                        let rx = (cx as i16 + dx) as u16;
                        let ry = (cy as i16 + dy) as u16;
                        if is_clear_flat(sim, rx, ry, lvl) {
                            clear += 1;
                        }
                    }
                }
                if clear > best_score {
                    best_score = clear;
                    arena_center = (cx, cy);
                }
            }
        }
        let local_origin = (arena_center.0.saturating_sub(11), arena_center.1);
        let enemy_origin = (arena_center.0.saturating_add(11), arena_center.1);

        // Spawn helper scanning outward spirals around a center so every unit spawns cleanly.
        let spawn_army = |sim: &mut super::Simulation,
                          owner_name: &str,
                          origin: (u16, u16),
                          facing: u8,
                          roster: &[(&str, usize)]|
         -> Vec<u64> {
            let mut ids = Vec::new();
            let mut slot_idx = 0usize;
            for &(kind, count) in roster {
                for _ in 0..count {
                    let mut placed = None;
                    for attempt in 0..160usize {
                        let idx = slot_idx + attempt;
                        let row = (idx / 6) as i16 - 2;
                        let col = (idx % 6) as i16 - 2;
                        let rx = (origin.0 as i16 + row).clamp(2, map_w as i16 - 3) as u16;
                        let ry = (origin.1 as i16 + col * 2 / 2).clamp(2, map_h as i16 - 3) as u16;
                        if let Some(id) = sim.spawn_object_with_map_overlays(
                            kind,
                            owner_name,
                            rx,
                            ry,
                            facing,
                            &rules.rules,
                        ) {
                            slot_idx = idx + 1;
                            placed = Some(id);
                            break;
                        }
                    }
                    if let Some(id) = placed {
                        ids.push(id);
                    }
                }
            }
            ids
        };

        // Spawn enemy structures first so units never overlap building footprints.
        let mut enemy_bld_spawned = 0usize;
        for &(kind, dx, dy) in spec.enemy_blds {
            let base_x = (enemy_origin.0 as i16 + dx).clamp(3, map_w as i16 - 4) as u16;
            let base_y = (enemy_origin.1 as i16 + dy).clamp(3, map_h as i16 - 4) as u16;
            let mut ok = false;
            for r in 0_i16..=4 {
                for oy in -r..=r {
                    for ox in -r..=r {
                        let rx = (base_x as i16 + ox).clamp(3, map_w as i16 - 4) as u16;
                        let ry = (base_y as i16 + oy).clamp(3, map_h as i16 - 4) as u16;
                        if sim
                            .spawn_object_with_map_overlays(
                                kind,
                                &enemy_name,
                                rx,
                                ry,
                                0,
                                &rules.rules,
                            )
                            .is_some()
                        {
                            ok = true;
                            break;
                        }
                    }
                    if ok {
                        break;
                    }
                }
                if ok {
                    break;
                }
            }
            if ok {
                enemy_bld_spawned += 1;
            }
        }
        let local_spawned = spawn_army(sim, &local_name, local_origin, 64, spec.local_units);
        let enemy_unit_origin = if spec.enemy_blds.is_empty() {
            enemy_origin
        } else {
            (enemy_origin.0.saturating_sub(3), enemy_origin.1)
        };
        let enemy_spawned = spawn_army(sim, &enemy_name, enemy_unit_origin, 192, spec.enemy_units);

        // Reveal map cleanly and enable delegated RTS AI for local player.
        sim.fog.reveal_all_for_owner(local);
        sim.fog.reveal_all_for_owner(enemy);
        assert!(sim.set_player_rts_delegated(true));

        let init_local_hp: i64 = local_spawned
            .iter()
            .filter_map(|&id| sim.substrate.entities.get(id))
            .map(|e| i64::from(e.health.current()))
            .sum();
        let init_enemy_hp: i64 = sim
            .substrate
            .entities
            .values()
            .filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id()))
            .map(|e| i64::from(e.health.current()))
            .sum();

        let mut ended_frame = max_frames;
        for frame in 1..=max_frames {
            let mut env_cmds: Vec<CommandEnvelope> = Vec::new();
            // Keep enemy virtual army actively fighting (open field: attack-move
            // toward our force; fortress: hold defense perimeter and counterattack).
            if frame == 10 || frame % 90 == 0 {
                let sim = scenario.sim();
                let tick = sim.session.tick() + 1;
                let local_positions: Vec<(u16, u16)> = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                    .map(|e| (e.position.rx(), e.position.ry()))
                    .collect();
                if !local_positions.is_empty() {
                    let avg_x = (local_positions.iter().map(|p| u64::from(p.0)).sum::<u64>()
                        / local_positions.len() as u64) as u16;
                    let avg_y = (local_positions.iter().map(|p| u64::from(p.1)).sum::<u64>()
                        / local_positions.len() as u64) as u16;
                    for e in sim.substrate.entities.values() {
                        if e.owner() != enemy
                            || !sim.order_actor_admits(e.stable_id())
                            || e.category() == EntityCategory::Structure
                        {
                            continue;
                        }
                        if spec.open_field {
                            env_cmds.push(CommandEnvelope::new(
                                enemy,
                                tick,
                                Command::AttackMove {
                                    entity_id: e.stable_id(),
                                    target: None,
                                    destination: Some(TargetKind::Cell(avg_x, avg_y)),
                                },
                            ));
                        } else {
                            let near_local = local_positions.iter().any(|&(lx, ly)| {
                                (i32::from(lx) - i32::from(enemy_origin.0))
                                    .abs()
                                    .max((i32::from(ly) - i32::from(enemy_origin.1)).abs())
                                    <= 16
                            });
                            if near_local {
                                env_cmds.push(CommandEnvelope::new(
                                    enemy,
                                    tick,
                                    Command::AttackMove {
                                        entity_id: e.stable_id(),
                                        target: None,
                                        destination: Some(TargetKind::Cell(avg_x, avg_y)),
                                    },
                                ));
                            } else if frame == 10 {
                                env_cmds.push(CommandEnvelope::new(
                                    enemy,
                                    tick,
                                    Command::Guard {
                                        entity_id: e.stable_id(),
                                        target: Some(TargetKind::Cell(
                                            enemy_unit_origin.0,
                                            enemy_unit_origin.1,
                                        )),
                                    },
                                ));
                            }
                        }
                    }
                }
            }

            scenario
                .runtime
                .advance_frame(
                    &env_cmds,
                    SIM_TICK_MS,
                    TickLane::Ordinary,
                    &mut FrameEffects::default(),
                )
                .expect("advance arena frame");

            if frame % 30 == 0 || frame == max_frames {
                let sim = scenario.sim();
                if trace_scenario.is_some() && frame <= 360 {
                    let l_house = &sim.houses[&local];
                    let e_house = &sim.houses[&enemy];
                    if frame == 30 {
                        eprintln!(
                            "  [HOUSE BIAS] local(diff={:?}, fp={:.2}, rof={:.2}) vs enemy(diff={:?}, fp={:.2}, rof={:.2})",
                            l_house.difficulty(),
                            f64::from_bits(l_house.firepower_bias().bits()),
                            f64::from_bits(l_house.rof_bias().bits()),
                            e_house.difficulty(),
                            f64::from_bits(e_house.firepower_bias().bits()),
                            f64::from_bits(e_house.rof_bias().bits()),
                        );
                    }
                    let l_snap: Vec<String> = sim
                        .substrate
                        .entities
                        .values()
                        .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                        .map(|e| {
                            format!(
                                "#{}({},{})hp={}m={:?}t={:?}cd={}",
                                e.stable_id(),
                                e.position.rx(),
                                e.position.ry(),
                                e.health.current(),
                                e.mission.effective().known(),
                                e.attack_target.target(),
                                e.seldom.rearm_timer.remaining(sim.session.tick() as i32)
                            )
                        })
                        .collect();
                    let e_snap: Vec<String> = sim
                        .substrate
                        .entities
                        .values()
                        .filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id()))
                        .map(|e| {
                            format!(
                                "#{}({},{})hp={}t={:?}",
                                e.stable_id(),
                                e.position.rx(),
                                e.position.ry(),
                                e.health.current(),
                                e.attack_target.target(),
                            )
                        })
                        .collect();
                    eprintln!("  F{frame} LOCAL({}): {}", l_snap.len(), l_snap.join(" "));
                    eprintln!("  F{frame} ENEMY({}): {}", e_snap.len(), e_snap.join(" "));
                }
                let local_alive = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                    .count();
                let enemy_alive = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id()))
                    .count();
                if local_alive == 0 || enemy_alive == 0 {
                    ended_frame = frame;
                    break;
                }
            }
        }

        let sim = scenario.sim();
        let mut local_rem: BTreeMap<String, usize> = BTreeMap::new();
        let mut local_rem_hp = 0_i64;
        let mut enemy_rem_units: BTreeMap<String, usize> = BTreeMap::new();
        let mut enemy_rem_blds: BTreeMap<String, usize> = BTreeMap::new();
        let mut enemy_rem_hp = 0_i64;
        for e in sim.substrate.entities.values() {
            if !sim.order_actor_admits(e.stable_id()) {
                continue;
            }
            let name = sim.interner.resolve(e.type_ref()).to_string();
            if e.owner() == local {
                *local_rem.entry(name).or_default() += 1;
                local_rem_hp += i64::from(e.health.current());
            } else if e.owner() == enemy {
                if e.category() == EntityCategory::Structure {
                    *enemy_rem_blds.entry(name).or_default() += 1;
                } else {
                    *enemy_rem_units.entry(name).or_default() += 1;
                }
                enemy_rem_hp += i64::from(e.health.current());
            }
        }
        let local_surv_pct = (local_rem_hp * 100) / init_local_hp.max(1);
        let enemy_dmg_pct = ((init_enemy_hp - enemy_rem_hp) * 100) / init_enemy_hp.max(1);
        let outcome = if enemy_rem_units.is_empty() && enemy_rem_blds.is_empty() {
            "WIN"
        } else if local_rem.is_empty() {
            "LOSS"
        } else if enemy_dmg_pct > (100 - local_surv_pct) {
            "DRAW(ADV)"
        } else {
            "DRAW(DIS)"
        };
        eprintln!(
            "[ARENA {:<36}] {outcome:<9} F{ended_frame:<4} | local={}/{} ({local_surv_pct:>3}% HP) {local_rem:?} | enemy_dmg={enemy_dmg_pct:>3}% rem_u={}/{} {enemy_rem_units:?} rem_b={}/{} {enemy_rem_blds:?}",
            spec.label,
            local_rem.values().sum::<usize>(),
            local_spawned.len(),
            enemy_rem_units.values().sum::<usize>(),
            enemy_spawned.len(),
            enemy_rem_blds.values().sum::<usize>(),
            enemy_bld_spawned,
        );
    }
}

/// Randomized composition & outnumbered adaptability arena (no overfitting):
/// - Mode A (4 matches): random mixed roster, exact 1:1 mirror (Normal stats)
/// - Mode B (4 matches): SAME random mixed roster, enemy has +30% MORE units!
/// - Mode C (4 matches): random cross-faction asymmetric rosters, enemy has +20% MORE units!
#[test]
#[ignore = "requires RA2_DIR and runs 12 randomized army composition battles"]
fn retail_random_composition_arena() {
    use crate::rules::terrain_rules::LandType;
    use crate::sim::combat::TargetKind;
    use crate::sim::command::{Command, CommandEnvelope};
    use crate::skirmish_launch::{
        BATTLE_MODE_ID, LaunchHumanRole, LaunchStartPosition, LaunchTeam, SkirmishAiSlot,
        SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions, SkirmishLaunchSession,
        SkirmishLocalSlot,
    };

    // Deterministic Xorshift64 so before/after runs use the EXACT same random compositions.
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
            lo + (self.next_u64() as usize % (hi_inclusive - lo + 1))
        }
    }

    // Combat unit pools per faction: (unit_id, cost_weight)
    const ALLIED_POOL: &[(&str, usize)] = &[
        ("E1", 200),
        ("GGI", 400),
        ("ADOG", 200),
        ("MTNK", 700),
        ("FV", 600),
        ("MGTK", 1000),
        ("SREF", 1200),
        ("ROBO", 600),
        ("GHOST", 1000),
    ];
    const SOVIET_POOL: &[(&str, usize)] = &[
        ("E2", 100),
        ("FLAKT", 300),
        ("DOG", 200),
        ("SHK", 500),
        ("DESO", 600),
        ("HTNK", 900),
        ("HTK", 500),
        ("DRON", 500),
        ("TTNK", 1200),
        ("V3", 800),
        ("APOC", 1750),
    ];
    const YURI_POOL: &[(&str, usize)] = &[
        ("INIT", 150),
        ("BRUTE", 500),
        ("VIRUS", 700),
        ("YURI", 800),
        ("LTNK", 700),
        ("YTNK", 600),
        ("TELE", 1000),
        ("MIND", 1750),
    ];

    fn faction_pool(c: LaunchCountry) -> &'static [(&'static str, usize)] {
        match c {
            LaunchCountry::America => ALLIED_POOL,
            LaunchCountry::Iraq | LaunchCountry::Russia => SOVIET_POOL,
            LaunchCountry::Yuri => YURI_POOL,
            _ => ALLIED_POOL,
        }
    }

    fn gen_random_roster(
        rng: &mut Rng,
        country: LaunchCountry,
        budget: usize,
    ) -> Vec<(&'static str, usize)> {
        let pool = faction_pool(country);
        // Pick 3 to 5 distinct unit types from this faction's pool, ensuring at
        // least 1 armored vehicle so battles aren't dog-only memes.
        let mut chosen: Vec<(&'static str, usize)> = Vec::new();
        let vehicle_candidates: Vec<_> = pool
            .iter()
            .copied()
            .filter(|&(name, _)| {
                matches!(
                    name,
                    "MTNK" | "FV" | "MGTK" | "SREF" | "ROBO"
                    | "HTNK" | "HTK" | "TTNK" | "APOC"
                    | "LTNK" | "YTNK" | "TELE" | "MIND"
                )
            })
            .collect();
        chosen.push(vehicle_candidates[rng.range(0, vehicle_candidates.len() - 1)]);
        let k = rng.range(3, 5);
        while chosen.len() < k {
            let cand = pool[rng.range(0, pool.len() - 1)];
            if !chosen.iter().any(|&(n, _)| n == cand.0) {
                chosen.push(cand);
            }
        }
        let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut spent = 0usize;
        let mut total_units = 0usize;
        // Guarantee at least 1 of each chosen type, then fill up to budget/cap.
        for &(name, cost) in &chosen {
            *counts.entry(name).or_default() += 1;
            spent += cost;
            total_units += 1;
        }
        while spent + 300 <= budget && total_units < 22 {
            let &(name, cost) = &chosen[rng.range(0, chosen.len() - 1)];
            if spent + cost <= budget + 300 {
                *counts.entry(name).or_default() += 1;
                spent += cost;
                total_units += 1;
            } else {
                break;
            }
        }
        counts.into_iter().collect()
    }

    fn scale_roster(
        roster: &[(&'static str, usize)],
        num: usize,
        den: usize,
    ) -> Vec<(&'static str, usize)> {
        roster
            .iter()
            .map(|&(name, count)| {
                let scaled = ((count * num) + (den - 1)) / den;
                (name, scaled.max(count + 1))
            })
            .collect()
    }

    let base_seed: u64 = std::env::var("VERA20K_RTS_RAND_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0xCAFE_BABE_2026);
    let mut rng = Rng(base_seed);
    let factions = [LaunchCountry::America, LaunchCountry::Iraq, LaunchCountry::Yuri];
    let assets = PathBuf::from(std::env::var_os("RA2_DIR").expect("set RA2_DIR"));
    let map = std::env::var("VERA20K_RTS_ARENA_MAP")
        .unwrap_or_else(|_| "XMP03T4.MAP".to_string());
    let max_frames: u32 = 3000;

    struct RandMatch {
        mode: &'static str,
        label: String,
        local_country: LaunchCountry,
        enemy_country: LaunchCountry,
        local_roster: Vec<(&'static str, usize)>,
        enemy_roster: Vec<(&'static str, usize)>,
    }

    let mut matches = Vec::new();
    // Mode A: 4 equal random mirrors across factions
    for i in 0..4 {
        let f = factions[i % 3];
        let roster = gen_random_roster(&mut rng, f, 10_000);
        matches.push(RandMatch {
            mode: "A_Mirror1v1",
            label: format!("A{}_{:?}_Mirror", i + 1, f),
            local_country: f,
            enemy_country: f,
            local_roster: roster.clone(),
            enemy_roster: roster,
        });
    }
    // Mode B: 4 SAME-composition outnumbered battles (enemy has +30% MORE units!)
    for i in 0..4 {
        let f = factions[(i + 1) % 3];
        let roster = gen_random_roster(&mut rng, f, 9_500);
        let bigger = scale_roster(&roster, 13, 10);
        matches.push(RandMatch {
            mode: "B_SameButEnemy+30%",
            label: format!("B{}_{:?}_Outnum", i + 1, f),
            local_country: f,
            enemy_country: f,
            local_roster: roster,
            enemy_roster: bigger,
        });
    }
    // Mode C: 4 cross-faction asymmetric random battles (enemy has +20% MORE budget!)
    for i in 0..4 {
        let lf = factions[i % 3];
        let ef = factions[(i + 1 + (i / 3)) % 3];
        let local_roster = gen_random_roster(&mut rng, lf, 10_000);
        let enemy_roster = gen_random_roster(&mut rng, ef, 12_000);
        matches.push(RandMatch {
            mode: "C_CrossFaction+20%",
            label: format!("C{}_{:?}_vs_{:?}", i + 1, lf, ef),
            local_country: lf,
            enemy_country: ef,
            local_roster,
            enemy_roster,
        });
    }

    eprintln!("=== RANDOM COMPOSITION ADAPTABILITY ARENA (seed=0x{base_seed:X}, map={map}) ===");
    let mut mode_stats: BTreeMap<&'static str, (usize, usize, usize)> = BTreeMap::new();

    for m in &matches {
        let mut opts = SkirmishLaunchOptions::default();
        opts.starting_credits = 0;
        opts.unit_count = 0;
        opts.bases = false;
        opts.short_game = false;
        opts.shroud = false;
        opts.fog_of_war = false;

        let session = SkirmishLaunchSession::from_rows(
            SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
            Some(map.clone()),
            vec![SkirmishHumanSlot {
                raw_slot_index: Some(0),
                name: "Player".to_string(),
                slot: SkirmishLocalSlot {
                    country: m.local_country,
                    country_random: false,
                    color_index: 0,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(0),
                },
                role: LaunchHumanRole::from_observer(false),
            }],
            0,
            vec![SkirmishAiSlot {
                raw_slot_index: 1,
                country: m.enemy_country,
                country_random: false,
                color_index: 1,
                color_random: false,
                start_position: LaunchStartPosition::Auto,
                team: LaunchTeam::Team(1),
                difficulty: AiDifficulty::Normal,
            }],
            opts,
        );
        let mut scenario =
            load_session(&assets, &map, 0x2026_1215, session).expect("load rand arena map");
        let rules = std::sync::Arc::clone(&scenario.runtime.resources);
        let sim = &mut scenario.runtime.simulation;
        let local = sim.session().current_house().expect("local player");
        let enemy = sim
            .houses
            .iter()
            .find(|&(&id, h)| id != local && !h.multiplay_passive())
            .map(|(&id, _)| id)
            .expect("enemy house");
        let local_name = sim.interner.resolve(local).to_string();
        let enemy_name = sim.interner.resolve(enemy).to_string();

        let (map_w, map_h) = (sim.session().map_width(), sim.session().map_height());
        let is_clear_flat = |sim: &super::Simulation, rx: u16, ry: u16, level: u8| -> bool {
            if !sim.map_cell_in_bounds((rx as i16, ry as i16)) {
                return false;
            }
            if sim.terrain_cell_level(rx, ry) != Some(level) {
                return false;
            }
            if let Some(grid) = sim.resolved_terrain.as_ref() {
                if let Some(cell) = grid.cell(rx, ry) {
                    if cell.land_type != LandType::Clear as u8
                        && cell.land_type != LandType::Road as u8
                    {
                        return false;
                    }
                } else {
                    return false;
                }
            }
            sim.terrain_objects
                .objects()
                .values()
                .all(|t| !t.is_live() || t.cell() != (rx, ry))
                && sim.substrate.entities.values().all(|e| {
                    !sim.order_actor_admits(e.stable_id())
                        || (e.position.rx(), e.position.ry()) != (rx, ry)
                })
        };
        let mut arena_center = (map_w / 2, map_h / 2);
        let mut best_score = 0usize;
        for cy in (20..map_h.saturating_sub(20)).step_by(4) {
            for cx in (24..map_w.saturating_sub(24)).step_by(4) {
                let Some(lvl) = sim.terrain_cell_level(cx, cy) else {
                    continue;
                };
                let mut clear = 0usize;
                for dy in -8_i16..=8 {
                    for dx in -16_i16..=16 {
                        let rx = (cx as i16 + dx) as u16;
                        let ry = (cy as i16 + dy) as u16;
                        if is_clear_flat(sim, rx, ry, lvl) {
                            clear += 1;
                        }
                    }
                }
                if clear > best_score {
                    best_score = clear;
                    arena_center = (cx, cy);
                }
            }
        }
        let local_origin = (arena_center.0.saturating_sub(11), arena_center.1);
        let enemy_origin = (arena_center.0.saturating_add(11), arena_center.1);

        let spawn_army = |sim: &mut super::Simulation,
                          owner_name: &str,
                          origin: (u16, u16),
                          facing: u8,
                          roster: &[(&str, usize)]|
         -> Vec<u64> {
            let mut ids = Vec::new();
            let mut slot_idx = 0usize;
            for &(kind, count) in roster {
                for _ in 0..count {
                    for attempt in 0..200usize {
                        let idx = slot_idx + attempt;
                        let row = (idx / 6) as i16 - 2;
                        let col = (idx % 6) as i16 - 2;
                        let rx = (origin.0 as i16 + row).clamp(2, map_w as i16 - 3) as u16;
                        let ry = (origin.1 as i16 + col).clamp(2, map_h as i16 - 3) as u16;
                        if let Some(id) = sim.spawn_object_with_map_overlays(
                            kind,
                            owner_name,
                            rx,
                            ry,
                            facing,
                            &rules.rules,
                        ) {
                            slot_idx = idx + 1;
                            ids.push(id);
                            break;
                        }
                    }
                }
            }
            ids
        };

        let local_spawned = spawn_army(sim, &local_name, local_origin, 64, &m.local_roster);
        let enemy_spawned = spawn_army(sim, &enemy_name, enemy_origin, 192, &m.enemy_roster);
        sim.fog.reveal_all_for_owner(local);
        sim.fog.reveal_all_for_owner(enemy);
        assert!(sim.set_player_rts_delegated(true));

        let init_local_hp: i64 = local_spawned
            .iter()
            .filter_map(|&id| sim.substrate.entities.get(id))
            .map(|e| i64::from(e.health.current()))
            .sum();
        let init_enemy_hp: i64 = enemy_spawned
            .iter()
            .filter_map(|&id| sim.substrate.entities.get(id))
            .map(|e| i64::from(e.health.current()))
            .sum();

        let mut ended_frame = max_frames;
        for frame in 1..=max_frames {
            let mut env_cmds: Vec<CommandEnvelope> = Vec::new();
            if frame == 10 || frame % 90 == 0 {
                let sim = scenario.sim();
                let tick = sim.session.tick() + 1;
                let local_positions: Vec<(u16, u16)> = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                    .map(|e| (e.position.rx(), e.position.ry()))
                    .collect();
                if !local_positions.is_empty() {
                    let avg_x = (local_positions.iter().map(|p| u64::from(p.0)).sum::<u64>()
                        / local_positions.len() as u64) as u16;
                    let avg_y = (local_positions.iter().map(|p| u64::from(p.1)).sum::<u64>()
                        / local_positions.len() as u64) as u16;
                    for e in sim.substrate.entities.values() {
                        if e.owner() == enemy
                            && sim.order_actor_admits(e.stable_id())
                            && e.category() != EntityCategory::Structure
                        {
                            env_cmds.push(CommandEnvelope::new(
                                enemy,
                                tick,
                                Command::AttackMove {
                                    entity_id: e.stable_id(),
                                    target: None,
                                    destination: Some(TargetKind::Cell(avg_x, avg_y)),
                                },
                            ));
                        }
                    }
                }
            }
            scenario
                .runtime
                .advance_frame(
                    &env_cmds,
                    SIM_TICK_MS,
                    TickLane::Ordinary,
                    &mut FrameEffects::default(),
                )
                .expect("advance rand arena frame");

            if frame % 30 == 0 || frame == max_frames {
                let sim = scenario.sim();
                let local_alive = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                    .count();
                let enemy_alive = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id()))
                    .count();
                if local_alive == 0 || enemy_alive == 0 {
                    ended_frame = frame;
                    break;
                }
            }
        }

        let sim = scenario.sim();
        let mut local_rem: BTreeMap<String, usize> = BTreeMap::new();
        let mut local_rem_hp = 0_i64;
        let mut enemy_rem: BTreeMap<String, usize> = BTreeMap::new();
        let mut enemy_rem_hp = 0_i64;
        for e in sim.substrate.entities.values() {
            if !sim.order_actor_admits(e.stable_id()) {
                continue;
            }
            let name = sim.interner.resolve(e.type_ref()).to_string();
            if e.owner() == local {
                *local_rem.entry(name).or_default() += 1;
                local_rem_hp += i64::from(e.health.current());
            } else if e.owner() == enemy {
                *enemy_rem.entry(name).or_default() += 1;
                enemy_rem_hp += i64::from(e.health.current());
            }
        }
        let local_surv_pct = (local_rem_hp * 100) / init_local_hp.max(1);
        let enemy_dmg_pct = ((init_enemy_hp - enemy_rem_hp) * 100) / init_enemy_hp.max(1);
        let outcome = if enemy_rem.is_empty() {
            mode_stats.entry(m.mode).or_default().0 += 1;
            "WIN"
        } else if local_rem.is_empty() {
            mode_stats.entry(m.mode).or_default().2 += 1;
            "LOSS"
        } else {
            mode_stats.entry(m.mode).or_default().1 += 1;
            if enemy_dmg_pct >= (100 - local_surv_pct) {
                "DRAW(ADV)"
            } else {
                "DRAW(DIS)"
            }
        };
        eprintln!(
            "[RAND {:<22}] {outcome:<9} F{ended_frame:<4} | us({:>2}): {:?} -> rem={} ({local_surv_pct:>3}%HP) | enemy({:>2}): {:?} -> rem={} (dmg={enemy_dmg_pct:>3}%) {enemy_rem:?}",
            m.label,
            local_spawned.len(),
            m.local_roster,
            local_rem.values().sum::<usize>(),
            enemy_spawned.len(),
            m.enemy_roster,
            enemy_rem.values().sum::<usize>(),
        );
    }

    eprintln!("=== RANDOM ARENA SUMMARY (W/D/L) ===");
    for (mode, (w, d, l)) in &mode_stats {
        eprintln!("  {mode:<20}: {w}W / {d}D / {l}L");
    }
}

/// Combined-arms assault vs full 5-layer mixed fortified bases:
/// Defense Turrets + Garrisoned Civilian Buildings + Infantry + Vehicles + Air!
#[test]
#[ignore = "requires RA2_DIR and runs 4 combined-arms vs mixed-fortress breach battles"]
fn retail_mixed_fortress_breach_arena() {
    use crate::rules::terrain_rules::LandType;
    use crate::sim::combat::TargetKind;
    use crate::sim::command::{Command, CommandEnvelope};
    use crate::skirmish_launch::{
        BATTLE_MODE_ID, LaunchHumanRole, LaunchStartPosition, LaunchTeam, SkirmishAiSlot,
        SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions, SkirmishLaunchSession,
        SkirmishLocalSlot,
    };

    struct FortressSpec {
        label: &'static str,
        local_country: LaunchCountry,
        enemy_country: LaunchCountry,
        /// Our combined-arms assault force (armor + infantry + AA + siege + air)
        local_units: &'static [(&'static str, usize)],
        /// Enemy mobile defenders (vehicles + infantry + air)
        enemy_units: &'static [(&'static str, usize)],
        /// Enemy structures: (type_name, dx, dy)
        enemy_blds: &'static [(&'static str, i16, i16)],
        /// Civilian garrisonable buildings spawned ahead of enemy base and occupied
        /// by enemy infantry: (bld_type, occupant_type, occupant_count, dx, dy)
        garrison_posts: &'static [(&'static str, &'static str, usize, i16, i16)],
    }

    let specs = [
        FortressSpec {
            label: "F1_Allied_Combined_vs_Soviet_5LayerBase",
            local_country: LaunchCountry::America,
            enemy_country: LaunchCountry::Russia,
            local_units: &[
                ("MGTK", 4),
                ("SREF", 6),
                ("MTNK", 4),
                ("FV", 4),
                ("GGI", 4),
                ("E1", 6),
                ("JUMPJET", 4),
            ],
            enemy_units: &[
                ("HTNK", 5),
                ("APOC", 2),
                ("HTK", 2),
                ("E2", 8),
                ("FLAKT", 3),
                ("ZEP", 2),
                ("SCHP", 2),
            ],
            enemy_blds: &[
                ("TESLA", -5, -3),
                ("TESLA", -5, 3),
                ("NALASR", -6, 0),
                ("NALASR", -4, -6),
                ("NAFLAK", -3, 5),
                ("NAFLAK", -3, -5),
                ("NAPOWR", 4, -6),
                ("NAPOWR", 4, -2),
                ("NAPOWR", 4, 2),
                ("NAPOWR", 4, 6),
                ("NAWEAP", 0, -3),
                ("NACNST", 0, 3),
            ],
            garrison_posts: &[
                ("CABHUT", "E2", 4, -9, -3),
                ("CABHUT", "E2", 4, -9, 3),
            ],
        },
        FortressSpec {
            label: "F2_Soviet_Combined_vs_Allied_5LayerBase",
            local_country: LaunchCountry::Iraq,
            enemy_country: LaunchCountry::America,
            local_units: &[
                ("APOC", 6),
                ("HTNK", 6),
                ("HTK", 4),
                ("V3", 3),
                ("FLAKT", 6),
                ("E2", 8),
                ("SCHP", 2),
            ],
            enemy_units: &[
                ("MTNK", 5),
                ("SREF", 3),
                ("MGTK", 2),
                ("FV", 2),
                ("E1", 6),
                ("GGI", 4),
                ("JUMPJET", 4),
            ],
            enemy_blds: &[
                ("ATESLA", -5, -4),
                ("ATESLA", -5, 0),
                ("ATESLA", -5, 4),
                ("GAPILL", -6, -2),
                ("GAPILL", -6, 2),
                ("NASAM", -3, 6),
                ("NASAM", -3, -6),
                ("GAPOWR", 4, -6),
                ("GAPOWR", 4, -3),
                ("GAPOWR", 4, 0),
                ("GAPOWR", 4, 3),
                ("GAPOWR", 4, 6),
                ("GAWEAP", 0, -3),
                ("GACNST", 0, 3),
            ],
            garrison_posts: &[
                ("CABHUT", "E1", 4, -9, -3),
                ("CABHUT", "E1", 4, -9, 3),
            ],
        },
        FortressSpec {
            label: "F3_Yuri_Combined_vs_Allied_5LayerBase",
            local_country: LaunchCountry::Yuri,
            enemy_country: LaunchCountry::America,
            local_units: &[
                ("YTNK", 8),
                ("TELE", 4),
                ("LTNK", 4),
                ("MIND", 2),
                ("BRUTE", 6),
                ("DISK", 2),
            ],
            enemy_units: &[
                ("MTNK", 5),
                ("SREF", 2),
                ("MGTK", 2),
                ("ROBO", 2),
                ("E1", 6),
                ("GGI", 4),
                ("JUMPJET", 4),
            ],
            enemy_blds: &[
                ("ATESLA", -5, -3),
                ("ATESLA", -5, 3),
                ("GAPILL", -6, 0),
                ("GAPILL", -4, -6),
                ("NASAM", -3, 5),
                ("NASAM", -3, -5),
                ("GAPOWR", 4, -6),
                ("GAPOWR", 4, -3),
                ("GAPOWR", 4, 0),
                ("GAPOWR", 4, 3),
                ("GAPOWR", 4, 6),
                ("GAWEAP", 0, -3),
                ("GACNST", 0, 3),
            ],
            garrison_posts: &[
                ("CABHUT", "E1", 4, -9, -3),
                ("CABHUT", "E1", 4, -9, 3),
            ],
        },
        FortressSpec {
            label: "F4_AlliedAntiYuri_vs_Yuri_5LayerBase",
            local_country: LaunchCountry::America,
            enemy_country: LaunchCountry::Yuri,
            local_units: &[
                ("ROBO", 6),
                ("SREF", 6),
                ("MGTK", 4),
                ("FV", 4),
                ("GGI", 4),
                ("JUMPJET", 4),
            ],
            enemy_units: &[
                ("LTNK", 4),
                ("YTNK", 4),
                ("TELE", 2),
                ("MIND", 2),
                ("INIT", 6),
                ("BRUTE", 4),
                ("DISK", 2),
            ],
            enemy_blds: &[
                ("YAPSYT", -5, -3),
                ("YAPSYT", -5, 3),
                ("YAGGUN", -6, 0),
                ("YAGGUN", -4, -6),
                ("YAGGUN", -3, 5),
                ("YAPOWR", 4, -5),
                ("YAPOWR", 4, 0),
                ("YAPOWR", 4, 5),
                ("YAWEAP", 0, -3),
                ("YACNST", 0, 3),
            ],
            garrison_posts: &[
                ("CABHUT", "INIT", 4, -9, -3),
                ("CABHUT", "INIT", 4, -9, 3),
            ],
        },
    ];

    let assets = PathBuf::from(std::env::var_os("RA2_DIR").expect("set RA2_DIR"));
    let map = std::env::var("VERA20K_RTS_ARENA_MAP")
        .unwrap_or_else(|_| "XMP03T4.MAP".to_string());
    let max_frames: u32 = 4200;
    eprintln!("=== MIXED 5-LAYER FORTRESS BREACH ARENA (map={map}, max_frames={max_frames}) ===");

    for spec in &specs {
        let mut opts = SkirmishLaunchOptions::default();
        opts.starting_credits = 0;
        opts.unit_count = 0;
        opts.bases = false;
        opts.short_game = false;
        opts.shroud = false;
        opts.fog_of_war = false;

        let session = SkirmishLaunchSession::from_rows(
            SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
            Some(map.clone()),
            vec![SkirmishHumanSlot {
                raw_slot_index: Some(0),
                name: "Player".to_string(),
                slot: SkirmishLocalSlot {
                    country: spec.local_country,
                    country_random: false,
                    color_index: 0,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(0),
                },
                role: LaunchHumanRole::from_observer(false),
            }],
            0,
            vec![SkirmishAiSlot {
                raw_slot_index: 1,
                country: spec.enemy_country,
                country_random: false,
                color_index: 1,
                color_random: false,
                start_position: LaunchStartPosition::Auto,
                team: LaunchTeam::Team(1),
                difficulty: AiDifficulty::Hard,
            }],
            opts,
        );
        let mut scenario =
            load_session(&assets, &map, 0x2026_1215, session).expect("load fortress map");
        let rules = std::sync::Arc::clone(&scenario.runtime.resources);
        let sim = &mut scenario.runtime.simulation;
        let local = sim.session().current_house().expect("local player");
        let enemy = sim
            .houses
            .iter()
            .find(|&(&id, h)| id != local && !h.multiplay_passive())
            .map(|(&id, _)| id)
            .expect("enemy house");
        let local_name = sim.interner.resolve(local).to_string();
        let enemy_name = sim.interner.resolve(enemy).to_string();

        let (map_w, map_h) = (sim.session().map_width(), sim.session().map_height());
        let is_clear_flat = |sim: &super::Simulation, rx: u16, ry: u16, level: u8| -> bool {
            if !sim.map_cell_in_bounds((rx as i16, ry as i16)) {
                return false;
            }
            if sim.terrain_cell_level(rx, ry) != Some(level) {
                return false;
            }
            if let Some(grid) = sim.resolved_terrain.as_ref() {
                if let Some(cell) = grid.cell(rx, ry) {
                    if cell.land_type != LandType::Clear as u8
                        && cell.land_type != LandType::Road as u8
                    {
                        return false;
                    }
                } else {
                    return false;
                }
            }
            sim.terrain_objects
                .objects()
                .values()
                .all(|t| !t.is_live() || t.cell() != (rx, ry))
                && sim.substrate.entities.values().all(|e| {
                    !sim.order_actor_admits(e.stable_id())
                        || (e.position.rx(), e.position.ry()) != (rx, ry)
                })
        };
        let mut arena_center = (map_w / 2, map_h / 2);
        let mut best_score = 0usize;
        for cy in (20..map_h.saturating_sub(20)).step_by(4) {
            for cx in (26..map_w.saturating_sub(26)).step_by(4) {
                let Some(lvl) = sim.terrain_cell_level(cx, cy) else {
                    continue;
                };
                let mut clear = 0usize;
                for dy in -9_i16..=9 {
                    for dx in -18_i16..=18 {
                        let rx = (cx as i16 + dx) as u16;
                        let ry = (cy as i16 + dy) as u16;
                        if is_clear_flat(sim, rx, ry, lvl) {
                            clear += 1;
                        }
                    }
                }
                if clear > best_score {
                    best_score = clear;
                    arena_center = (cx, cy);
                }
            }
        }
        let local_origin = (arena_center.0.saturating_sub(14), arena_center.1);
        let enemy_origin = (arena_center.0.saturating_add(12), arena_center.1);

        // 1) Spawn enemy base & turrets.
        let mut enemy_bld_spawned = 0usize;
        for &(kind, dx, dy) in spec.enemy_blds {
            let base_x = (enemy_origin.0 as i16 + dx).clamp(3, map_w as i16 - 4) as u16;
            let base_y = (enemy_origin.1 as i16 + dy).clamp(3, map_h as i16 - 4) as u16;
            let mut ok = false;
            for r in 0_i16..=4 {
                for oy in -r..=r {
                    for ox in -r..=r {
                        let rx = (base_x as i16 + ox).clamp(3, map_w as i16 - 4) as u16;
                        let ry = (base_y as i16 + oy).clamp(3, map_h as i16 - 4) as u16;
                        if sim
                            .spawn_object_with_map_overlays(
                                kind,
                                &enemy_name,
                                rx,
                                ry,
                                0,
                                &rules.rules,
                            )
                            .is_some()
                        {
                            ok = true;
                            break;
                        }
                    }
                    if ok {
                        break;
                    }
                }
                if ok {
                    break;
                }
            }
            if ok {
                enemy_bld_spawned += 1;
            }
        }

        // 2) Spawn forward garrisonable buildings owned by enemy + garrison infantry
        //    right beside them and order them inside immediately!
        //    Dynamically pick a real destructible garrisonable civilian building
        //    from rulesmd.ini (skipping indestructible bridge huts like CABHUT).
        let garrison_bld_type: String = [
            "CAHSE01", "CAHSE02", "CAHSE03", "CAHSE04", "CATEXS01", "CATEXS06", "CAMIAM03",
            "CAPARS13", "CACHIG01", "CAARMY",
        ]
        .into_iter()
        .find(|id| {
            rules.rules.object(id).is_some_and(|ty| {
                ty.can_be_occupied
                    && ty.max_number_occupants >= 4
                    && ty.strength >= 400
                    && !ty.bridge_repair_hut
            })
        })
        .unwrap_or("CAHSE01")
        .to_string();
        let mut garrison_orders: Vec<(u64, u64)> = Vec::new();
        for &(_bld_kind, inf_kind, inf_cnt, dx, dy) in spec.garrison_posts {
            let bld_kind = garrison_bld_type.as_str();
            let base_x = (enemy_origin.0 as i16 + dx).clamp(3, map_w as i16 - 4) as u16;
            let base_y = (enemy_origin.1 as i16 + dy).clamp(3, map_h as i16 - 4) as u16;
            let mut bld_id = None;
            let mut bld_pos = (base_x, base_y);
            for r in 0_i16..=4 {
                for oy in -r..=r {
                    for ox in -r..=r {
                        let rx = (base_x as i16 + ox).clamp(3, map_w as i16 - 4) as u16;
                        let ry = (base_y as i16 + oy).clamp(3, map_h as i16 - 4) as u16;
                        if let Some(id) = sim.spawn_object_with_map_overlays(
                            bld_kind,
                            &enemy_name,
                            rx,
                            ry,
                            0,
                            &rules.rules,
                        ) {
                            bld_id = Some(id);
                            bld_pos = (rx, ry);
                            enemy_bld_spawned += 1;
                            break;
                        }
                    }
                    if bld_id.is_some() {
                        break;
                    }
                }
                if bld_id.is_some() {
                    break;
                }
            }
            if let Some(bid) = bld_id {
                let mut placed = 0usize;
                for oy in -2_i16..=2 {
                    for ox in -2_i16..=2 {
                        if placed >= inf_cnt {
                            break;
                        }
                        let rx = (bld_pos.0 as i16 + ox).clamp(2, map_w as i16 - 3) as u16;
                        let ry = (bld_pos.1 as i16 + oy).clamp(2, map_h as i16 - 3) as u16;
                        if let Some(iid) = sim.spawn_object_with_map_overlays(
                            inf_kind,
                            &enemy_name,
                            rx,
                            ry,
                            192,
                            &rules.rules,
                        ) {
                            garrison_orders.push((iid, bid));
                            placed += 1;
                        }
                    }
                }
            }
        }

        // 3) Spawn enemy defenders (ground + air) and our combined-arms assault wave.
        let spawn_army = |sim: &mut super::Simulation,
                          owner_name: &str,
                          origin: (u16, u16),
                          facing: u8,
                          roster: &[(&str, usize)]|
         -> Vec<u64> {
            let mut ids = Vec::new();
            let mut slot_idx = 0usize;
            for &(kind, count) in roster {
                for _ in 0..count {
                    for attempt in 0..240usize {
                        let idx = slot_idx + attempt;
                        let row = (idx / 6) as i16 - 2;
                        let col = (idx % 6) as i16 - 2;
                        let rx = (origin.0 as i16 + row).clamp(2, map_w as i16 - 3) as u16;
                        let ry = (origin.1 as i16 + col).clamp(2, map_h as i16 - 3) as u16;
                        if let Some(id) = sim.spawn_object_with_map_overlays(
                            kind,
                            owner_name,
                            rx,
                            ry,
                            facing,
                            &rules.rules,
                        ) {
                            slot_idx = idx + 1;
                            ids.push(id);
                            break;
                        }
                    }
                }
            }
            ids
        };

        let enemy_unit_origin = (enemy_origin.0.saturating_sub(3), enemy_origin.1);
        let enemy_spawned = spawn_army(sim, &enemy_name, enemy_unit_origin, 192, spec.enemy_units);
        let local_spawned = spawn_army(sim, &local_name, local_origin, 64, spec.local_units);

        sim.fog.reveal_all_for_owner(local);
        sim.fog.reveal_all_for_owner(enemy);

        // Give enemy garrison infantry 45 warmup frames to actually enter their
        // forward buildings BEFORE our delegated AI launches its assault!
        let garrison_inf_ids: std::collections::BTreeSet<u64> =
            garrison_orders.iter().map(|&(iid, _)| iid).collect();
        for warmup in 1..=45u32 {
            let mut cmds = Vec::new();
            if warmup == 1 {
                let tick = scenario.sim().session.tick() + 1;
                for &(iid, bid) in &garrison_orders {
                    cmds.push(CommandEnvelope::new(
                        enemy,
                        tick,
                        Command::CaptureBuilding {
                            engineer_id: iid,
                            target_building_id: bid,
                        },
                    ));
                }
            }
            scenario
                .runtime
                .advance_frame(
                    &cmds,
                    SIM_TICK_MS,
                    TickLane::Ordinary,
                    &mut FrameEffects::default(),
                )
                .expect("fortress warmup");
        }
        let garrisoned_count: usize = scenario
            .sim()
            .substrate
            .entities
            .values()
            .filter(|e| e.owner() == enemy && e.category() == EntityCategory::Structure)
            .map(|e| e.passenger_role().occupants().count() as usize)
            .sum();

        assert!(scenario.runtime.simulation.set_player_rts_delegated(true));

        let init_local_hp: i64 = local_spawned
            .iter()
            .filter_map(|&id| scenario.sim().substrate.entities.get(id))
            .map(|e| i64::from(e.health.current()))
            .sum();
        let init_enemy_hp: i64 = scenario
            .sim()
            .substrate
            .entities
            .values()
            .filter(|e| e.owner() == enemy && scenario.sim().order_actor_admits(e.stable_id()))
            .map(|e| i64::from(e.health.current()))
            .sum();

        let mut ended_frame = max_frames;
        for frame in 1..=max_frames {
            let mut env_cmds: Vec<CommandEnvelope> = Vec::new();
            if frame == 10 || frame % 90 == 0 {
                let sim = scenario.sim();
                let tick = sim.session.tick() + 1;
                let local_positions: Vec<(u16, u16)> = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                    .map(|e| (e.position.rx(), e.position.ry()))
                    .collect();
                if !local_positions.is_empty() {
                    let avg_x = (local_positions.iter().map(|p| u64::from(p.0)).sum::<u64>()
                        / local_positions.len() as u64) as u16;
                    let avg_y = (local_positions.iter().map(|p| u64::from(p.1)).sum::<u64>()
                        / local_positions.len() as u64) as u16;
                    let near_local = local_positions.iter().any(|&(lx, ly)| {
                        (i32::from(lx) - i32::from(enemy_origin.0))
                            .abs()
                            .max((i32::from(ly) - i32::from(enemy_origin.1)).abs())
                            <= 20
                    });
                    for e in sim.substrate.entities.values() {
                        if e.owner() != enemy
                            || !sim.order_actor_admits(e.stable_id())
                            || e.category() == EntityCategory::Structure
                            || garrison_inf_ids.contains(&e.stable_id())
                        {
                            continue;
                        }
                        if near_local || e.category() == EntityCategory::Aircraft {
                            env_cmds.push(CommandEnvelope::new(
                                enemy,
                                tick,
                                Command::AttackMove {
                                    entity_id: e.stable_id(),
                                    target: None,
                                    destination: Some(TargetKind::Cell(avg_x, avg_y)),
                                },
                            ));
                        }
                    }
                }
            }
            scenario
                .runtime
                .advance_frame(
                    &env_cmds,
                    SIM_TICK_MS,
                    TickLane::Ordinary,
                    &mut FrameEffects::default(),
                )
                .expect("advance fortress frame");

            if frame % 30 == 0 || frame == max_frames {
                let sim = scenario.sim();
                let local_alive = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                    .count();
                let enemy_alive = sim
                    .substrate
                    .entities
                    .values()
                    .filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id()))
                    .count();
                if local_alive == 0 || enemy_alive == 0 {
                    ended_frame = frame;
                    break;
                }
            }
        }

        let sim = scenario.sim();
        let mut local_rem: BTreeMap<String, usize> = BTreeMap::new();
        let mut local_rem_hp = 0_i64;
        let mut enemy_rem_units: BTreeMap<String, usize> = BTreeMap::new();
        let mut enemy_rem_blds: BTreeMap<String, usize> = BTreeMap::new();
        let mut enemy_rem_hp = 0_i64;
        for e in sim.substrate.entities.values() {
            if !sim.order_actor_admits(e.stable_id()) {
                continue;
            }
            let name = sim.interner.resolve(e.type_ref()).to_string();
            if e.owner() == local {
                *local_rem.entry(name).or_default() += 1;
                local_rem_hp += i64::from(e.health.current());
            } else if e.owner() == enemy {
                if e.category() == EntityCategory::Structure {
                    *enemy_rem_blds.entry(name).or_default() += 1;
                } else {
                    *enemy_rem_units.entry(name).or_default() += 1;
                }
                enemy_rem_hp += i64::from(e.health.current());
            }
        }
        let local_surv_pct = (local_rem_hp * 100) / init_local_hp.max(1);
        let enemy_dmg_pct = ((init_enemy_hp - enemy_rem_hp) * 100) / init_enemy_hp.max(1);
        let outcome = if enemy_rem_units.is_empty() && enemy_rem_blds.is_empty() {
            "WIN"
        } else if local_rem.is_empty() {
            "LOSS"
        } else if enemy_dmg_pct > (100 - local_surv_pct) {
            "DRAW(ADV)"
        } else {
            "DRAW(DIS)"
        };
        eprintln!(
            "[FORT {:<40}] {outcome:<9} F{ended_frame:<4} (garr={garrisoned_count}) | local={}/{} ({local_surv_pct:>3}% HP) {local_rem:?} | enemy_dmg={enemy_dmg_pct:>3}% rem_u={}/{} {enemy_rem_units:?} rem_b={}/{} {enemy_rem_blds:?}",
            spec.label,
            local_rem.values().sum::<usize>(),
            local_spawned.len(),
            enemy_rem_units.values().sum::<usize>(),
            enemy_spawned.len(),
            enemy_rem_blds.values().sum::<usize>(),
            enemy_bld_spawned,
        );
    }
}

/// Compare the three selectable AI skill tiers (Novice / Standard / Pro) on the
/// exact same 10v10 Rhino Mirror and 8v10 Outnumbered scenarios.
#[test]
#[ignore = "requires RA2_DIR and benchmarks Novice vs Standard vs Pro AI tiers"]
fn retail_three_tier_ai_comparison() {
    use crate::rules::terrain_rules::LandType;
    use crate::sim::combat::TargetKind;
    use crate::sim::command::{Command, CommandEnvelope};
    use crate::sim::world::RtsAiTier;
    use crate::skirmish_launch::{
        BATTLE_MODE_ID, LaunchHumanRole, LaunchStartPosition, LaunchTeam, SkirmishAiSlot,
        SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions, SkirmishLaunchSession,
        SkirmishLocalSlot,
    };

    let assets = PathBuf::from(std::env::var_os("RA2_DIR").expect("set RA2_DIR"));
    let map = "XMP03T4.MAP".to_string();
    let tiers = [RtsAiTier::Novice, RtsAiTier::Standard, RtsAiTier::Pro];
    let cases: [(&str, &[(&str, usize)], &[(&str, usize)]); 2] = [
        ("10v10_Rhino_Mirror", &[("HTNK", 10)], &[("HTNK", 10)]),
        ("8v10_Outnumbered", &[("HTNK", 8), ("E2", 6)], &[("HTNK", 10), ("E2", 6)]),
    ];

    eprintln!("=== THREE-TIER AI COMPARISON (Novice / Standard / Pro) ===");
    for (case_label, local_roster, enemy_roster) in cases {
        for tier in tiers {
            let mut opts = SkirmishLaunchOptions::default();
            opts.starting_credits = 0;
            opts.unit_count = 0;
            opts.bases = false;
            opts.short_game = false;
            opts.shroud = false;
            opts.fog_of_war = false;
            let session = SkirmishLaunchSession::from_rows(
                SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
                Some(map.clone()),
                vec![SkirmishHumanSlot {
                    raw_slot_index: Some(0),
                    name: "Player".to_string(),
                    slot: SkirmishLocalSlot {
                        country: LaunchCountry::Iraq,
                        country_random: false,
                        color_index: 0,
                        color_random: false,
                        start_position: LaunchStartPosition::Auto,
                        team: LaunchTeam::Team(0),
                    },
                    role: LaunchHumanRole::from_observer(false),
                }],
                0,
                vec![SkirmishAiSlot {
                    raw_slot_index: 1,
                    country: LaunchCountry::Russia,
                    country_random: false,
                    color_index: 1,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(1),
                    difficulty: AiDifficulty::Normal,
                }],
                opts,
            );
            let mut scenario = load_session(&assets, &map, 0x2026_1215, session).expect("load map");
            let rules = std::sync::Arc::clone(&scenario.runtime.resources);
            let sim = &mut scenario.runtime.simulation;
            let local = sim.session().current_house().expect("local");
            let enemy = sim
                .houses
                .iter()
                .find(|&(&id, h)| id != local && !h.multiplay_passive())
                .map(|(&id, _)| id)
                .expect("enemy");
            let local_name = sim.interner.resolve(local).to_string();
            let enemy_name = sim.interner.resolve(enemy).to_string();
            let (map_w, map_h) = (sim.session().map_width(), sim.session().map_height());
            let mut arena_center = (map_w / 2, map_h / 2);
            let mut best_score = 0usize;
            for cy in (20..map_h.saturating_sub(20)).step_by(4) {
                for cx in (24..map_w.saturating_sub(24)).step_by(4) {
                    let Some(lvl) = sim.terrain_cell_level(cx, cy) else { continue };
                    let mut clear = 0usize;
                    for dy in -8_i16..=8 {
                        for dx in -16_i16..=16 {
                            let rx = (cx as i16 + dx) as u16;
                            let ry = (cy as i16 + dy) as u16;
                            let ok = sim.map_cell_in_bounds((rx as i16, ry as i16))
                                && sim.terrain_cell_level(rx, ry) == Some(lvl)
                                && sim.resolved_terrain.as_ref().is_some_and(|g| {
                                    g.cell(rx, ry).is_some_and(|c| {
                                        c.land_type == LandType::Clear as u8
                                            || c.land_type == LandType::Road as u8
                                    })
                                })
                                && sim.terrain_objects.objects().values().all(|t| !t.is_live() || t.cell() != (rx, ry));
                            if ok {
                                clear += 1;
                            }
                        }
                    }
                    if clear > best_score {
                        best_score = clear;
                        arena_center = (cx, cy);
                    }
                }
            }
            let local_origin = (arena_center.0.saturating_sub(11), arena_center.1);
            let enemy_origin = (arena_center.0.saturating_add(11), arena_center.1);
            let spawn_side = |sim: &mut super::Simulation, owner: &str, origin: (u16, u16), facing: u8, roster: &[(&str, usize)]| -> Vec<u64> {
                let mut ids = Vec::new();
                let mut slot_idx = 0usize;
                for &(kind, count) in roster {
                    for _ in 0..count {
                        for attempt in 0..160usize {
                            let idx = slot_idx + attempt;
                            let rx = (origin.0 as i16 + (idx / 6) as i16 - 2).clamp(2, map_w as i16 - 3) as u16;
                            let ry = (origin.1 as i16 + (idx % 6) as i16 - 2).clamp(2, map_h as i16 - 3) as u16;
                            if let Some(id) = sim.spawn_object_with_map_overlays(kind, owner, rx, ry, facing, &rules.rules) {
                                slot_idx = idx + 1;
                                ids.push(id);
                                break;
                            }
                        }
                    }
                }
                ids
            };
            let l_ids = spawn_side(sim, &local_name, local_origin, 64, local_roster);
            let e_ids = spawn_side(sim, &enemy_name, enemy_origin, 192, enemy_roster);
            sim.fog.reveal_all_for_owner(local);
            sim.fog.reveal_all_for_owner(enemy);
            assert!(sim.set_player_rts_delegated(true));
            assert!(sim.set_player_rts_ai_tier(tier));
            let init_l_hp: i64 = l_ids.iter().filter_map(|&id| sim.substrate.entities.get(id)).map(|e| i64::from(e.health.current())).sum();
            let init_e_hp: i64 = e_ids.iter().filter_map(|&id| sim.substrate.entities.get(id)).map(|e| i64::from(e.health.current())).sum();

            let mut ended = 2400u32;
            for frame in 1..=2400u32 {
                let mut env_cmds = Vec::new();
                if frame == 10 || frame % 90 == 0 {
                    let sim = scenario.sim();
                    let tick = sim.session.tick() + 1;
                    let lp: Vec<(u16, u16)> = sim.substrate.entities.values()
                        .filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id()))
                        .map(|e| (e.position.rx(), e.position.ry()))
                        .collect();
                    if !lp.is_empty() {
                        let ax = (lp.iter().map(|p| u64::from(p.0)).sum::<u64>() / lp.len() as u64) as u16;
                        let ay = (lp.iter().map(|p| u64::from(p.1)).sum::<u64>() / lp.len() as u64) as u16;
                        for e in sim.substrate.entities.values() {
                            if e.owner() == enemy && sim.order_actor_admits(e.stable_id()) {
                                env_cmds.push(CommandEnvelope::new(enemy, tick, Command::AttackMove {
                                    entity_id: e.stable_id(),
                                    target: None,
                                    destination: Some(TargetKind::Cell(ax, ay)),
                                }));
                            }
                        }
                    }
                }
                scenario.runtime.advance_frame(&env_cmds, SIM_TICK_MS, TickLane::Ordinary, &mut FrameEffects::default()).expect("tick");
                if frame % 30 == 0 {
                    let sim = scenario.sim();
                    let la = sim.substrate.entities.values().filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id())).count();
                    let ea = sim.substrate.entities.values().filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id())).count();
                    if la == 0 || ea == 0 {
                        ended = frame;
                        break;
                    }
                }
            }
            let sim = scenario.sim();
            let l_rem: usize = sim.substrate.entities.values().filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id())).count();
            let e_rem: usize = sim.substrate.entities.values().filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id())).count();
            let l_hp: i64 = sim.substrate.entities.values().filter(|e| e.owner() == local && sim.order_actor_admits(e.stable_id())).map(|e| i64::from(e.health.current())).sum();
            let e_hp: i64 = sim.substrate.entities.values().filter(|e| e.owner() == enemy && sim.order_actor_admits(e.stable_id())).map(|e| i64::from(e.health.current())).sum();
            let outcome = if e_rem == 0 { "WIN" } else if l_rem == 0 { "LOSS" } else { "DRAW" };
            eprintln!(
                "[TIER {:<18} | {:<8} ({})] {outcome:<4} F{ended:<4} | local={l_rem:>2}/{} ({:>3}%HP) | enemy_rem={e_rem:>2}/{} (dmg={:>3}%)",
                case_label,
                format!("{tier:?}"),
                tier.label_zh(),
                l_ids.len(),
                (l_hp * 100) / init_l_hp.max(1),
                e_ids.len(),
                ((init_e_hp - e_hp) * 100) / init_e_hp.max(1),
            );
        }
    }
}
