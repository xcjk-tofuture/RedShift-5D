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
