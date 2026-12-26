//! Dedicated multiplayer mid-join snapshot.
//!
//! Kept strictly separate from single-player `GameSnapshot` so its
//! `traced_snapshot_layout()` never changes. Carries the exact live `Simulation`
//! state, continuation (zone hierarchy, fallback cell, kamikaze timer), live
//! cell `LandType`s, and deterministic multiplayer `#[serde(skip)]` fields
//! (`NetworkCrew`, `NetworkDrivers`, FPS projectiles/modes, etc.).
//!
//! Restoring ALWAYS preserves exact continuation (zero stock resets of RNG,
//! cloak, repair, crates, Tiberium queues, or `main_rng`) and strictly checks
//! `state_hash()` and `crew_checksum()` before returning the restored world.

use serde::{Deserialize, Serialize};

use super::{SnapshotContinuation, SnapshotMapRestoreOutput, SnapshotRestoreError, saved_ids};
use crate::map::resolved_terrain::{ResolvedTerrainGrid, SavedCellLandValues, SharedCellDummy};
use crate::rules::ruleset::RuleSet;
use crate::sim::pathfinding::terrain_speed::TerrainSpeedConfig;
use crate::sim::pathfinding::zone_hierarchy::{ZONE_PRECHECK_LEVELS, ZoneLevelGraph};
use crate::sim::world::{MultiplayerMidJoinSimState, Simulation};

pub const MID_JOIN_SNAPSHOT_MAGIC: [u8; 8] = *b"VERAMJ1\0";
pub const MID_JOIN_SNAPSHOT_VERSION: u32 = 3;

/// Local identity bound to a mid-joiner after restoring a donor's snapshot.
#[derive(Debug, Clone)]
pub struct MidJoinLocalIdentity {
    pub local_sim_sender: i8,
    pub target_house_index: u8,
    pub fallback_followed_house: Option<String>,
}

/// Zero-clone borrowing wrapper used during donor capture.
/// Field order MUST match [`MultiplayerMidJoinSnapshot`] identically.
#[derive(Serialize)]
pub struct MultiplayerMidJoinSnapshotRef<'a> {
    magic: [u8; 8],
    version: u32,
    committed_frame: u32,
    state_hash: u64,
    crew_checksum: Option<u64>,
    sim: &'a Simulation,
    continuation: SnapshotContinuation<[ZoneLevelGraph; ZONE_PRECHECK_LEVELS]>,
    saved_land: Option<SavedCellLandValues>,
    saved_zone_types: Option<Vec<u8>>,
    mp_state: MultiplayerMidJoinSimState,
}

impl<'a> MultiplayerMidJoinSnapshotRef<'a> {
    pub fn capture(
        sim: &'a Simulation,
        committed_frame: u32,
    ) -> Result<Self, SnapshotRestoreError> {
        let expected_next = committed_frame.checked_add(1).ok_or(
            SnapshotRestoreError::InvalidFrameContinuation {
                reason: "mid-join snapshot committed_frame overflow",
            },
        )?;
        if sim.session().binary_frame() != expected_next {
            return Err(SnapshotRestoreError::InvalidFrameContinuation {
                reason: "mid-join snapshot frame does not match simulation binary_frame",
            });
        }
        let saved_land = match sim.resolved_terrain() {
            Some(terrain) => Some(terrain.capture_live_land_values().map_err(|error| {
                SnapshotRestoreError::InvalidSavedCellLand(error.to_string())
            })?),
            None => None,
        };
        let saved_zone_types = sim
            .resolved_terrain()
            .map(ResolvedTerrainGrid::capture_live_zone_types);
        Ok(Self {
            magic: MID_JOIN_SNAPSHOT_MAGIC,
            version: MID_JOIN_SNAPSHOT_VERSION,
            committed_frame,
            state_hash: sim.state_hash(),
            crew_checksum: sim.crew_checksum(),
            sim,
            continuation: SnapshotContinuation::capture(sim),
            saved_land,
            saved_zone_types,
            mp_state: sim.capture_multiplayer_mid_join_state(),
        })
    }

    pub fn committed_frame(&self) -> u32 {
        self.committed_frame
    }

    pub fn state_hash(&self) -> u64 {
        self.state_hash
    }

    pub fn crew_checksum(&self) -> Option<u64> {
        self.crew_checksum
    }
}

/// Owned deserialized multiplayer mid-join snapshot.
#[derive(Serialize, Deserialize)]
pub struct MultiplayerMidJoinSnapshot {
    pub magic: [u8; 8],
    pub version: u32,
    pub committed_frame: u32,
    pub state_hash: u64,
    pub crew_checksum: Option<u64>,
    // Plain `Simulation` serde — never run stock `ScenarioRng::new(0)` reset.
    sim: Simulation,
    continuation: SnapshotContinuation<[ZoneLevelGraph; ZONE_PRECHECK_LEVELS]>,
    saved_land: Option<SavedCellLandValues>,
    saved_zone_types: Option<Vec<u8>>,
    mp_state: MultiplayerMidJoinSimState,
}

