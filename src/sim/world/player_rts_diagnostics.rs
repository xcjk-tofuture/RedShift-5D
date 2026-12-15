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

    for (label, local_country, enemy_country, difficulty) in matchups {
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
                if frame % 3000 == 0 || frame == frames || local_defeated || enemy_defeated {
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
                    eprintln!(
                        "[{label}] F{frame} $={credits} local_def={local_defeated} enemy_def={enemy_defeated} local_blds={}({key_blds:?}) local_units={local_units:?} | enemy_blds={} enemy_units={enemy_units:?}",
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
