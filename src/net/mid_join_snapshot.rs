//! Compressed multiplayer mid-join snapshot package combining the exact
//! deterministic `Simulation` snapshot with its matching `SequencedCheckpoint`.

use std::io::{Read, Write};

use anyhow::{Context, Result, ensure};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde::{Deserialize, Serialize};

use crate::net::live_commands::SequencedCheckpoint;
use crate::sim::snapshot::mid_join_snapshot::{
    MultiplayerMidJoinSnapshot, MultiplayerMidJoinSnapshotRef,
};
use crate::sim::world::Simulation;
use crate::util::save_codec;

/// Hard upper bound on decompressed snapshot payload (decompression-bomb guard).
pub const MAX_DECOMPRESSED_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// Hard upper bound on compressed snapshot upload/download payload (matches lobby).
pub const MAX_COMPRESSED_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Serialize)]
struct MultiplayerMidJoinPackageRef<'a> {
    world: MultiplayerMidJoinSnapshotRef<'a>,
    sequenced: &'a SequencedCheckpoint,
}

#[derive(Serialize, Deserialize)]
pub struct MultiplayerMidJoinPackage {
    pub world: MultiplayerMidJoinSnapshot,
    pub sequenced: SequencedCheckpoint,
}

/// Fast main-thread raw encoding (no compression on the game loop thread).
pub fn encode_raw(sim: &Simulation, checkpoint: &SequencedCheckpoint) -> Result<Vec<u8>> {
    let world = MultiplayerMidJoinSnapshotRef::capture(sim, checkpoint.committed_frame)
        .context("failed to capture mid-join simulation snapshot")?;
    let pkg = MultiplayerMidJoinPackageRef {
        world,
        sequenced: checkpoint,
    };
    save_codec::serialize(&pkg).context("failed to serialize mid-join snapshot package")
}

/// Deflate-compress a raw snapshot buffer (intended for background worker thread).
pub fn compress_raw(raw: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(raw)
        .context("failed to deflate mid-join snapshot")?;
    let compressed = encoder
        .finish()
        .context("failed to finish mid-join snapshot deflate stream")?;
    ensure!(
        compressed.len() <= MAX_COMPRESSED_SNAPSHOT_BYTES,
        "compressed mid-join snapshot ({} bytes) exceeds limit",
        compressed.len()
    );
    Ok(compressed)
}

/// Capture, serialize, and deflate-compress in one call (used by tests & headless E2E).
pub fn encode_compressed(sim: &Simulation, checkpoint: &SequencedCheckpoint) -> Result<Vec<u8>> {
    let raw = encode_raw(sim, checkpoint)?;
    compress_raw(&raw)
}

/// Bounded deflate decompression + deserialization.
pub fn decode_compressed(compressed: &[u8]) -> Result<MultiplayerMidJoinPackage> {
    ensure!(
        !compressed.is_empty() && compressed.len() <= MAX_COMPRESSED_SNAPSHOT_BYTES,
        "invalid compressed mid-join snapshot size: {}",
        compressed.len()
    );
    let decoder = DeflateDecoder::new(compressed);
    let mut bounded = decoder.take(MAX_DECOMPRESSED_SNAPSHOT_BYTES + 1);
    let mut raw = Vec::new();
    bounded
        .read_to_end(&mut raw)
        .context("failed to inflate mid-join snapshot")?;
    ensure!(
        raw.len() as u64 <= MAX_DECOMPRESSED_SNAPSHOT_BYTES,
        "decompressed mid-join snapshot exceeded {} bytes",
        MAX_DECOMPRESSED_SNAPSHOT_BYTES
    );
    let pkg: MultiplayerMidJoinPackage =
        save_codec::deserialize(&raw).context("failed to deserialize mid-join snapshot package")?;
    ensure!(
        pkg.world.committed_frame == pkg.sequenced.committed_frame,
        "mid-join snapshot world frame ({}) != sequenced checkpoint frame ({})",
        pkg.world.committed_frame,
        pkg.sequenced.committed_frame
    );
    Ok(pkg)
}

#[cfg(all(test, tests_net))]
mod tests {
    use super::*;
    use crate::sim::command::{FpsInput, MID_JOIN_ROLE_UNITS_ONLY, MidJoinRecord};
    use crate::sim::control_authority::{ControlGrant, ControlGrantLevel};
    use crate::sim::house_state::HouseState;
    use crate::sim::scenario_session::ScenarioGameMode;
    use crate::sim::snapshot::mid_join_snapshot::MidJoinLocalIdentity;
    use crate::skirmish_launch::CoopOptions;
    use vera20k_relay_protocol::MAX_PEERS;