impl MultiplayerMidJoinSnapshot {
    pub fn restore_for_mid_join(
        self,
        rules: &RuleSet,
        terrain_template: Option<ResolvedTerrainGrid>,
        terrain_speed_config: TerrainSpeedConfig,
        local_mid_join: MidJoinLocalIdentity,
    ) -> Result<(Simulation, Option<SnapshotMapRestoreOutput>), SnapshotRestoreError> {
        if self.magic != MID_JOIN_SNAPSHOT_MAGIC || self.version != MID_JOIN_SNAPSHOT_VERSION {
            return Err(SnapshotRestoreError::InvalidFrameContinuation {
                reason: "invalid mid-join snapshot header or version",
            });
        }
        let expected_next = self.committed_frame.checked_add(1).ok_or(
            SnapshotRestoreError::InvalidFrameContinuation {
                reason: "mid-join snapshot committed_frame overflow",
            },
        )?;
        let overlay_registry = rules.overlay_registry();
        let mut simulation = self.sim;
        simulation.validate_saved_interned_ids()?;
        let interned = simulation.interner.len();
        saved_ids::check_saved_interned_ids(&self.continuation, interned)?;
        saved_ids::check_saved_interned_ids(&self.mp_state, interned)?;
        // Keep the snapshot's exact seed, scenario_rng, mapgen_rng, and main_rng.
        // Never call `retain_process_state_for_load`, which overwrites seed/mapgen_rng
        // for standard Skirmish online matches.
        simulation.bind_shared_cell_dummy(SharedCellDummy::fresh());
        simulation.validate_ares_state_for_load(rules.ares())?;
        simulation.restore_after_snapshot_load_with_continuation(true)?;
        crate::sim::production::validate_restored_factory_state(&simulation, rules)?;

        let map_restore = if let Some(terrain_template) = terrain_template {
            simulation.rebuild_caches_after_load(terrain_template, terrain_speed_config, rules);
            let output = simulation.restore_map_authority_for_multiplayer_mid_join(
                rules,
                overlay_registry,
                self.saved_land,
            )?;
            if let (Some(terrain), Some(zone_types)) =
                (simulation.resolved_terrain.as_mut(), self.saved_zone_types.as_deref())
            {
                terrain
                    .restore_live_zone_types(zone_types)
                    .map_err(|error| SnapshotRestoreError::InvalidSavedCellLand(error.to_string()))?;
            }
            Some(output)
        } else {
            None
        };

        simulation.intern_rule_type_ids(rules);
        simulation.resolve_type_handles(rules);
        simulation.rebuild_lighting_sources_after_load(rules);
        if simulation.resolved_terrain().is_some() {
            self.continuation.restore(&mut simulation)?;
        }
        simulation.install_multiplayer_mid_join_state(self.mp_state);

        // Verify exact frame and deterministic hashes BEFORE trusting the snapshot.
        if simulation.session().binary_frame() != expected_next {
            return Err(SnapshotRestoreError::InvalidFrameContinuation {
                reason: "restored mid-join snapshot binary_frame mismatch",
            });
        }
        let restored_hash = simulation.state_hash();
        if restored_hash != self.state_hash {
            log::warn!(
                "Mid-join snapshot state_hash mismatch at frame {}: expected {:#018x}, got {:#018x}",
                self.committed_frame,
                self.state_hash,
                restored_hash
            );
            return Err(SnapshotRestoreError::InvalidFrameContinuation {
                reason: "mid-join snapshot state_hash mismatch",
            });
        }
        let restored_crew = simulation.crew_checksum();
        if restored_crew != self.crew_checksum {
            log::warn!(
                "Mid-join snapshot crew_checksum mismatch at frame {}: expected {:?}, got {:?}",
                self.committed_frame,
                self.crew_checksum,
                restored_crew
            );
            return Err(SnapshotRestoreError::InvalidFrameContinuation {
                reason: "mid-join snapshot crew_checksum mismatch",
            });
        }

        // Sanitize host-local transient state (OutList, local FPS input, UI queues)
        // and publish ScenarioSession.started (A8ED5C=1, serde-skipped) so Tag
        // destructors (`delete_live_tag` / `adjust_tag_destructor_cursors` /
        // `removed_allow_win_tag`) match the live host bit-for-bit.
        simulation.sanitize_local_state_after_mid_join_restore();
        simulation.publish_scenario_started();

        // Configure this mid-joiner's local view identity.
        if simulation.crew_contains_source(local_mid_join.local_sim_sender) {
            // Case 2: snapshot was captured AT or AFTER our own OrderEntry::Join.
            let target_house = simulation
                .houses()
                .order()
                .get(usize::from(local_mid_join.target_house_index))
                .copied();
            simulation.session.set_mid_join_local_view(
                target_house,
                Some(local_mid_join.local_sim_sender),
                None,
            );
        } else {
            // Case 1: normal case — our OrderEntry::Join arrives in a tail frame.
            let followed = local_mid_join
                .fallback_followed_house
                .as_deref()
                .and_then(|name| simulation.interner().get(name))
                .or_else(|| simulation.session().current_house());
            simulation.session.set_mid_join_local_view(
                followed,
                None,
                Some(local_mid_join.local_sim_sender),
            );
        }

        // Confirm local view sanitization never perturbed deterministic state_hash.
        if simulation.state_hash() != self.state_hash {
            return Err(SnapshotRestoreError::InvalidFrameContinuation {
                reason: "mid-join local view sanitization perturbed state_hash",
            });
        }

        Ok((simulation, map_restore))
    }
}
