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
    let map = "XMP32S8.MAP";
    let session = battle_session(map, &[(LaunchCountry::Russia, AiDifficulty::Hard)]);
    let mut scenario =
        load_session(&assets, map, 0x1234_5678, session).expect("load Arctic Circle");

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
                FrameEffects::default().with_production_strip(&visits, &|_| {}),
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