    fn dummy_checkpoint(committed_frame: u32, next_sequence: u64) -> SequencedCheckpoint {
        let mut houses = [None; MAX_PEERS as usize];
        houses[0] = Some(0);
        houses[1] = Some(1);
        SequencedCheckpoint {
            committed_frame,
            next_sequence,
            houses,
            last_batch: [0; MAX_PEERS as usize],
            refused: 0,
            pace_fps: 15,
            pause_paused: false,
            pause_frame: 0,
            pause_epoch: 0,
            pause_supported_sources: 0b11,
            pause_active_sources: 0b11,
            pause_refused: false,
            latest_samples: Vec::new(),
        }
    }

    #[test]
    fn mid_join_snapshot_roundtrip_and_3peer_determinism() {
        let (mut host, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[VehicleTypes]\n0=MTNK\n1=FV\n\
             [MTNK]\nStrength=300\nSpeed=5\nROT=6\nTurret=yes\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
             [FV]\nStrength=200\nSpeed=8\nROT=6\nTurret=yes\nSpeedType=Wheel\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let owner = host.intern("Americans");
        let enemy = host.intern("Russians");
        host.register_house(HouseState::new(owner, 0, None, true, 0, 10_000));
        host.register_house(HouseState::new(enemy, 1, None, false, 0, 10_000));
        host.session_mut_for_test()
            .set_game_mode(ScenarioGameMode::Wol);
        host.session_mut_for_test().game_options_mut_for_test().short_game = false;
        host.session_mut_for_test().install_current_house(Some(owner));
        host.session_mut_for_test()
            .install_shared_house_sources(vec![0], Some(0));
        host.session_mut_for_test().install_network_timing(10);
        host.session_mut_for_test().install_network_command_timing(
            0,
            std::num::NonZeroU8::new(1).unwrap(),
            [0],
        );
        host.install_control_grants(vec![ControlGrant {
            source: 0,
            house: 1,
            level: ControlGrantLevel::UnitsOnly,
        }])
        .expect("campaign-style grants install");
        host.install_campaign_crew(owner, &[false], None, CoopOptions::default());

        let tank_a = host.spawn_object("MTNK", owner, 12, 12, 0, &rules).unwrap();
        let tank_b = host.spawn_object("FV", owner, 16, 12, 0, &rules).unwrap();
        let _enemy_tank = host.spawn_object("MTNK", enemy, 24, 24, 0, &rules).unwrap();

        let s1 = MidJoinRecord::sim_sender_for_relay_source(1).unwrap();
        let s2 = MidJoinRecord::sim_sender_for_relay_source(2).unwrap();

        let mut p2 = host.clone();
        p2.set_pending_mid_join_source(Some(s1));

        // Advance Host + P2 for 60 ticks before P3 arrives (P2 joins at frame 10, possesses tank_a at 15, moves at 20).
        let join_p2 = MidJoinRecord {
            source: s1,
            frame: 10,
            target_house: 0x80,
            role: MID_JOIN_ROLE_UNITS_ONLY,
        }
        .encode()
        .unwrap();
        for tick in 0..60 {
            if tick == 10 {
                for sim in [&mut host, &mut p2] {
                    sim.admit_native_command_record(join_p2.clone());
                }
            }
            if tick == 15 {
                let poss = p2.encode_fps_possess_record(owner, Some(tank_a)).unwrap();
                for sim in [&mut host, &mut p2] {
                    sim.admit_native_command_record(poss.clone());
                }
            }
            if tick == 20 {
                let mv = p2
                    .encode_fps_input_record(
                        owner,
                        tank_a,
                        FpsInput::Move {
                            x: 1.0,
                            z: 0.0,
                            facing: 0,
                        },
                    )
                    .unwrap();
                for sim in [&mut host, &mut p2] {
                    sim.admit_native_command_record(mv.clone());
                }
            }
            for sim in [&mut host, &mut p2] {
                sim.advance_tick(&[], Some(&rules), None, Some(&registry), 15);
            }
        }
        assert_eq!(host.state_hash(), p2.state_hash());
        // Advance `main_rng` cursor identically on donor and p2 to verify mid-join
        // snapshots preserve `main_rng` (omitting it caused post-restore desyncs).
        for _ in 0..23 {
            let _ = host.main_rng.next_u32();
            let _ = p2.main_rng.next_u32();
        }
        let committed_frame = host.session().binary_frame() - 1;
        let cp = dummy_checkpoint(committed_frame, 500);
        let compressed = encode_compressed(&host, &cp).expect("encode compressed snapshot");
        assert!(!compressed.is_empty());

        // Case 1: P3 restores from snapshot BEFORE its own OrderEntry::Join executes.
        let pkg = decode_compressed(&compressed).expect("decode compressed snapshot");
        let terrain_template = host.resolved_terrain().cloned();
        let speed = host.terrain_speed_config().clone();
        let (mut p3, _) = pkg
            .world
            .restore_for_mid_join(
                &rules,
                terrain_template,
                speed,
                MidJoinLocalIdentity {
                    local_sim_sender: s2,
                    target_house_index: 0,
                    fallback_followed_house: Some("Americans".to_owned()),
                },
            )
            .expect("restore mid-join snapshot");

        assert_eq!(p3.session().binary_frame(), host.session().binary_frame());
        assert!(
            p3.session().started(),
            "mid-join snapshot restore must publish ScenarioSession.started (A8ED5C=1)"
        );
        assert_eq!(p3.state_hash(), host.state_hash());
        assert_eq!(p3.crew_checksum(), host.crew_checksum());
        {
            let mut h_rng = host.main_rng.clone();
            let mut p3_rng = p3.main_rng.clone();
            for i in 0..5 {
                assert_eq!(
                    h_rng.next_u32(),
                    p3_rng.next_u32(),
                    "main_rng cursor diverged after mid-join restore at draw {i}"
                );
            }
        }

        let _ = host.take_mid_join_notices();

        // Advance Host, P2, and P3 for 60 more ticks with P3 joining, possessing tank_b, and driving!
        let join_p3 = MidJoinRecord {
            source: s2,
            frame: host.session().binary_frame() as i32,
            target_house: 0x80,
            role: MID_JOIN_ROLE_UNITS_ONLY,
        }
        .encode()
        .unwrap();
        for sim in [&mut host, &mut p2, &mut p3] {
            sim.admit_native_command_record(join_p3.clone());
        }
        for step in 0..60 {
            if step == 5 {
                let poss_p3 = p3
                    .encode_fps_possess_record(owner, Some(tank_b))
                    .expect("P3 must encode FpsPossessRecord after snapshot restore");
                for sim in [&mut host, &mut p2, &mut p3] {
                    sim.admit_native_command_record(poss_p3.clone());
                }
            }
            if step == 10 {
                let mv_p3 = p3
                    .encode_fps_input_record(
                        owner,
                        tank_b,
                        FpsInput::Move {
                            x: 0.0,
                            z: 1.0,
                            facing: 0x4000,
                        },
                    )
                    .expect("P3 must encode FpsInput after snapshot restore");
                for sim in [&mut host, &mut p2, &mut p3] {
                    sim.admit_native_command_record(mv_p3.clone());
                }
            }
            for sim in [&mut host, &mut p2, &mut p3] {
                sim.advance_tick(&[], Some(&rules), None, Some(&registry), 15);
            }
            assert_eq!(host.crew_checksum(), p3.crew_checksum(), "crew mismatch at step {step}");
            assert_eq!(host.state_hash(), p2.state_hash(), "host vs p2 mismatch at step {step}");
            assert_eq!(host.state_hash(), p3.state_hash(), "host vs p3 mismatch at step {step}");
            if step % 15 == 0 {
                let c_host = host.compute_multiplayer_frame_checksum().unwrap();
                let c_p2 = p2.compute_multiplayer_frame_checksum().unwrap();
                let c_p3 = p3.compute_multiplayer_frame_checksum().unwrap();
                assert_eq!(c_host, c_p2, "mp checksum host vs p2 at step {step}");
                assert_eq!(c_host, c_p3, "mp checksum host vs p3 at step {step}");
            }
        }
        assert!(host.take_mid_join_notices().contains(&s2));
        assert_eq!(p3.network_pilot_actor(s2), Some(tank_b));

        // Case 2: snapshot captured AFTER P3 already joined binds P3's local view immediately!
        let cp2 = dummy_checkpoint(host.session().binary_frame() - 1, 900);
        let compressed2 = encode_compressed(&host, &cp2).expect("encode case2 snapshot");
        let pkg2 = decode_compressed(&compressed2).expect("decode case2 snapshot");
        let (p3_case2, _) = pkg2
            .world
            .restore_for_mid_join(
                &rules,
                host.resolved_terrain().cloned(),
                host.terrain_speed_config().clone(),
                MidJoinLocalIdentity {
                    local_sim_sender: s2,
                    target_house_index: 0,
                    fallback_followed_house: None,
                },
            )
            .expect("restore case2 snapshot");
        assert_eq!(p3_case2.network_local_fps_source(), Some(s2));
        assert_eq!(p3_case2.state_hash(), host.state_hash());
        assert_eq!(p3_case2.crew_checksum(), host.crew_checksum());
    }
}
