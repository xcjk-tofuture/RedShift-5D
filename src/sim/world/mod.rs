//! Game simulation - owns the EntityStore and deterministic tick stepping.
//!
//! The Simulation is the authoritative game state. It spawns entities from
//! map data, executes command envelopes on fixed ticks, advances gameplay
//! systems, and exposes deterministic state hashing for replay/desync checks.
//!
//! Responsibility boundaries:
//! - `command_schedule.rs`: queue admission, due batches, house order and group destinations
//! - `world_commands.rs`: individual payloads and selection/ownership helpers
//! - `world_hash.rs` — deterministic state-hash folds
//! - `world_spawn.rs` — entity spawning from map data and production
//! - `world_orders.rs` — click-order helpers, building entries and pending building detonation
//! - `lifecycle.rs` / `substrate.rs` — object transitions, stores and registration order
//! - `object_turn.rs` — complete live-object turn and pass outcomes
//! - `techno_ai.rs` — per-object AI dispatch within each turn

pub(crate) mod authored_load_host;
mod bounce_terrain;
pub mod bridge_orchestrator;
#[cfg(any(test, feature = "test-support"))]
pub mod bridge_test_evidence;
mod building_after_destruction;

#[cfg(all(test, tests_sim_world_a_b))]
mod building_after_destruction_tests;
pub(crate) mod building_anim;
mod building_scatter;
mod building_upgrade_art;
mod camera_home;
mod cell_content;
mod crash;
mod death_frames;
mod disk_laser;
pub use disk_laser::DiskLaserObservation;
#[cfg(all(test, tests_sim_world_c_o))]
mod disk_laser_tests;
#[cfg(test)] // shared by test groups
pub(crate) mod entry_test_fixture;
mod frame_channel;
mod frame_effects;
#[cfg(all(test, tests_sim_world_c_o))]
mod fps_occupancy_tests;
pub mod fps_specials_a;
pub mod fps_specials_b;
mod fps_terrain;
pub mod fps_units_allied;
pub mod fps_units_sov_yuri;
mod idle_sleep;
#[cfg(all(test, tests_sim_world_c_o))]
mod idle_sleep_tests;
mod network_commands;
mod object_entry;
mod queued_command;
mod quiet_units;
#[cfg(all(test, tests_sim_world_p_s))]
mod quiet_units_tests;
mod sinking;
mod terrain_deformation;
mod time_warp;
mod trigger_chrono;
mod type_tech_levels;
mod voxel_anim_effects;
pub(crate) use voxel_anim_effects::BounceContactDamage;
mod unit_repair_seek;
pub(crate) use frame_channel::FrameChannel;
pub use frame_effects::{
    FrameEffects, LocalPlanningBoundary, NetworkCommandBoundary, NetworkCommandError,
    OutcomeWaitBoundary, SoundBoundary, TacticalRadarBoundary,
};
pub use network_commands::{
    NetworkCommandQueues, NetworkInterruption, NetworkQueueContext, NetworkQueueError,
    NetworkQueuePass,
};
pub(crate) use type_tech_levels::TypeTechLevels;
#[cfg(all(test, tests_sim_world_t_z))]
mod unit_follows_tests;
#[cfg(all(test, tests_sim_world_t_z))]
mod unit_unlimbo_tests;
pub(crate) use sinking::{LivingSinkTrigger, SinkingState};
pub mod edge_cell;
mod gap_generator;
pub(crate) use gap_generator::GapGeneratorRuntime;
pub(crate) use gap_generator::LastOperational;
mod house_base;
#[cfg(all(test, tests_sim_world_c_o))]
mod house_cheer_tests;
mod house_defeat;
pub(crate) use house_defeat::{HouseBlowupSubset, PlayerOutcomeRequest};
mod alpha_shape;
mod ion_blast;
mod spotlight;
pub(crate) use house_base::HouseBaseState;
pub use spotlight::BuildingSpotlight;
mod infantry_death;
mod jumpjet_cruise;
pub use infantry_death::InfantryDeathPostlude;
pub use infantry_death::InfantryDeathSequence;
mod aircraft_attack;
mod aircraft_enter;
mod aircraft_fire_location;
mod aircraft_move;
#[cfg(test)]
pub(crate) use aircraft_move::tests::fixture as aircraft_search_fixture;
mod building_working_sound;
pub use building_working_sound::working_sound_building;
#[cfg(all(test, tests_sim_world_c_o))]
mod civilian_evacuation_tests;
pub(crate) mod damage_consequences;
pub mod display_layers;
mod display_registry;
mod expiry_listeners;
mod fly_landing;
mod fly_orders;
mod fly_process;
mod frame_error;
mod lifecycle;
mod master_frame;
mod player_rts;
#[cfg(all(test, tests_sim_world_p_s))]
mod player_rts_diagnostics;
pub use player_rts::{RtsDirective, RtsTarget, player_rts_zone_radii};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use master_frame::FrameStep;
mod load_object_lifecycle;
mod logic_vector;
mod move_cell_input;
pub use move_cell_input::{CellActionQuery, MoveAction};
mod move_sound;
mod object_sound;
pub use object_sound::{ambient_sound_owner, object_sound_object};
mod turret_rotate_sound;
pub(crate) use move_sound::MoveSoundState;
pub(crate) use playfield_membership::PlayfieldMembership;
pub(crate) use selection_voice::DeployVoiceSuppression;
pub(crate) use turret_rotate_sound::TurretRotateLatch;
pub use turret_rotate_sound::turret_rotate_sound_techno;
#[cfg(all(test, tests_sim_world_c_o))]
mod main_sound_identity_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod move_sound_tests;
#[cfg(any(test, feature = "test-support"))]
mod native_cell_input_test_fixture;
mod navigation;
mod object_turn;
mod playfield_membership;
mod rally_cell_input;
mod rocket_flight;
pub use frame_error::FrameAdvanceError;
pub use world_orders::AresHeal;
pub(crate) use world_orders::CapturedInfantryType;
pub use world_orders::EngineerBuildingAction;
pub use world_orders::HealArmKeys;
pub use world_orders::InfiltrateAction;
pub use world_orders::UnitRepairAction;
pub(crate) use world_orders::VehicleCaptureOutcome;
pub use world_orders::{EntryBaseAction, EntryClickAction};
mod fog_objects;
mod projectile_collision;
mod shroud_refresh;
mod substrate;
mod techno_ai;
mod track_cell_recalc;
mod trigger_camera;
#[cfg(all(test, tests_sim_world_t_z))]
mod trigger_camera_tests;
mod trigger_explosion;
mod trigger_strikes;
pub(crate) use shroud_refresh::ParanoidMaps;
pub(crate) use techno_ai::AresPrismForwarding;
pub(crate) use techno_ai::ObjectAiCtx;
pub(crate) use techno_ai::PassiveScan;
pub(crate) use techno_ai::PatrolPost;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use techno_ai::PendingBuildingFire;
pub(crate) use techno_ai::PrismSupport;
pub(crate) use techno_ai::direct_greatest_threat;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use techno_ai::dispatch_foot_mission;
pub(crate) use techno_ai::enter_idle_mode;
pub(crate) use techno_ai::foot_enter_idle_mode_selection;
pub(crate) use techno_ai::passive_target_acquire;
pub(crate) use techno_ai::queue_and_commence;
pub(crate) use techno_ai::retaliate_and_scan;
pub(crate) use techno_ai::techno_unlimbo_idle_mode;
pub use techno_ai::{BuildingDelayedFire, DelayedFire};
pub(crate) use techno_ai::{can_fire_at, weapon_at_index};
mod command_schedule;
mod planning;
pub use planning::{
    PlanningAppendMessage, PlanningBadgeKind, PlanningDrawGraph, PlanningDrawNode,
    PlanningDrawSegment, PlanningPressRefusal, PlanningSelectionCheck,
};
mod selection_voice;
pub(crate) mod techno_ai_cloak;
pub(crate) mod unit_post;
#[cfg(all(test, tests_sim_world_t_z))]
mod wall_autofill_oracle_tests;
#[cfg(all(test, tests_sim_world_t_z))]
mod wall_restore_tests;
mod world_commands;
mod world_hash;

#[cfg(all(test, tests_sim_world_c_o))]
mod custom_foundation_tests;
mod world_orders;
mod world_spawn;

#[cfg(all(test, tests_sim_world_a_b))]
mod aegis_distributed_fire_tests;
#[cfg(all(test, tests_sim_world_a_b))]
mod aircraft_deployment_tests;
#[cfg(all(test, tests_sim_world_a_b))]
mod area_rocker_tests;
#[cfg(all(test, tests_sim_world_a_b))]
mod brute_smash_debris_tests;
#[cfg(all(test, tests_sim_world_a_b))]
mod building_discovery_services_tests;
#[cfg(all(test, tests_sim_world_a_b))]
mod building_fatal_lifecycle_tests;
#[cfg(all(test, tests_sim_world_a_b))]
mod building_power_roster_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod crash_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod damage_consequence_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod drone_rocking_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod engineer_building_repair_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod engineer_power_consumer_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod finite_ammo_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod fly_height_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod gap_generator_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod gap_supercharge_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod gsi_04_18_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod house_ai_activation_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod jumpjet_infantry_tests;
#[cfg(any(test, feature = "test-support"))]
mod lifecycle_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod mastermind_overload_tests;
#[cfg(all(test, tests_sim_world_p_s))]
mod projectile_degenerates_tests;
#[cfg(all(test, tests_sim_world_p_s))]
mod projectile_trailer_tests;
#[cfg(all(test, tests_sim_world_p_s))]
mod squid_grapple_tests;
#[cfg(all(test, tests_sim_world_p_s))]
mod suicide_fire_tests;
#[cfg(any(test, feature = "test-support"))]
pub use lifecycle_tests::common_raw_terrain_cell as common_raw_test_terrain_cell;
#[cfg(all(test, tests_sim_world_c_o))]
mod overlay_explodes_tests;
#[cfg(all(test, tests_sim_world_t_z))]
mod team_script_vm_tests;
#[cfg(all(test, any(tests_sim_world_t_z, tests_sim_trigger)))]
pub(in crate::sim) mod voxel_meteor_tests;
#[cfg(all(test, tests_sim_world_t_z))]
mod voxel_water_expiry_tests;

pub(crate) use crash::CrashLatch;
pub(crate) use display_registry::entity_layer;
pub use lifecycle::LifecycleOutput;
pub(crate) use lifecycle::object_get_coords_cell;
pub use lifecycle::{
    BuildingLight, ConcealOutcome, ObjectLifecycle, PlacementEvidence, RemovalFacts, RevealOutcome,
    RevealPosition, RevealRequest, TechnoDiscoveryHistory, TerminalLifetime, UninitContext,
};
#[cfg(any(test, feature = "test-support"))]
pub use lifecycle::{LifecycleTestEvent, RevealFailure};
pub(crate) use load_object_lifecycle::LoadObjectLifecycle;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use load_object_lifecycle::LoadOverlayHandle;
pub use load_object_lifecycle::LoadOverlayLifecycleError;
pub(crate) use logic_vector::{LogicMembership, LogicVector};
pub(crate) use object_entry::{EntryFacts, FootEntryReceiver};
#[cfg(any(test, feature = "test-support"))]
pub use substrate::DeferredDeleteQueue;
pub(crate) use substrate::{DeferredDeleteTicket, ObjectKind, ObjectSubstrate};
pub use substrate::{EnterOrderCounter, StableIdCursor};
pub(crate) use world_spawn::{CrushableFacts, MoverFacts, TypeFacts};
pub use world_spawn::{GeneratedTechnoInitError, GeneratedTechnoInitTable};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::map::entities::EntityCategory;
#[cfg(any(test, feature = "test-support"))]
use crate::map::houses::HouseAllianceMap;
use crate::map::overlay::OverlayEntry;
use crate::map::playfield::PlayfieldBounds;
use crate::map::resolved_terrain::{
    RealCellBridgeFlags0x1180, ResolvedTerrainGrid, SavedCellLandValues, SharedCellDummy,
};
use crate::rules::locomotor_type::SpeedType;
use crate::rules::object_type::ObjectType;
use crate::rules::ruleset::RuleSet;
use crate::sim::animation;
use crate::sim::bridge_state::BridgeRuntimeState;
#[cfg(any(test, feature = "test-support"))]
use crate::sim::combat::combat_weapon::WeaponSlot;
use crate::sim::command::{Command, CommandEnvelope};
use crate::sim::components::{AnimClassSpawnDescriptor, DriveCoord, Position};
use crate::sim::dirty_cells::DirtyCells;
use crate::sim::entity_store::EntityStore;
use crate::sim::house_diplomacy::HouseAlliances;
use crate::sim::house_state::HouseState;
use crate::sim::house_tracking::HouseTracking;
use crate::sim::houses::Houses;
use crate::sim::intern::InternedId;
use crate::sim::intern::StringInterner;
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::native_identity::NativeUniqueIdCursor;
use crate::sim::occupancy::OccupancyGrid;
use crate::sim::ore_growth::OreGrowthConfig;
use crate::sim::ore_growth::OreGrowthState;
use crate::sim::overlay_grid::{
    OverlayGrid, WallDamageTransactionHost, WallDirtyStep, WallPointerTarget,
    damage_wall_overlay_with_runtime_host, recalc_overlay_passability,
};
use crate::sim::passenger;
use crate::sim::pathfinding::PathGrid;
use crate::sim::pathfinding::terrain_speed;
use crate::sim::pathfinding::zone_incremental::{
    PackedZoneCoord, ZoneRepairKind, repair_zone_cell,
};
use crate::sim::pathfinding::zone_map::ZoneGrid;
use crate::sim::power_system::PowerStates;
use crate::sim::power_system::{self, PowerState};
use crate::sim::production::{self, ProductionState};
use crate::sim::projectile::ProjectileStore;
use crate::sim::projectile::{
    Projectile, ProjectileBridgeCrossing, ProjectileCollisionResponse, ProjectileCoord,
    projectile_bridge_crossing,
};
use crate::sim::radar::{RadarEventRequest, RadarEventType};
use crate::sim::rng::{MainRng, SimRng, SimRngLogicalState, SimRngLogicalView};
use crate::sim::scenario_session::ScenarioSession;
use crate::sim::smudge_grid::SmudgeGrid;
use crate::sim::team_script_vm::TeamScriptVm;
use crate::sim::terrain_object::TerrainObjectStore;
use crate::sim::trigger_runtime::{TriggerEffect, TriggerRuntime};
use crate::sim::vision::{self, FogState};
use crate::util::fixed_math::SimFixed;

/// Test fixtures' seed. Real launches negotiate a per-match seed through
/// `ScenarioDescriptor`, and only test builds can construct with this value.
#[cfg(any(test, feature = "test-support"))]
const DEFAULT_SIM_SEED: u64 = 0x5EED_CAFE_D15E_A5E5;

/// How long a fired-at FPS target stays "recent" for rally fire coordination.
/// Local-only state (`fps_recent_target`), never serialized or hashed.
pub(crate) const FPS_RECENT_TARGET_TICKS: u64 = 90;

/// Result of one deterministic simulation tick.
#[derive(Debug, Clone, Copy)]
pub struct TickResult {
    pub tick: u64,
    /// Whether the late frame/tick commit and pending-delete drain ran.
    /// Victory, defeat, quit, and connection-loss exits leave this false.
    pub frame_committed: bool,
    pub executed_commands: usize,
    /// The state hash after this frame, on the frames
    /// [`Simulation::hash_state_every`] selects and on every frame that ends
    /// the match (`frame_committed` false); `None` on the others.
    pub state_hash: Option<u64>,
    /// This call latched the natural win/loss score snapshot before hashing.
    pub terminal_score_finalized: bool,
    pub spawned_entities: bool,
    /// A structure was destroyed (combat, sell, crush); the frame finalizer
    /// rebuilds navigation to unblock the footprint.
    pub destroyed_structure: bool,
    /// An entity's owner changed (garrison reconciliation, engineer capture).
    /// The atlases learn of it from [`Simulation::take_looks`].
    pub ownership_changed: bool,
    /// Bridge state changed this tick. Mutation owners publish navigation at
    /// their synchronous reader boundary; the frame finalizer also rebuilds
    /// the projection before committing the frame for subsequent ticks.
    pub bridge_state_changed: bool,
}

/// What [`Simulation::take_looks`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedLooks {
    /// Entities stored since, or given a new owner, type or disguise.
    pub entities: crate::sim::Touched,
    /// Anims stored since, or given a new colour remap or type.
    pub anims: crate::sim::Touched,
}

/// The master spine retains its admitted command batch for the live recorder.
/// Fixture callers can consume the tick without draining presentation queues.
#[derive(Debug)]
pub(crate) struct MasterFrameOutput {
    tick: TickResult,
    admitted_commands: Vec<CommandEnvelope>,
    network_failure: Option<crate::sim::command_queue::ChecksumMismatch>,
    network_waiting: bool,
    outcome_waiting: bool,
}

impl MasterFrameOutput {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn into_tick(self) -> TickResult {
        self.tick
    }
}

/// Saved continuation after the CRC modal. This is control state, not a
/// second command queue: DoList retains the original bytes and processed bits.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct NetworkFailureContinuation {
    failure: crate::sim::command_queue::ChecksumMismatch,
    tick_ms: u32,
    frame: FrameCompletion,
}

// Explicit variants keep the continuation describable by the binary snapshot
// schema. Its layout fingerprint rejects snapshots with the earlier shape.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
enum FrameContinuation {
    Checksum(NetworkFailureContinuation),
    Interrupted(NetworkInterruptionContinuation),
    Waiting(NetworkWaitContinuation),
    Outcome(HouseOutcomeContinuation),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct HouseOutcomeContinuation {
    cursor: house_defeat::HouseOutcomeCursor,
    tick_ms: u32,
    frame: FrameCompletion,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct NetworkInterruptionContinuation {
    interruption: NetworkInterruption,
    tick_ms: u32,
    frame: FrameCompletion,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct NetworkWaitContinuation {
    context: NetworkQueueContext,
    tick_ms: u32,
    frame: FrameCompletion,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct FrameCompletion {
    commands: Vec<CommandEnvelope>,
    execute_tick: u64,
    executed_commands: usize,
    spawned_entities: bool,
    destroyed_structure: bool,
    ownership_changed: bool,
    bridge_state_changed: bool,
}

enum FrameTailResult {
    Complete(bool),
    Checksum(crate::sim::command_queue::ChecksumMismatch),
    Interrupted(NetworkInterruption),
    Waiting(NetworkQueueContext),
    OutcomeWait(house_defeat::HouseOutcomeCursor),
}

/// One authoritative frame plus the transient facts emitted while producing it.
///
/// Channel order is preserved within each vector. The app owns cross-channel
/// presentation order; collecting this value only transfers ownership and does
/// not invent a single mixed event timeline.
#[derive(Debug)]
pub struct SimFrameOutput {
    /// Logic finished but Queue_AI is still waiting for transport/peer credit.
    pub network_waiting: bool,
    /// House4F860F/4F8736 is waiting for the process-owned Vox drain.
    /// No frame commit, later House visit or presentation frame ran yet.
    pub outcome_waiting: bool,
    /// Post-Logic suspension at Execute_DoList64CC61. Earlier effects stand;
    /// acknowledge the client modal, then resume the remaining frame tail once.
    pub network_failure: Option<crate::sim::command_queue::ChecksumMismatch>,
    admitted_commands: Vec<CommandEnvelope>,
    pub tick: TickResult,
    pub trigger_effects: Vec<TriggerEffect>,
    pub lifecycle_outputs: Vec<LifecycleOutput>,
    pub overlay_updates: Vec<OverlayEntry>,
    /// Coordinates whose overlay identity was erased this frame. Presentation
    /// drops their render entry; `overlay_updates` only ever upserts occupied
    /// cells and can never express a removal.
    pub overlay_removals: Vec<(u16, u16)>,
    pub sound_events: Vec<SimSoundEvent>,
    /// Prefix synchronously delivered at reached native handle boundaries.
    /// Other consumers still inspect the complete facts; audio takes the suffix.
    pub sound_events_delivered: usize,
    pub fire_events: Vec<SimFireEvent>,
    pub combat_lights: Vec<crate::sim::combat::CombatLightRequest>,
    /// Ordered axis writes from Bullet DetonateAtCoord; presentation owns the
    /// retained screen offset and applies these after Logic.
    pub screen_shake_updates: Vec<crate::sim::combat::ScreenShakeUpdate>,
    pub lighting_events: Vec<crate::sim::light_sources::LightingEvent>,
    /// The sync checksum this frame's multiplayer `Queue_AI` computed for
    /// the native history ring (retail fold plus VERA's money, health and
    /// trigger terms); `None` on single-player routes and on
    /// frames that terminated before the tail.
    pub multiplayer_checksum: Option<FrameSyncChecksum>,
}

/// One frame's multiplayer sync checksum, stamped with the pre-commit
/// native frame it describes (`Frame` when `0x00647684` runs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSyncChecksum {
    pub frame: u32,
    pub checksum: Result<
        crate::sim::multiplayer_checksum::MultiplayerChecksumFrame,
        crate::sim::multiplayer_checksum::MultiplayerChecksumError,
    >,
}

/// Which native `Queue_AI @ 0x00647260` body the frame tail runs. gamemd
/// selects it from GameMode through the jump table at `0x006475D8`: modes 0
/// (campaign) and 5 (skirmish) take the single-player body at `0x006474DC`;
/// modes 1..=4 call `Queue_AI_Multiplayer @ 0x006475F0`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CommandQueueRoute {
    #[default]
    SinglePlayer,
    Multiplayer,
}

impl SimFrameOutput {
    pub fn take_admitted_commands(&mut self) -> Vec<CommandEnvelope> {
        std::mem::take(&mut self.admitted_commands)
    }
}

/// Front-end admission lane for one Main_Tick call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickLane {
    /// Normal gameplay: local selection/session ingress before live Logic,
    /// then EventClass gameplay dispatch in the Main_Tick tail.
    Ordinary,
    /// LAN/WOL modal pump: service PerTickUpdate and the late tail only.
    NetworkModal,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HouseAiActivationOrderTestEvent {
    ProductionCompleted,
    HouseAngerDecay(InternedId),
    HouseActivation(InternedId),
    DefeatProcessed,
}

/// The alliance voices MakeAlly and MakeEnemy queue for the local House.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllianceEva {
    /// `EVA_AllianceFormed` (`0x008247E4`): the local House is one of the
    /// pair or allied with both.
    Formed,
    /// `EVA_EnemyAllianceFormed` (`0x008247CC`): any other client.
    EnemyFormed,
    /// `EVA_RequestingAlliance` (`0x008247B4`): the local House asked.
    Requesting,
    /// `EVA_AllianceRequested` (`0x0082479C`): the local House was asked.
    Requested,
    /// `EVA_AllianceBroken` (`0x00824808`).
    Broken,
}

impl AllianceEva {
    pub fn event(self) -> &'static str {
        match self {
            Self::Formed => "EVA_AllianceFormed",
            Self::EnemyFormed => "EVA_EnemyAllianceFormed",
            Self::Requesting => "EVA_RequestingAlliance",
            Self::Requested => "EVA_AllianceRequested",
            Self::Broken => "EVA_AllianceBroken",
        }
    }
}

/// The lines Ares 3.0 `10013E40` gives a captured tech building in place of
/// `0x0044840B..0x0044848F`: the old owner's player hears the type's
/// `LostEvaEvent` (default `EVA_TechBuildingLost`; `None` is silent) and
/// reads `Message.Lost`, the new owner's player hears `CaptureEvaEvent=`
/// and reads `Message.Capture` (`None`: an empty label prints nothing).
/// A game without Ares carries the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AresTechCaptureLines {
    pub lost_eva_event: Option<InternedId>,
    pub message_lost: Option<InternedId>,
    pub message_capture: Option<InternedId>,
}

/// What Ares FootClass_Destroyed (10049080, hook 0x4D98C0) and
/// BuildingClass_Destroyed_UnitLost (10013F10, hook 0x44D760) add to
/// [`SimSoundEvent::UnitLost`]. A game without Ares carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AresUnitLostLine {
    /// The victim type's `EVA.Lost`, spoken whether or not the event's
    /// `radar` is admitted.
    pub eva: InternedId,
    /// A Foot creates the radar event; a building creates none.
    pub radar_event: bool,
}


/// The native playback destination for a map-authored sound reference.
#[derive(Debug, Clone)]
pub enum TriggerSoundTarget {
    Centered,
    Eva,
    Coordinate { coordinate: DriveCoord, flags: u32 },
    Object { owner: u64, world: crate::sim::anim_class::AnimWorldCoord },
}

/// A sound event produced during simulation (combat, death, production).
/// Pure data — no audio library dependency. Drained by the app layer each frame.
#[derive(Debug, Clone)]
pub enum SimSoundEvent {
    TriggerAudio { reference: crate::rules::sound_ini::SoundReference, target: TriggerSoundTarget },
    /// PlanMgr638593 accepted an editing order; audio gates the local issuer.
    PlanningNodeAdded { owner: InternedId },
    /// TAction21 Execute6DD8B0 calls VoxQueueVoice752480 with its literal
    /// signed DialogList index, type2 and priority-1. The process audio
    /// catalog owns ordinal resolution; no cue-name guess enters simulation.
    TriggerEva { index: i32 },
    /// A pending acknowledgement owner's live AI reached Techno6F9EBB.
    /// The app owns the latch/handle; this fact preserves the actual visit.
    UnitVoiceVisit { owner: u64 },
    /// An admitted QueueVoice708D90 request, before any later positional
    /// cue. The sole audio owner latches it; only a reached Techno head drains.
    /// Keep the canonical name outside the gameplay identity interner.
    UnitVoiceRequested { owner: u64, sound_id: String },
    /// Techno destructor6F4607 destroys its voice handle before its owned
    /// Anims. The app discards both pending and playing voice identities.
    UnitVoiceDestroyed { owner: u64 },
    /// A deploy conversion copied the voice handle, pending and playing slots
    /// (`+0x4DC..+0x4F4`) to the object replacing `from` and emptied `from`'s:
    /// UnitClass::Deploy739971, BuildingClass::Mission_Selling44A0D4.
    UnitVoiceMoved { from: u64, to: u64 },
    /// Voc7509E0 on the object's handle (Building+6A0 for Construction).
    /// The existing app/audio handle owner performs looping updates and release.
    ObjectSoundStarted {
        owner: u64,
        sound_id: InternedId,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// Start/report sound on an object or animation handle. Keep the canonical
    /// sound name outside the gameplay interner: a Main-selected cue must not
    /// allocate an ID that changes later gameplay hashes or saved identities.
    AnimationStarted {
        anim_id: crate::sim::anim_class::AnimId,
        sound_id: String,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// Hard-stop the owner's handle, then optionally play StopSound. Anim
    /// destruction emits ObjectSoundReleased first so its Report plays out.
    AnimationStopped {
        anim_id: crate::sim::anim_class::AnimId,
        stop_sound_id: Option<InternedId>,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// `IncreaseGattlingStage`'s report (`VocClass::PlayAt @ 0x0070DFDD` on
    /// the techno's `+0x4A4` handle): start the stage weapon's loop, stopping
    /// any loop the handle held. `owner` is `combat::gattling::
    /// gattling_sound_owner(techno)`.
    GattlingLoop {
        owner: u64,
        sound_id: String,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// A stage-up's hard stop of that loop (`VocHandle::StopAndClear @
    /// 0x00405D40`).
    GattlingLoopStop { owner: u64 },
    /// A decay's or Limbo's release of that loop (`SoundEvent::Release @
    /// 0x00406060`): it stops repeating and plays out.
    GattlingLoopRelease { owner: u64 },
    /// `SoundEvent::Release @ 0x00406060` on an object's own sound handle
    /// (`FootClass+0x544` or `AnimClass+0x1A0`, keyed by object id). A one-shot
    /// plays out; an uncounted loop stops repeating. Anim UnInit4255D5 and
    /// scalar destructor4228E0 share this operation with Foot4D3677.
    ObjectSoundReleased { owner: u64 },
    /// FootLimbo4DB353 ->405FD0: stop repetition for any valid event, even
    /// a counted loop, and detach the handle. The current audio plays out.
    ObjectSoundDetached { owner: u64 },
    /// Native Fly AuxSound1/AuxSound2 at the phase callback world coordinate.
    AircraftPhase {
        sound_id: InternedId,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// An entity was destroyed — play its VoiceDie=/DieSound= at its
    /// Location (`0x0070213F..0x0070218B`, `0x007021A9..0x007021FB` copy
    /// `[obj+0x9C..0xA4]` for `VocClass::PlayAt 0x007509E0`).
    EntityDied {
        die_sound_id: String,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// An entity was crushed by a vehicle — play its CrushSound= (the squish).
    /// Normal crush teardown does not also enter the ordinary DieSound path.
    EntityCrushed {
        crush_sound_id: InternedId,
        /// The CRUSHER's Location, read before the victim dies:
        /// `UnitClass::Crush_Or_Prescatter_Cell @ 0x007416A0`
        /// (`0x007418AA..0x007418DC`, `[EDI+0x9C..0xA4]`) and
        /// `JumpjetLocomotionClass::State5_Crash @ 0x0054CA90`
        /// (`0x0054CCDE..0x0054CD14`).
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// DeploySound on infantry stance entry, successful unit-to-building
    /// conversion, or a building's undeploy start (Selling's UndeploysInto
    /// arm plays the building type's own `DeploySound=`).
    EntityDeployed {
        deploy_sound_id: InternedId,
        /// The deploying object's Location: Infantry Do_Action
        /// (`0x0051D94F..0x0051D9CA`), `UpdateSimpleDeployState @ 0x00739AC0`
        /// (`0x00739C86..0x00739CB9`), `UnitClass::Deploy @ 0x007393C0`
        /// (`0x00739A21..0x00739A54`, the MCV's) and `Mission_Selling @
        /// 0x00449C30` (`0x0044A9F9..0x0044AA38`, the building's north-west
        /// cell centre, not its foundation centre).
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// An infantry entity entered the Undeploying phase — play its UndeploySound=.
    EntityUndeployed {
        undeploy_sound_id: InternedId,
        /// The object's own Location: Infantry Do_Action
        /// (`0x0051D998..0x0051D9CA`), `UnitClass::Undeploy @ 0x00739CD0`
        /// (`0x00739E81..0x00739EB3`).
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// A building finished construction — play EVA "Construction complete".
    /// `type_id` is the factory's already-resolved completed product; the app
    /// names it in the optional accessibility text line. Transient event only:
    /// drained each frame, never a gameplay hash or persisted identity input.
    BuildingComplete {
        owner: InternedId,
        type_id: InternedId,
    },
    /// `HouseClass::Place_Production 0x004FB5C6..0x004FB644`: a unit left the
    /// factory of a human-controlled house. `EVA_UnitReady` plays for the
    /// local owner once its client admits `radar` (type 6). `type_id` is the
    /// held product the factory completed, carried for the optional text line.
    UnitComplete {
        owner: InternedId,
        radar: RadarEventRequest,
        type_id: InternedId,
    },
    /// One accepted HouseClass win/loss transition. The app resolves the
    /// local owner's faction-specific STANDARD EVA; this edge is transient so
    /// loading a mid-Savour snapshot cannot replay the announcement.
    MatchOutcome {
        owner: InternedId,
        kind: crate::sim::house_state::HouseOutcomeKind,
    },
    /// Global `[AudioVisual] SellSound=` for a successful wall-sale event.
    /// The EventClass receiver can differ from the wall owner. A unit's sale
    /// (`FootClass::On_Sold @ 0x004D9F70`) plays the same cue for its owner.
    WallSold { receiver: InternedId },
    /// A deploy command failed target placement validation.
    /// App layer gates this to the local human player and plays
    /// `EVA_CannotDeployHere`.
    CannotDeployHere { owner: InternedId },
    /// `FactoryClass::StartProduction` refused to queue a build
    /// (`0x004C9D3B..0x004C9D5F`): `[AudioVisual] ScoldSound=` when the house
    /// is the local player's.
    ProductionRefused { owner: InternedId },
    /// The PLACE event's Unlimbo succeeded (`HouseClass @ 0x004FB0E0`,
    /// `0x004FB236`; a wall's Unlimbo also returns 1 at `0x00440865`):
    /// `[AudioVisual] BuildingSlam=` centred at full volume when the house is
    /// the local player's (`0x004FB2CC..0x004FB314`). `building_type` is the
    /// placed building's type, whose Ares `SlamSound` replaces the cue.
    BuildingPlaced {
        owner: InternedId,
        building_type: InternedId,
    },
    /// A chrono teleport happened — play the resolved warp sound at this position.
    /// Sim emits two of these per warp: one at the departure Location with the
    /// unit's `ChronoOutSound=` (`0x0071960A..0x0071962C`, Chronosphere state
    /// 2 `0x007198CE`), one at the arrival Location, after SetHeight(0) and
    /// Mark(DOWN), with its `ChronoInSound=` (`0x007196EE..0x00719710`, state
    /// 5 `0x00719A70`).
    ChronoTeleport {
        sound_id: InternedId,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// `TechnoClass::StartUncloaking @ 0x007036C0` accepted an arg-zero
    /// state-1/2 transition and called positional `VocClass::PlayAt @
    /// 0x007509E0` with `[AudioVisual] CloakSound` at the Techno world coord.
    CloakSound {
        sound_id: String,
        rx: u16,
        ry: u16,
        sub_x: SimFixed,
        sub_y: SimFixed,
        world_z_leptons: i32,
    },
    /// `UnitClass::PerCellProcess @ 0x0073B036..B04D`: a crusher flattened the
    /// overlay under it and played the overlay type's `CrushSound=`
    /// (`OverlayTypeClass+0x1F0`) positionally at its own coordinates.
    WallCrushed {
        sound_id: String,
        rx: u16,
        ry: u16,
        sub_x: SimFixed,
        sub_y: SimFixed,
        world_z_leptons: i32,
    },
    /// `VocClass::PlayAtPos @ 0x00750920` of a rules-named sound, centred
    /// (`0x2000`), full volume (`1.0f`), without an owner handle. Walk's
    /// exhausted-retry branch 0x0075B085..0x0075B0B0 requests ScoldSound this
    /// way. Evidence: `tools/spatial_oracle/foot_scold_latch.{py,json,md}`.
    VocCentered { sound_id: String },
    /// The same centred `0x00750920` call with a raw SOUNDMD ordinal: team
    /// script action 25 (`0x006E9901`). The process catalog resolves it;
    /// -1 or an unknown ordinal plays nothing (`0x0075093B`).
    VocCenteredIndex { index: i32 },
    /// `VocClass::PlayAt @ 0x007509E0` of a rules-named sound at an object's
    /// Location: the mind-control capture, release and overload sounds.
    /// `audible_to` names the houses a `HouseClass::IsHumanPlayer
    /// @ 0x0050B6F0` gate admits (the local player must own one of them; the
    /// app resolves it); `None` plays for everyone.
    VocAt {
        sound_id: String,
        audible_to: Option<[InternedId; 2]>,
        rx: u16,
        ry: u16,
        sub_x: SimFixed,
        sub_y: SimFixed,
        world_z_leptons: i32,
    },
    /// VocClass::PlayAtCoord750E20 retains the full signed native coordinate
    /// and owns its playback handle independently of the source object.
    VocAtCoord {
        sound_id: String,
        coordinate: DriveCoord,
        flags: u32,
    },
    /// VocClass750F40 detaches independent coordinate requests whose flags
    /// overlap and whose full signed XYZ equals the supplied coordinate.
    VocStopAtCoord { coordinate: DriveCoord, flags: u32 },
    /// `TechnoClass::AI_Update @ 0x006FA054..0x006FA145` crossed a rank.
    ///
    /// Native plays `[AudioVisual] UpgradeVeteranSound=`/`UpgradeEliteSound=`
    /// positionally at the object (`VocClass::PlayAt @ 0x007509E0`) and the
    /// `EVA_UnitPromoted` voice (`0x00752700`), both only when
    /// `HouseClass::IsHumanPlayer @ 0x0050B6F0` holds for the owner — in a
    /// skirmish that is `owner == the local player`, which the app resolves.
    /// `sound_id` is `None` when the rules key is absent or empty (native's
    /// invalid Voc index is silence).
    /// `type_id` is the promoted object's already-resolved type reference; the
    /// app names it in the optional accessibility text line. Transient event
    /// only: drained each frame, never a gameplay hash or persisted identity.
    UnitPromoted {
        owner: InternedId,
        sound_id: Option<InternedId>,
        type_id: InternedId,
        /// The object's Location (`0x006FA092..0x006FA0BC`,
        /// `0x006FA0FF..0x006FA12A`); with Ares, its Transporter's when it
        /// rides in one (UpdateVeterancy10046D2F..10046D40).
        world: crate::sim::anim_class::AnimWorldCoord,
        /// Ares `EVA.VeteranPromoted`/`EVA.ElitePromoted`
        /// (VoxClass::PlayIndex at10046D54); `None` is the silent -1 index.
        /// Read only when Ares plays; the stock event carries `None`.
        eva: Option<InternedId>,
    },
    /// A building / harvester admitted a damage or first Temporal-head warning.
    /// For the local owner the app admits `radar` (type 3 base / type 4 miner) on its client
    /// event array; that result is native's only rate limit on the EVA voice.
    UnderAttack {
        rx: u16,
        ry: u16,
        owner: InternedId,
        miner: bool,
        radar: RadarEventRequest,
    },
    /// `HouseClass::NotifyUnderAttack @ 0x004F93E0`, non-local branch
    /// (`0x004F955D..0x004F95B3`): a building of a house that lists `owner`
    /// (a human house) as its ally admitted a warning. Once the listener's
    /// client admits `radar` (`CreateRadarEvent(0x10, cell)`):
    /// `EVA_OurAllyIsUnderAttack` plus the `BaseUnderAttackSound` siren, both
    /// for `owner`.
    AllyUnderAttack {
        owner: InternedId,
        radar: RadarEventRequest,
    },
    /// `TechnoClass::Death_Announcement @ 0x004D98C0` fired for a unit of
    /// `owner` (a human house) that is not `Spawned=`. The app plays
    /// `EVA_UnitLost` for the local owner once its client admits `radar`
    /// (`CreateRadarEvent(7, cell)`, 8-cell dedupe). `type_id` is the dead
    /// techno's own interned type, resolved at the death site; transient.
    UnitLost {
        owner: InternedId,
        radar: RadarEventRequest,
        type_id: InternedId,
        /// The Ares announcement, when Ares plays: the app then speaks its
        /// line instead, whatever `radar` answers. `None` is the stock event.
        ares: Option<AresUnitLostLine>,
    },
    /// A `PlayEVA` line native speaks only for the player's house: the
    /// `HouseClass::Update` advice (`EVA_InsufficientFunds` `0x004F8BA0`,
    /// `EVA_LowPower` `0x004F8D14`), the depot's empty wallet, the crate
    /// upgrades and the Robot Tank lines (`sim::powered_unit`). `event` is
    /// the `evamd.ini` section name; the app applies the local-owner test.
    HouseEva {
        owner: InternedId,
        event: &'static str,
    },
    /// `BuildingClass::Mission_Selling @ 0x00449C30`'s completing stage-2 visit
    /// (`0x00449CC1..0x00449CE5`, once the pack-up animation has set
    /// `+0x6DD`): `TechnoClass+0x41A` (owner is the local player) and no
    /// `UndeploysInto=` (`Type+0x408`) — an undeploying building stays
    /// silent. Each removed upgrade uses the same event at
    /// `0x0044AB22..0x0044AB36`. App plays `EVA_StructureSold`. `type_id`
    /// names the building that was sold (or whose upgrade was removed); the
    /// emit site already resolved it. Transient accessibility fact only.
    StructureSold {
        owner: InternedId,
        type_id: InternedId,
    },
    /// A sale order's click (`BuildingClass::Sell_Back @ 0x00447110`:
    /// `VocClass::PlayAtPos` of `[AudioVisual] GenericClick=`) for the
    /// owner's player (`HouseClass::IsHumanPlayer @ 0x0050B6F0`; the app
    /// resolves it).
    SellClick { owner: InternedId },
    /// `BuildingClass::ToggleRepair @ 0x00446FF0` (`0x004470B7`): repair
    /// switched on while `Health != Type.Strength` (`0x00447059`) and the
    /// owner is the local player (`0x004470A4 CALL 0x0050B6F0`). App plays
    /// `EVA_Repairing` for the local owner. Depot MissionRepair44C507 emits
    /// the same request when its first paid service step starts. `type_id` is
    /// the building being repaired (ToggleRepair) or the depot that began the
    /// service (MissionRepair); both are already resolved at the emit site.
    /// Transient accessibility fact only.
    Repairing {
        owner: InternedId,
        type_id: InternedId,
    },
    /// MissionRepair reaches CreateRadarEvent8 after a service completes.
    /// Hospital44B93F already admits House50B6F0; depot44BD96 leaves the
    /// local-owner+41A gate to the app. Both use its existing radar admission
    /// before EVA_UnitRepaired.
    UnitRepaired {
        owner: InternedId,
        owner_admitted: bool,
        radar: RadarEventRequest,
    },
    /// `BuildingClass::ChangeOwner @ 0x00448260` announce block
    /// (`0x004483C0..0x0044848F`) for an engineer capture
    /// (`InfantryClass::PerCellProcess 0x00519F79 PUSH 1` = announce). Native
    /// gate: the OLD or the NEW owner is the local player (`0x004483C6` /
    /// `0x004483D1 CALL 0x0050B6F0`), the new owner's type not
    /// `MultiplayPassive` (`0x004483E1`). `tech_building` is `NeedsEngineer=`
    /// (`Type+0x1552`, `0x00448401`): clear → `CreateRadarEvent(10, cell)`
    /// (`0x00448472 MOV ECX,0xA`) and, when accepted, `EVA_BuildingCaptured`
    /// (`0x0044848A`); set → `EVA_TechBuildingLost` for a local OLD owner
    /// (`0x00448415`, ECX = `this->Owner`) and the type's `CaptureEvaEvent=`
    /// (`Type+0x1554`, `0x00448459 QueueVoice`) for a local NEW owner. The
    /// sim cannot see the local player: it emits for any human-controlled
    /// side and the app applies the local test. `radar` is the type-10
    /// request of an ordinary building; a tech building reaches none.
    BuildingCaptured {
        old_owner: InternedId,
        new_owner: InternedId,
        tech_building: bool,
        radar: Option<RadarEventRequest>,
        capture_eva_event: Option<InternedId>,
        /// Ares 3.0 `BuildingClass_ChangeOwnership_Tech @ 10013E40` (hook
        /// `0x0044840B`) replaces the tech building's block with these when
        /// Ares plays; otherwise the default.
        ares_tech: AresTechCaptureLines,
    },
    /// `BuildingClass::Infiltrate @ 0x004571E0`'s announcements
    /// (`sim::spy_infiltration`). When the building's owner or the spy's
    /// house is the local player (`0x004571FE`, `0x0045720E`, both
    /// `0x0050B6F0`), `CreateRadarEvent(9, cell)` runs (`0x0045722F`), and
    /// its answer gates most of the lines `effect` picks
    /// (`eva_producers::infiltration_eva_events`). The sim cannot see the
    /// local player: it emits when either side is human-controlled and the
    /// app applies the local test.
    BuildingInfiltrated {
        owner: InternedId,
        infiltrator: InternedId,
        effect: crate::sim::spy_infiltration::InfiltrationEffect,
        radar: RadarEventRequest,
    },
    /// `SuperClass::AI_Ready @ 0x006CBCA0` (`0x006CBE63`): the charge
    /// expired and `+0x6F` (IsReady) was set (`0x006CBDCC`); the announce
    /// argument is `house == PlayerPtr` (`0x004F8E42..0x004F8E47` in
    /// `HouseClass::Update`). `sw_type` is the `[SuperWeaponTypes]` section;
    /// the app maps its `Type=` onto the `*Ready` line through the
    /// `0x006CBDE6` jump table (`0x006CBEA8`).
    SuperWeaponReady {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// `HouseClass @ 0x0050AF10` (label `HouseClass__Update_Owned_Supers`):
    /// a granted Super's hold changed (`SuperClass::Suspend @ 0x006CB4D0`
    /// returned true) or it was lost (`SuperClass @ 0x006CB7B0` returned
    /// true). For the player's house native then clears the selected Super
    /// (`0x008809A0`) when it is this one (`0x0050B181..0x0050B190`); the app
    /// applies that local-owner half.
    SuperWeaponStatusChanged {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// `BuildingClass::OnConstructionComplete @ 0x00445F80`
    /// (`0x004468AD..0x00446995`): a building whose type carries
    /// `SuperWeapon=` finished building up. Native speaks only when the owner
    /// is not the local player (`0x004468B3`), not allied with it
    /// (`0x004468CD IsAlliedWith(PlayerPtr)`), `[0xA8B538] == 0` (local
    /// player not defeated, `0x004468DA`), `GameMode != 0` (`0x004468E7`),
    /// and the type's `AuxBuilding=` is absent or owned by the building's
    /// owner (`0x0044692E CountOwnedInstances`); the line comes from the
    /// `[SuperWeaponTypes]` list index (`0x00446948` table at `0x00446FC0`).
    /// The app applies the listener gates and the table.
    SuperWeaponDetected {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// `HouseClass::MPlayer_Defeated @ 0x004FC0B0` defeated a non-observer
    /// House (`0x004FC26F` local, `0x004FC34D` remote; a remote
    /// `MultiplayPassive` House never gets here, `0x004FC317`). The app posts
    /// `TXT_PLAYER_DEFEATED` with the House's UI name and plays
    /// `EVA_YouHaveLost` for the local House, `EVA_PlayerDefeated` otherwise.
    PlayerDefeated { house: InternedId },
    /// MakeAlly or MakeEnemy changed `owner`'s alliance with `other` outside
    /// initialization (`sim::house_diplomacy`). With `line`, the app posts
    /// `TXT_HAS_ALLIED` / `TXT_AT_WAR` (owner, other) in the owner's
    /// HouseType colour; `eva` is the local client's voice, if any.
    AllianceChanged {
        owner: InternedId,
        other: InternedId,
        formed: bool,
        line: bool,
        eva: Option<AllianceEva>,
    },
    /// ForceShield Launch6CD176 plays StartSound before its blackout/curtain
    /// receivers. The later SuperWeaponLaunched owns only that case's local
    /// selection/Ready-line cleanup; the original signed deck is retained.
    SuperWeaponActivation {
        sw_type: InternedId,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// A superweapon fired. `sw_type` is the interned `[SuperWeaponTypes]`
    /// section name of the launched weapon — the discriminator the app layer
    /// needs to pick the cue, and the same object gamemd switches on.
    ///
    /// `SuperClass::Launch @ 0x006CC390` switches on `*(param_1[10] + 0xB4)`,
    /// the launched `SuperWeaponTypeClass`'s `Type=` index, and each case
    /// plays its own cue: nothing at all for `ChronoSphere`, `ParaDrop`,
    /// `AmerParaDrop` and `SpyPlane`; an EVA line only for `IronCurtain`
    /// (`0x006CCF21`), `LightningStorm` (`0x006CCD81`) and `ChronoWarp`
    /// (`0x006CCD03`); a positional `[AudioVisual]` cue only for `ForceShield`
    /// (`0x006CD176`, from the *type's* own `StartSound=`) and `PsychicReveal`
    /// (`0x006CD7BF`); and both for `MultiMissile`, `PsychicDominator` and
    /// `GeneticConverter`. Carrying the type rather than a per-case flag is
    /// what lets the app read both the case index and `StartSound=` off one
    /// object, as `param_1[10]` does. ForceShield carries its activation
    /// through SuperWeaponActivation at the original earlier call site.
    SuperWeaponLaunched {
        owner: InternedId,
        sw_type: InternedId,
        /// Where the positional cue plays, always over the target cell; each
        /// launch case names its own coordinate. Cases with no positional
        /// cue carry the target cell's centre at Z 0, which nothing reads.
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// A `CreateRadarEvent` with no local-player test and no sound, on every
    /// client: each admits it on its own radar. Type 13 from
    /// `SuperClass::Launch` case 1 (`0x006CCF2F`), case 4 (`0x006CC4BE` at
    /// the Chronosphere's source, `0x006CC4D2` at its target), case 7
    /// (`0x006CCDD7`), a storm's start (`0x00539F89`) or a `NUKE` warhead's
    /// impact (`BulletClass::AI`, `0x00467EA7`); type 12 from a computer
    /// house's `RevealToAll=` building opening (`0x004468A8`).
    RadarEvent { radar: RadarEventRequest },
    /// A Lightning Storm started (`LightningStorm::Start @ 0x00539EB0`'s
    /// undeferred half) under `[General] LightningPrintText=` (`0x0053A014`;
    /// without it nothing is pushed): every client plays `StormSound` centred
    /// (`0x0053A044`) and posts `TXT_LIGHTNING_STORM` in the player's colours
    /// (`0x0053A076`). On retail data (`LightningDeferment=250`) this trails
    /// the launch's EVA line by the whole countdown.
    LightningStormBegan,
    /// A deferred Lightning Storm's countdown reached a multiple of 225
    /// (`LightningStorm::Process @ 0x0053AAD7`) under `LightningPrintText=`
    /// (`0x0053AAE9`; without it nothing is pushed): every client speaks
    /// `EVA_LightningStormCreated` (`0x0053AB11`) and posts
    /// `TXT_LIGHTNING_STORM_APPROACHING` (`0x0053AB40`).
    LightningStormApproaching,
    /// `owner`'s Lightning Storm was refused because a storm rages or counts
    /// down (`SuperClass::ClickFire @ 0x006CBAA7..0x006CBAC7`). The client
    /// whose player owns it (Fire_SW passes `this == PlayerPtr`,
    /// `0x004FAE8E`) posts `Msg:LightningStormActive`
    /// (`LightningStorm::PrintMessage @ 0x0053AE00`).
    LightningStormRefused { owner: InternedId },
    /// `owner`'s Psychic Dominator was refused because one is active
    /// (`0x006CBAD6..0x006CBAF6`). The client whose player owns it posts
    /// `Msg:DominatorActive` (`PsyDom::PrintMessage @ 0x0053B410`).
    PsychicDominatorRefused { owner: InternedId },
    /// A paid superweapon was ready but its House wallet cannot cover the
    /// configured cost. Only the owning client presents the configured EVA.
    SuperWeaponInsufficientFunds {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// First occupant entered a CanBeOccupied building (cargo 0→1).
    /// Owner is the building owner at AddGarrisonOccupant time; civilian
    /// ownership transfer is reported separately from building reconciliation.
    /// App layer plays EVA_StructureGarrisoned if owner is local human.
    /// `type_id` is the occupied building, already resolved at the emit site.
    StructureGarrisoned {
        owner: InternedId,
        type_id: InternedId,
    },
    /// CheckAutoSellOrCivilian458200 abandoned an empty map garrison.
    /// House50B6F0 already admitted the old owner. The sound precedes radar
    /// admission; EVA plays only when CreateRadarEvent accepts the request.
    StructureAbandoned {
        owner: InternedId,
        radar: crate::sim::radar::RadarEventRequest,
        /// The abandoned building, already resolved at the emit site.
        type_id: InternedId,
    },
    /// First-occupant SFX from rulesmd [AudioVisual] BuildingGarrisonedSound.
    /// Positional cue gated on owner == local human, at the occupant's
    /// GetCoords (vt+0x48 on the infantryman, `0x005229C6..0x005229E0`).
    BuildingGarrisonedSfx {
        owner: InternedId,
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// Tank-bunker walls-up cue — emitted on install. App resolves to
    /// [AudioVisual] BunkerWallsUpSound (retail "TankBunkerUp"), at the
    /// bunker's Location (`BuildingClass::UpdateBunker @ 0x00458E50` state 5,
    /// `0x0045934A..0x0045936F`).
    BunkerWallsUp {
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// Tank-bunker walls-down cue — emitted on normal exit / clear teardown.
    /// App resolves to [AudioVisual] BunkerWallsDownSound (retail "TankBunkerDown"),
    /// at the bunker's Location (`ClearBunker @ 0x00459470`,
    /// `0x004594A2..0x004594C8`; `EmptyBunker @ 0x004595C0`,
    /// `0x004595E7..0x0045960D`).
    BunkerWallsDown {
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// A paratrooper left the paradrop plane (`AircraftClass::Drop_Payload`
    /// plays `[AudioVisual] ChuteSound=` at the plane's Location,
    /// `0x00415E21`).
    ChuteSound {
        world: crate::sim::anim_class::AnimWorldCoord,
    },
    /// An engineer entered a `BridgeRepairHut` and triggered bridge repair.
    /// Played at the hut BUILDING's Location, NOT the engineer's
    /// (`InfantryClass::PerCellProcess`, `0x00519BCE..0x00519C02`, on the
    /// building `Look_up_building_in_cell @ 0x0047C520` found at
    /// `0x00519B20`). App layer plays the
    /// spatial `[BridgeRepaired]` sound for everyone in range, gated on
    /// `rules.bridge_rules.repair_sound.is_some()`. `radar` is present when
    /// native House50B6F0 passed; the EVA line then waits on the client's
    /// non-drawing type-14 radar event creation/dedup gate.
    BridgeRepaired {
        world: crate::sim::anim_class::AnimWorldCoord,
        radar: Option<RadarEventRequest>,
    },
    /// Ares SPECIAL_PLACE10038ECA..10038EE0: automatic selection for a
    /// manual event failed. Only the owning client prints Message.CannotFire;
    /// its existing message-list transport owns the insert sound.
    AresSuperWeaponRefused {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// Common Ares Launch10033201..10033242: Ready queue cleanup after FX.
    /// With `message`, every client also prints the type's Message.Launch
    /// (10033153), which a handler's NoMessage Flag skips. `sw_type` is the
    /// type whose SWTypeExt the Launch read (a PostClick Super's source); a
    /// handler whose Flags hold both NoMessage and NoCleanup sends none.
    AresSuperWeaponFinished {
        owner: InternedId,
        sw_type: InternedId,
        message: bool,
    },
    /// Common Ares Launch10032FC3: every client plays `sw_type`'s
    /// `EVA_Activated` (the PostClick source's for a PostClick Super),
    /// unless the handler's Flags hold NoEVA.
    AresSuperWeaponActivatedEva { sw_type: InternedId },
    /// A new type's AbortFire refused a click (SW_PsychicDominator
    /// 10070780): the owner's client prints the type's `Message.Abort`.
    AresSuperWeaponAborted {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// A type-13 radar event only the clients whose player `owner` counts as
    /// an ally see (SW_NuclearMissile::Activate 10072FF0: "allies can see
    /// the target location before the enemy does").
    AresAlliedRadarEvent {
        owner: InternedId,
        radar: RadarEventRequest,
    },
    /// Ares SuperClass_Update_DrainMoney100358A0 refused a draining Super's
    /// money for a ControlledByHuman House: every client plays
    /// EVA.InsufficientFunds and prints the label in the player's colour.
    AresSuperWeaponDrainRefused {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// A new type's deferred activation (UnitDelivery's state machine
    /// Update10075DE0, the Ares Lightning Storm's start 10036B00): every
    /// client prints Message.Activate.
    AresSuperWeaponActivated {
        owner: InternedId,
        sw_type: InternedId,
    },
    /// An Ares Lightning Storm's countdown reached a multiple of 225 under
    /// `Lightning.PrintText` (hook 53A6CF, 10037330): every client prints
    /// the type's Message.Launch, with no EVA line.
    AresLightningStormApproaching {
        owner: InternedId,
        sw_type: InternedId,
    },
}

impl SimSoundEvent {
    pub(crate) fn cloak_sound(sound_id: String, position: &Position) -> Self {
        Self::CloakSound {
            sound_id,
            rx: position.rx(),
            ry: position.ry(),
            sub_x: position.sub_x(),
            sub_y: position.sub_y(),
            world_z_leptons: Self::world_z_leptons(position),
        }
    }

    pub(crate) fn wall_crushed(sound_id: String, position: &Position) -> Self {
        Self::WallCrushed {
            sound_id,
            rx: position.rx(),
            ry: position.ry(),
            sub_x: position.sub_x(),
            sub_y: position.sub_y(),
            world_z_leptons: Self::world_z_leptons(position),
        }
    }

    pub(crate) fn voc_at(sound_id: String, position: &Position) -> Self {
        Self::voc_at_for(sound_id, None, position)
    }

    /// `VocClass::PlayAt @ 0x007509E0` at an object's Location (`+0x9C`),
    /// context 0.
    pub(crate) fn voc_at_location(
        sound_id: String,
        entity: &crate::sim::game_entity::GameEntity,
        terrain: Option<&ResolvedTerrainGrid>,
    ) -> Self {
        Self::VocAt {
            sound_id,
            audible_to: None,
            rx: entity.position.rx(),
            ry: entity.position.ry(),
            sub_x: entity.position.sub_x(),
            sub_y: entity.position.sub_y(),
            world_z_leptons: crate::sim::movement::ground_pose::object_location(entity, terrain).z,
        }
    }

    /// `VocClass::PlayAt @ 0x007509E0` for a source whose authoritative
    /// location is a retained world coordinate rather than raw Position.
    pub(crate) fn voc_at_world_coord(
        sound_id: String,
        coordinate: crate::sim::anim_class::AnimWorldCoord,
    ) -> Self {
        let (rx, ry, sub_x, sub_y, _) = coordinate.to_cell_sub_z();
        Self::VocAt {
            sound_id,
            audible_to: None,
            rx,
            ry,
            sub_x,
            sub_y,
            world_z_leptons: coordinate.z,
        }
    }

    pub(crate) fn voc_at_for(
        sound_id: String,
        audible_to: Option<[InternedId; 2]>,
        position: &Position,
    ) -> Self {
        Self::VocAt {
            sound_id,
            audible_to,
            rx: position.rx(),
            ry: position.ry(),
            sub_x: position.sub_x(),
            sub_y: position.sub_y(),
            world_z_leptons: Self::world_z_leptons(position),
        }
    }

    fn world_z_leptons(position: &Position) -> i32 {
        crate::sim::movement::ground_pose::position_world_coord(position).z
    }
}

/// The firer's own facing at the authoritative fire tick (the muzzle is
/// `SimFireEvent::fire_coord`).
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone)]
pub struct FireOriginSnapshot {
    pub facing: u8,
}

/// One shot, as combat resolved it at the authoritative fire tick. The world
/// constructs the shot's muzzle animation from it. Report playback uses the
/// separate, ordered `SimSoundEvent` stream at the retained `fire_coord`.
#[derive(Debug, Clone)]
pub struct SimFireEvent {
    /// Stable ID of the entity that fired.
    pub attacker_id: u64,
    /// Which weapon slot was used (Primary or Secondary).
    #[cfg(any(test, feature = "test-support"))]
    pub weapon_slot: WeaponSlot,
    /// Selected weapon section id.
    pub weapon_id: InternedId,
    /// Firing object's facing at the fire tick.
    #[cfg(any(test, feature = "test-support"))]
    pub facing: u8,
    /// Source facts from the fire tick, before burst/cooldown updates.
    #[cfg(any(test, feature = "test-support"))]
    pub origin_snapshot: FireOriginSnapshot,
    /// What was fired at — entity stable ID or ground cell coord.
    /// For projectile trajectory: Entity → look up entity position; Cell →
    /// use cell center as the destination.
    pub target: crate::sim::combat::TargetKind,
    /// Selected weapon report sound id, retained as shot metadata. Playback
    /// is submitted inline through `SimSoundEvent`, never replayed from here.
    pub report_sound_id: Option<InternedId>,
    /// The shot's fire coordinate in world leptons (`combat::fire_coord`): the
    /// bullet origin, the muzzle animation and the report sound share it.
    pub fire_coord: crate::sim::projectile::ProjectileCoord,
    /// `fire_coord.y` minus the firer coordinate's Y; a building's muzzle
    /// animation derives its `ZAdjust` from it.
    pub fire_offset_y: i32,
    /// The muzzle `AnimClass` type this shot constructs, if any: the weapon's
    /// `Anim=` by aim facing, or `OccupantAnim=` for an occupied building.
    pub muzzle_anim: Option<InternedId>,
    /// The firer is a building with occupants (native's `+0x408` count above
    /// zero), whichever weapon fired.
    pub occupied_building: bool,
    /// The firer's class: a building's flash is not attached to it.
    pub firer_category: EntityCategory,
}

#[cfg(any(test, feature = "test-support"))]
impl SimFireEvent {
    /// A primary-weapon shot by unit `attacker_id` from cell (0, 0), with no
    /// report, no muzzle animation and a zero fire coordinate.
    pub fn for_test(attacker_id: u64) -> Self {
        Self {
            attacker_id,
            weapon_slot: crate::sim::combat::combat_weapon::WeaponSlot::Primary,
            weapon_id: crate::sim::intern::test_intern("TESTWEAPON"),
            facing: 0,
            origin_snapshot: FireOriginSnapshot { facing: 0 },
            target: crate::sim::combat::TargetKind::Cell(0, 0),
            report_sound_id: None,
            fire_coord: crate::sim::projectile::ProjectileCoord::new(0, 0, 0),
            fire_offset_y: 0,
            muzzle_anim: None,
            occupied_building: false,
            firer_category: EntityCategory::Unit,
        }
    }
}

/// Named observations of the three native RNG authorities. Main is an owned
/// coherent boundary because retained playback may draw on another thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimulationRngViews<'a> {
    pub scenario: SimRngLogicalView<'a>,
    pub main: SimRngLogicalState,
    pub mapgen: SimRngLogicalView<'a>,
}

/// Owned logical RNG evidence used by the Rust pre-first-tick receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimulationRngState {
    pub scenario: SimRngLogicalState,
    pub main: SimRngLogicalState,
    pub mapgen: SimRngLogicalState,
}

fn deserialized_process_rng_placeholder() -> SimRng {
    SimRng::new(0)
}

fn deserialized_main_rng_placeholder() -> MainRng {
    MainRng::new(0)
}

fn every_frame() -> Option<std::num::NonZeroU64> {
    Some(std::num::NonZeroU64::MIN)
}

fn deserialize_scenario_rng_reset<'de, D>(deserializer: D) -> Result<SimRng, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // gamemd saves ScenarioClass as a raw block that includes Random at +0x218,
    // then immediately reseeds that embedded object with zero after reading it.
    // Consume the saved bytes to preserve our snapshot layout, but reproduce the
    // active load result instead of restoring the saved cursor.
    let _saved = <SimRng as serde::Deserialize>::deserialize(deserializer)?;
    Ok(SimRng::new(0))
}

/// Live 3D projectile fired in standalone FPS mode (unhashed, non-serialized).
#[derive(Debug, Clone)]
pub struct FpsBullet {
    pub shooter_id: u64,
    pub shooter_house: Option<InternedId>,
    pub shooter_owner: InternedId,
    pub logical_shooter_owner: InternedId,
    pub start_pos: [f32; 3],
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub projectile_name: String,
    pub damage: i32,
    pub warhead_name: String,
    pub warhead_id: InternedId,
    pub color: [f32; 3],
    pub is_beam: bool,
    pub is_electric: bool,
    pub is_prism: bool,
    pub is_dog_bite: bool,
    /// Stream-A melee shape (Brute smash / dog bite / Terror Drone). `None`
    /// for an ordinary ranged shot, including `BRUT`-spelled Brutes the old
    /// name table missed.
    pub melee_kind: Option<fps_specials_a::FpsMeleeKind>,
    pub is_repair: bool,
    pub is_explosive: bool,
    /// `Ctrl` force-fire: the shot may damage its own side (friends and their
    /// structures) and may target an allied entity at all.
    pub force_fire: bool,
    pub cell_spread: f32,
    pub gravity: f32,
    pub ticks_left: u16,
    pub max_range_sq: f32,
    /// Live entity the projectile steers toward (`None` for unguided shots).
    /// Resolved each tick so a missile follows a moving target.
    pub target_id: Option<u64>,
    /// World-space point the projectile steers toward when `target_id` is
    /// gone (or when the shot was aimed at terrain). Retained across ticks.
    pub target_pos: Option<[f32; 3]>,
    /// Maximum heading change per tick, in radians. `0.0` = unguided.
    pub homing_turn_rad: f32,
    /// Launch ticks flown on the initial pitch/pod flare before homing
    /// steering engages. Zero for shoulder-fired and air-to-ground shots.
    pub climb_ticks: u16,
    /// Constant cruise speed (world units/tick) held while homing.
    pub cruise_speed: f32,
    /// Ticks since spawn; drives `climb_ticks` and proximity arming.
    pub age_ticks: u16,
    /// Airburst radius for flak shells: detonate when this close to the
    /// tracked target. `0.0` disables the proximity fuse.
    pub proximity_fuse: f32,
}

/// Host container kind when a piloted entity enters Limbo inside a structure or transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FpsEmbarkedKind {
    Garrison,
    Bunker,
    Transport,
}

/// Per-shot guidance parameters for a curving/climbing `FpsBullet`.
#[derive(Debug, Clone, Copy)]
struct FpsHomingSpec {
    turn_rad: f32,
    climb_ticks: u16,
    cruise_speed: f32,
    proximity_fuse: f32,
}

/// `ROT=` body turn rate (TechnoType+0x71C, stored as `turret_rot`) clamped
/// to the retail unit range. `0` means "unset" and takes the light-vehicle
/// default rather than an instant snap.
fn fps_body_rot_from(obj: Option<&ObjectType>) -> u8 {
    match obj.map_or(5, |o| o.turret_rot) {
        rot if rot > 0 => rot.clamp(2, 24) as u8,
        _ => 6,
    }
}

/// Turret turn rate. Retail shares `ROT=` with the hull, so the turret gets a
/// faster derived rate that still spans several ticks and never snaps.
fn fps_turret_rot_from(obj: Option<&ObjectType>) -> u8 {
    let body = fps_body_rot_from(obj);
    (i32::from(body) * 2).clamp(4, 24) as u8
}

/// Whether a projectile name/weapon id belongs to the guided-missile family
/// (Orca Air-to-Surface, IFV/Aegis/Destroyer AA, deployed GGI `RedEye2`).
fn fps_is_homing_projectile(projectile: &str, weapon_id: &str) -> bool {
    let projectile = projectile.to_ascii_lowercase();
    let weapon_id = weapon_id.to_ascii_lowercase();
    [
        "missile",
        "seeker",
        "medusa",
        "redeye",
        "asmissile",
    ]
    .iter()
    .any(|needle| projectile.contains(needle) || weapon_id.contains(needle))
}

/// Summary telemetry read by the bottom-left FPS unit status card (ammo,
/// spawner bay stock, airfield/bay reload progress, harvester cargo, and
/// refinery funds).
#[derive(Debug, Clone, Copy, Default)]
pub struct FpsHudTelemetry {
    /// `(current, max, is_spawner_ordnance)` when the piloted unit tracks
    /// `Ammo=` rounds (`ORCA`/`BEAG`) or docked spawner slots (`CARRIER`/`DEST`/`V3`/`DRED`/`BSUB`).
    pub ammo: Option<(i32, i32, bool)>,
    /// `(cur, max, progress_0_to_1, active_docked_reload)` when an aircraft is
    /// RTB/rearming on an airfield pad OR a spawner slot is regenerating.
    pub rtb_reload: Option<(i32, i32, f32, bool)>,
    /// `(stored_credits, current_bales, max_bales)` for harvesters.
    pub miner_cargo: Option<(i32, i32, i32)>,
    /// `(house_credits, refinery_count)` shown for miners or refinery structures.
    pub treasury: Option<(i32, usize)>,
}

/// Active FPS aircraft Return-To-Base flight and per-round pad reload cooldown (`R`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct FpsAircraftRtbState {
    pub aircraft_id: u64,
    pub airfield_id: u64,
    pub target_cell: (u16, u16),
    /// Exact parking-slot center in world leptons (includes `DockingOffset0..3`).
    pub target_xy: [i32; 2],
    pub reload_cooldown_ticks: i32,
    pub reload_interval_ticks: i32,
}

/// Resolved 3D impact emitted when an FPS bullet strikes a target, building, or terrain.
#[derive(Debug, Clone, Copy)]
pub struct FpsImpactEvent {
    pub seq: u64,
    pub start_pos: [f32; 3],
    pub hit_pos: [f32; 3],
    pub target_id: Option<u64>,
    pub target_value: i32,
    pub target_kind: u8,
    pub hit_enemy: bool,
    pub killed: bool,
    pub damage_dealt: i32,
    pub color: [f32; 3],
    pub is_beam: bool,
    pub is_electric: bool,
    pub is_explosive: bool,
}

/// Directional damage event emitted when the FPS-controlled entity receives damage.
#[derive(Debug, Clone, Copy)]
pub struct FpsDamageTakenEvent {
    pub seq: u64,
    pub attacker_pos: Option<[f32; 3]>,
    pub damage: i32,
}

/// Unified result of one FPS `F`/`R` interaction key press across the Allied
/// (`fps_units_allied`) and Soviet/Yuri (`fps_units_sov_yuri`) adapters.
#[derive(Debug, Clone, Default)]
pub struct FpsInteractResult {
    /// The key was handled; the caller must not run its generic fallback.
    pub consumed: bool,
    /// Player-facing feedback for the message line.
    pub message: Option<String>,
    /// Optional `(start, end, colour, hostile)` world-space tracer.
    pub tracer: Option<([f32; 3], [f32; 3], [f32; 3], bool)>,
    /// A replacement entity the camera should attach to (deploy/board/coil).
    pub new_attached_id: Option<u64>,
    /// `(victim, damage, lethal)` when the adapter resolved a direct hit.
    pub target_damage: Option<(u64, i32, bool)>,
}

/// The game simulation - owns all authoritative game state.
/// `Clone` serves exactly one copy, through [`Simulation::presentation_copy`]:
/// the world without its objects that drawing reads beside the presentation
/// frame's records while a tick runs on the simulation thread
/// (docs/sim-thread.md). No authority is copied: gameplay owns the one live
/// world.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Simulation {
    /// String interner for owner/type_ref — zero-cost ID clones instead of heap Strings.
    pub(crate) interner: crate::sim::intern::StringInterner,
    /// Runtime TechnoType+634 writes; RuleSet remains the frozen read projection.
    #[serde(default)]
    type_tech_levels: TypeTechLevels,
    /// Runtime BuildingType normal PowerUp animation names (44099B..4409C4).
    /// Shared by all instances of the type; the upgrade/art owner mutates it.
    #[serde(default)]
    building_upgrade_art_names: crate::sim::building_upgrades::BuildingUpgradeArtNames,
    /// VoxelAnimAI74A8F8 supplies the live Type Damage field to receivers.
    #[serde(default)]
    voxel_type_damage: crate::sim::voxel_anim::VoxelTypeDamage,
    /// Pre-resolved `[CombatDamage]` warhead handles (F04). Built by
    /// `resolve_type_handles` beside the type table; rebuilt from rules on
    /// load. NOT serialized, NOT hashed. `None` until resolved.
    #[serde(skip)]
    rule_handles: Option<crate::sim::type_handle_table::ResolvedRuleHandles>,

    /// Local skirmish controller assignment, reset with direct input on load.
    #[serde(skip)]
    player_rts: Option<player_rts::PlayerRts>,
    /// Entity currently piloted directly by the standalone 3D FPS mode (unhashed, non-serialized).
    #[serde(skip)]
    pub(crate) fps_controlled_entity: Option<u64>,
    /// Most recent `(target_id, expire_tick)` the FPS player fired at, so
    /// `RallyForce` escorts can focus the same target. Local-only: never
    /// serialized or hashed, cleared when possession changes.
    #[serde(skip)]
    pub(crate) fps_recent_target: Option<(u64, u64)>,
    /// Local viewer house receiving automatic shroud/fog reveal around the FPS unit (unhashed).
    #[serde(skip)]
    pub(crate) fps_viewer_house: Option<InternedId>,
    /// Direct FPS velocity & aim heading `(vx_cells_per_tick, vz_cells_per_tick, aim_facing_u16)`
    /// driven straight by WASD + mouselook without A* pathfinding (unhashed, non-serialized).
    #[serde(skip)]
    pub(crate) fps_direct_move: Option<(f32, f32, u16)>,
    /// Whether the FPS player is currently holding the fire trigger (LMB / Space).
    #[serde(skip)]
    pub(crate) fps_firing_held: bool,
    /// Whether the FPS player is holding `Ctrl`, turning shots into force-fire
    /// that may damage the player's own side (Infantry/Unit/Structure).
    #[serde(skip)]
    pub(crate) fps_force_fire_held: bool,
    /// Active physical 3D projectiles fired by the FPS-controlled entity (unhashed, non-serialized).
    #[serde(skip)]
    pub(crate) fps_bullets: Vec<FpsBullet>,
    /// Pending 3D bullet impacts for presentation VFX, hitmarkers, and target hit flash.
    #[serde(skip)]
    pub(crate) fps_impact_events: Vec<FpsImpactEvent>,
    /// Monotonic counter incremented per emitted `FpsImpactEvent`.
    #[serde(skip)]
    pub(crate) fps_impact_seq: u64,
    /// Pending directional hit notifications when the FPS-piloted unit takes damage.
    #[serde(skip)]
    pub(crate) fps_damage_taken_events: Vec<FpsDamageTakenEvent>,
    /// Monotonic counter incremented per emitted `FpsDamageTakenEvent`.
    #[serde(skip)]
    pub(crate) fps_damage_taken_seq: u64,
    /// Remaining simulation ticks before the FPS weapon can fire again.
    #[serde(skip)]
    pub(crate) fps_fire_cooldown_ticks: u16,
    /// User-configurable FPS fire-rate multiplier in percent (`100` = `1.0x` vanilla ROF; default `300` = `3.0x`).
    #[serde(skip)]
    pub(crate) fps_rof_percent: u16,
    /// User-configurable FPS weapon-range multiplier in percent (`100` = `1.0x` vanilla Range; default `300` = `3.0x`).
    #[serde(skip)]
    pub(crate) fps_range_percent: u16,
    /// Infantry entity queued to enter firing pose (`DoType::FireUp`) on next step.
    #[serde(skip)]
    pub(crate) fps_pending_infantry_fire: Option<u64>,
    /// Whether an FPS-piloted airborne unit is explicitly landed via the takeoff/land toggle (`F`).
    #[serde(skip)]
    pub(crate) fps_air_landed: bool,
    /// Pending FPS aircraft RTB flight and pad reload cooldown (`R`).
    #[serde(skip)]
    pub(crate) fps_aircraft_rtb: Option<FpsAircraftRtbState>,
    /// Exact world-space reticle aim hint set right before `spawn_fps_bullet_with_target`
    /// so ballistic/spawner missiles (`V3`, `DRED`, `BSUB`, `CARRIER`, `DEST`)
    /// target the crosshair point instead of tracing parabolic launch pitch into the sky.
    #[serde(skip)]
    pub(crate) fps_aim_world_hint: Option<[f32; 3]>,
    /// Optional status feedback produced inside `spawn_fps_bullet_with_target`
    /// (e.g., Boris out-of-range notice, Tanya tank C4 confirmation, spawner CD).
    #[serde(skip)]
    pub(crate) fps_fire_feedback: Option<String>,
    /// Pending FPS war-miner auto-return drive to refinery bay `(miner_id, bay_id)` (`R`).
    #[serde(skip)]
    pub(crate) fps_miner_auto_return: Option<(u64, u64)>,
    /// Active FPS Magnetron beam command `(caster_id, hint_target_id, aim_world)`.
    #[serde(skip)]
    pub(crate) fps_magnet_beam: Option<(u64, Option<u64>, [f32; 3])>,
    /// Victim currently held aloft by Magnetron beam.
    #[serde(skip)]
    pub(crate) fps_magnet_held: Option<u64>,
    /// Released Magnetron victims currently falling under gravity.
    #[serde(skip)]
    pub(crate) fps_magnet_falling: Vec<u64>,
    /// Maps a Magnetron-lifted/falling victim ID to the casting Magnetron's ID for XP credit.
    #[serde(skip)]
    pub(crate) fps_magnet_casters: BTreeMap<u64, u64>,
    /// Periodic damage cooldown for Magnetron beam ticks.
    #[serde(skip)]
    pub(crate) fps_magnet_cooldown: u8,
    /// Per-entity rendered 3D model local AABB offsets `(min_off, max_off)` relative to entity
    /// anchor `(cx, base_y, cz)` synced from `view_3d.rs` so FPS bullets hit real solid geometry.
    #[serde(skip)]
    pub(crate) fps_entity_local_bounds: std::collections::HashMap<u64, ([f32; 3], [f32; 3])>,
    /// Soviet/Yuri per-unit FPS mode state (Boris/Boomer weapon toggles, virus
    /// clouds, Mastermind overload and Flying Disc hover timers).
    #[serde(skip)]
    pub(crate) fps_sov_yuri_state: fps_units_sov_yuri::FpsSovYuriModeState,
    /// Independent per-passenger fire cooldowns (ticks remaining) inside an
    /// `OpenTopped=yes` FPS transport (`BFRT`) so slow Snipers and fast GIs
    /// fire on their own weapon ROFs rather than the hull's cadence.
    #[serde(skip)]
    pub(crate) fps_passenger_cooldowns: BTreeMap<u64, u16>,
    /// Most recent aim `(transport_id, origin_xyz, dir_xyz, aim_world_hint)` while firing an
    /// `OpenTopped=yes` transport, allowing `step_fps_bullets` to dispatch
    /// newly-ready passengers converging on the reticle point.
    #[serde(skip)]
    pub(crate) fps_open_topped_last_aim: Option<(u64, [f32; 3], [f32; 3], Option<[f32; 3]>)>,
    /// Factories, the enqueue stamp and the primary-factory flags.
    pub(crate) production: ProductionState,
    /// Live terrain objects and their cell, animation and spawner indexes.
    pub(crate) terrain_objects: crate::sim::terrain_object::TerrainObjectStore,
    /// Ore growth/spread configuration resolved from merged INI sources.
    pub(crate) ore_growth_config: crate::sim::ore_growth::OreGrowthConfig,
    /// Per-TiberiumClass growth and spread queues, bitmaps and timers.
    pub(crate) ore_growth_state: crate::sim::ore_growth::OreGrowthState,
    /// Session aggregate — scenario identity, seed, authoritative map
    /// bounds, MP start table, per-match options, and the frame clocks
    /// (`tick` plus the wrapping `binary_frame`, committed late at the end of
    /// `advance_tick`). `total_sim_ms` is diagnostic only. Constructed once
    /// from the app-layer descriptor; serialized + hashed except for that
    /// diagnostic accumulator. See `sim::scenario_session`.
    pub(crate) session: ScenarioSession,
    /// Opt-in trainer state. No save, checksum, or normal-build representation.
    #[cfg(feature = "debug-tools")]
    #[serde(skip)]
    pub(crate) debug_tools: crate::sim::cheats::DebugToolsState,
    /// Opt-in wall-clock observations. Never part of saves, hashes, or gameplay.
    #[serde(skip)]
    frame_profiling: bool,
    #[serde(skip)]
    frame_profile: crate::sim::frame_profile::FrameProfile,
    /// Native A8E7AC is a synchronous, wrapping placement/destruction scope,
    /// independent of GameMode. Balanced at frame boundaries; not saved/hash
    /// state. Only lifecycle's nested scope API mutates it.
    #[serde(skip, default)]
    object_placement_scope_depth: u32,
    /// VERA's analog of native `0xA8ED6B`, which sends an initial building
    /// Unlimbo to Enter_Idle_Mode's Idle arm. Raised only by lifecycle's
    /// bypass API; balanced at frame boundaries; not saved/hash state.
    #[serde(skip, default)]
    buildup_bypass: bool,
    /// Phobos `WarheadTypeExt::Reflected`: the warhead whose own damage is
    /// being reflected right now, so a reflected hit never reflects again.
    /// Synchronous, never saved or hashed.
    #[cfg(feature = "phobos")]
    #[serde(skip, default)]
    pub(crate) reflected_warhead: Option<crate::sim::intern::InternedId>,
    /// Ares CanMakeStuffUp's RulesClass writes (100677B0, hook 0x687C16),
    /// drawn once at scenario start; saved and hashed. See
    /// `sim::ares_make_stuff_up`.
    #[serde(default)]
    pub(crate) ares_made_up_rules: Option<crate::sim::ares_make_stuff_up::AresMadeUpRules>,
    /// Scenario RNG — gamemd `Scenario->Random` (Scen+0x218). Drives in-object-tick
    /// sim draws: scatter, sub-cell placement, smudge/destruction, particles,
    /// wall/overlay damage, bridge collapse/destruction presentation, ore growth/spread, TIBTRE,
    /// anim scorch/50-50, miner-dock jitter, and the terminal score projection.
    /// Saved in the Scenario-shaped snapshot and hashed while live. Native load
    /// reads those bytes but immediately calls `Random__Seed(0)`, so deserialization
    /// deliberately discards the saved cursor.
    #[serde(deserialize_with = "deserialize_scenario_rng_reset")]
    pub(crate) scenario_rng: SimRng,
    /// Main/global RNG — gamemd `g_MainRng` (0x00886B88). This is a
    /// process-global cursor: it is neither part of ScenarioClass saves nor
    /// multiplayer checksums, and the live cursor continues across a load.
    #[serde(skip, default = "deserialized_main_rng_placeholder")]
    pub(crate) main_rng: MainRng,
    /// Map-generator RNG — gamemd `g_MapGenRng` (0x00ABE890). VERA's fresh
    /// fixed-map construction uses `Random__Seed(0)`, matching the verified
    /// native fresh-process state; launch `.SED` generation installs its exact
    /// post-RMG continuation. Bridge repair consumes this stream; destruction
    /// remains Scenario-owned. Offline this cursor is not saved or checksummed;
    /// Rust retains it across in-scenario restore and fresh Scenario handoff.
    /// Network starts seed it from the agreed match seed and hash it, since
    /// bridge repair writes its chosen variant into authoritative overlays.
    /// Original Init_Random_Number_System52FC20 leaves this entire object
    /// unchanged; only random-map generation reseeds it at598996.
    #[serde(skip, default = "deserialized_process_rng_placeholder")]
    pub(crate) mapgen_rng: SimRng,
    /// Independent wrapping `AbstractClass+0x10` identity cursor, Scenario+214.
    /// Native numeric IDs may duplicate and are neither stable handles nor RNG.
    /// Original689310/689470 preserve the cursor across save/load, including
    ///683560's post-read Scenario reinitialization. See native_id_snapshot.
    /// Runtime constructors consume this continuation before class admission.
    pub(crate) native_unique_ids: Option<crate::sim::native_identity::NativeUniqueIdCursor>,
    /// `MapClass+0x134` (`0x0087F91C`) analogue: the wrapping signed total that
    /// authored `ScenarioClass::Full_Init @ 0x00686B20` stores from
    /// `InitCellAttributes(0)`'s value-only `Get_Tiberium_Value` pass. No active
    /// reader is proved; cell-array teardown (a new Simulation) resets it and
    /// generated loads leave it `None`.
    #[serde(skip, default)]
    authored_tiberium_value_total: Option<i32>,
    #[serde(skip, default)]
    pub(crate) post_load_particle_system_constructed: crate::sim::ore_twinkle::PostLoadGasCloud,
    /// Successful raw `[Tubes]` constructor bindings from this fresh map read.
    /// Kept separate from resolved topology so its later owning transaction
    /// can consume the already-assigned IDs without recounting filtered facts.
    #[serde(skip, default)]
    pub(crate) native_map_tubes: crate::map::tubes::NativeMapTubes,
    /// Shared authored/runtime OverlayClass registry/deferred-delete owner. These
    /// records survive saves so global deferred tickets keep their registry
    /// identities. Their queue order is hashed by the shared deletion owner.
    pub(crate) load_objects: LoadObjectLifecycle,
    /// Deterministic fog/shroud visibility state.
    pub(crate) fog: FogState,
    /// Each house's ally mask (`HouseClass+0x5788`) as a directed graph,
    /// written by `sim::house_diplomacy`: the scenario's install, then
    /// MakeAlly and MakeEnemy. A write during the object or fog pass must
    /// also forget [`Self::reveal_viewers`], as those writers do.
    pub(crate) house_alliances: crate::sim::house_diplomacy::HouseAlliances,
    /// Object substrate — the active-object order plus the monotonic id and
    /// enter-order counters. The single owner the lifecycle contract
    /// (reveal/conceal/unlimbo/uninit) mutates; entity storage and the
    /// occupancy grid migrate here in later stages.
    pub(in crate::sim) substrate: ObjectSubstrate,
    /// Ordered release-visible handoffs produced by lifecycle transactions.
    /// The app drains these without feeding them back into simulation.
    #[serde(skip)]
    pub(crate) lifecycle_outputs: FrameChannel<LifecycleOutput>,
    /// Derived presentation interest for the next admitted frame. The app
    /// copies only pending voice owners; this is never a second voice latch.
    /// A deploy conversion renames its old object's entry to the new one
    /// (`move_unit_voice`), following the audio owner's own move.
    /// `advance_app_frame` clears it on success and error, and restore starts
    /// empty. Neither snapshots nor world hashes include this transient set.
    #[serde(skip)]
    unit_voice_visit_interest: std::collections::BTreeSet<u64>,
    /// A mission or production step placed objects this frame; the frame tail
    /// folds it into the tick's `spawned_entities`. Derived frame output, not
    /// gameplay state; saves occur at frame boundaries.
    #[serde(skip)]
    mission_spawned_entities: bool,
    /// The shared ownership chokepoint's report, drained into the tick's
    /// `ownership_changed`, including changes outside the live object pass.
    /// Not saved or hashed.
    #[serde(skip)]
    ownership_changed_since_output: bool,
    /// Ordered occupied-cell identities finalized at the authoritative frame
    /// boundary. The app drains these into its render-only overlay list.
    #[serde(skip)]
    frame_overlay_updates: Vec<OverlayEntry>,
    /// Ordered coordinates whose overlay identity was erased at the
    /// authoritative frame boundary. Drained into `SimFrameOutput` beside the
    /// occupied upserts.
    #[serde(skip)]
    frame_overlay_removals: Vec<(u16, u16)>,
    /// One-shot raw post-match score result.
    pub(super) terminal_score_snapshot: crate::sim::score::TerminalScore,
    /// Internal order proof; release builds carry no ledger or recording branch.
    #[cfg(any(test, feature = "test-support"))]
    #[serde(skip)]
    lifecycle_test_events: Vec<LifecycleTestEvent>,
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) receiver_fixture: Option<crate::sim::combat::receiver_fixture::FixturePolicy>,
    /// App-visible outcomes produced by the authoritative trigger rung.
    /// Trigger actions mutate `trigger_runtime` during the frame; only their
    /// presentation outcomes are moved into `SimFrameOutput` after the tick.
    #[serde(skip)]
    trigger_effects: Vec<TriggerEffect>,
    /// [`Self::revision`]'s count. Never hashed or saved: a loaded world
    /// starts again from zero under its own rules serial.
    #[serde(skip)]
    revision: u64,
    #[cfg(any(test, feature = "test-support"))]
    #[serde(skip)]
    frame_step_trace: Vec<FrameStep>,
    /// Focused ordering observer for the bounded House-update activation seam.
    #[cfg(any(test, feature = "test-support"))]
    #[serde(skip)]
    house_ai_activation_order_test_trace: Vec<HouseAiActivationOrderTestEvent>,
    /// Sound events produced during the current tick and moved into the owned
    /// app-frame output batch.
    #[serde(skip)]
    pub(crate) sound_events: FrameChannel<SimSoundEvent>,
    #[serde(skip)]
    pub(crate) lighting_sources: crate::sim::light_sources::LightingSources,
    /// Fire events produced during combat and moved into the app-frame output
    /// for muzzle flash rendering and future projectile origin computation.
    #[serde(skip)]
    pub(crate) fire_events: FrameChannel<SimFireEvent>,
    /// Native IC/ForceShield impact combat-light requests emitted in receiver
    /// order during the current master frame. The native object has no owner
    /// and is distinct from AnimClass/ParticleSystemClass, so this remains a
    /// dedicated presentation handoff rather than fabricated world state.
    #[serde(skip)]
    pub(crate) combat_light_requests: FrameChannel<crate::sim::combat::CombatLightRequest>,
    /// Ordered Bullet DetonateAtCoord screen-shake writes for this frame.
    #[serde(skip)]
    pub(crate) screen_shake_updates: FrameChannel<crate::sim::combat::ScreenShakeUpdate>,
    /// Persistent ordinary shots. This is authoritative save/hash state, not
    /// the render-side fire-event approximation.
    #[serde(default)]
    pub(crate) projectiles: crate::sim::projectile::ProjectileStore,
    /// Phobos per-warhead-type animation creation counters.
    #[cfg(feature = "phobos")]
    #[serde(default)]
    pub(crate) warhead_anim_runtime: crate::sim::warhead_anim::WarheadAnimRuntime,
    /// Persistent WaveClass registrations. They have their own logic lifetime;
    /// this is not a one-frame weapon-fire presentation list.
    pub(crate) waves: crate::sim::wave::WaveStore,
    /// Stable form of TechnoClass +0x324: owner stable id -> exact Wave stable
    /// id. The native link is installed even for a constructor-short Wave and
    /// is cleared only by exact pointer-expiry cleanup.
    #[serde(default)]
    active_wave_links: BTreeMap<u64, u64>,
    /// `ObjectClass+0x64`: the custom sound trigger action 99 gave an object
    /// (a Building or Terrain), keyed by stable id. Absent is the
    /// constructor's -1. Only `object_sound` writes it; the object's
    /// destruction removes it. A network trigger retains the authored
    /// name/slot so local playback availability cannot change idle admission.
    #[serde(default)]
    object_custom_sounds: BTreeMap<u64, crate::rules::sound_ini::SoundReference>,
    /// Test observation of each refinery unload gate. The dock commits the
    /// gate's smoke and SpecialAnim itself; the frame tail drops these.
    #[cfg(any(test, feature = "test-support"))]
    #[serde(skip)]
    pub(crate) bale_events: Vec<crate::sim::components::BaleDepositEvent>,
    /// Test observation of each tank-bunker wall rise or fall. The bunker link
    /// sets the wall anim slots itself; the frame tail drops these.
    #[cfg(any(test, feature = "test-support"))]
    #[serde(skip)]
    pub(crate) bunker_wall_events: Vec<crate::sim::components::BunkerWallAnimEvent>,
    /// Resolved TeamClass/ScriptType runtime; scenario INI parsing remains a
    /// separate refused boundary until its record grammar is evidenced.
    pub(crate) team_script_vm: TeamScriptVm,
    /// The HouseClass array: each House's state and registration order.
    pub(crate) houses: crate::sim::houses::Houses,
    /// Derived movement inputs reused across object turns (blocker plane).
    /// Rebuilt from state on demand; never serialized or hashed.
    #[serde(skip)]
    pub(crate) movement_pass_cache: crate::sim::movement::movement_tick::MovementPassCache,
    /// Each owner's reveal viewers, remembered through the object and fog
    /// passes (`vision::RevealViewers`); never serialized or hashed.
    #[serde(skip)]
    pub(crate) reveal_viewers: crate::sim::vision::RevealViewers,
    /// The Civilian-side House, remembered through the object pass
    /// (`house_defeat::CivilianSideHouse`); never serialized or hashed.
    #[serde(skip)]
    civilian_house_memo: house_defeat::CivilianSideHouse,
    /// Which listeners each pointer expiry reaches (`expiry_listeners`).
    /// Derived from the listener stores; never serialized or hashed.
    #[serde(skip)]
    expiry_listeners: expiry_listeners::ExpiryListeners,
    /// Batched path searches (`movement::path_batch`); `None`
    /// searches in native order. Its registrations wait across a save.
    pub(crate) path_batch: Option<crate::sim::movement::path_batch::PathBatch>,
    /// Idle objects sleep (`idle_sleep`). A runtime setting: never saved or
    /// hashed, and no result depends on it.
    #[serde(skip)]
    idle_sleep: idle_sleep::IdleSleep,
    /// Batched target scans (`techno_ai::scan_batch`); `None` scans in
    /// native order. A save carries only the setting.
    pub(crate) scan_batch: Option<techno_ai::ScanBatch>,
    /// Whether an effect anim that changes nothing but its picture runs as a
    /// presentation anim (`anim_class::EffectAnims`); a new world makes every
    /// anim in native order. A save carries the setting.
    pub(crate) effect_anims: crate::sim::anim_class::EffectAnims,
    /// Retained native navigation base plane/raw movement rows plus the live
    /// derived hierarchy. ZoneGrid saves only its own retained base state;
    /// LoadContent67E8CD rebuilds hierarchy after bound Cell/object restoration.
    pub(crate) zone_grid: Option<ZoneGrid>,
    /// Canonical dynamic navigation projection. Every reader reads it at its
    /// point of use; a republish replaces the `Arc` without mutating readers'
    /// shared copies.
    #[serde(skip)]
    pub(crate) path_grid: Option<Arc<PathGrid>>,
    /// Derived cache: the marked-structure movement cells last published into
    /// `path_grid`. Source of truth is the marked structures themselves
    /// (`navigation::structure_movement_cells`). A full navigation rebuild
    /// resets it; synchronous Mark/Recalc publication updates affected cells.
    /// Frame-end structure publication reconciles the union of this set and
    /// the current one, skipping cells already current.
    #[serde(skip)]
    structure_navigation_cells: BTreeSet<(u16, u16)>,
    #[serde(skip)]
    pub(crate) resolved_terrain: Option<ResolvedTerrainGrid>,
    /// Process-global MapClass fallback CellClass identity. Native owns this at
    /// `0x00ABDC50`, outside Scenario serialization; live in-scenario loads
    /// retain the current handle and rebuilt terrain is rebound to it.
    #[serde(skip, default)]
    pub(crate) shared_cell_dummy: SharedCellDummy,
    /// Shared Map+11C/+120 traversal for synchronous RevealZone578850/578710.
    /// Nested discovery actions overwrite this same cursor; never restore an
    /// outer cursor. Every exposed traversal resets before consuming it, and
    /// no action stack survives a save, so this private scratch is not saved
    /// or hashed. Terrain/query/input clones do not share its mutable state.
    #[serde(skip)]
    native_local_cell_cursor: Option<crate::map::resolved_terrain::NativeLocalCellCursor>,
    #[serde(skip)]
    native_allocated_cell_cursor: Option<crate::map::resolved_terrain::NativeAllocatedCellCursor>,
    /// Serialized value authority for allocated real CellClass bridge bits.
    /// The derived terrain grid is skipped; load installs its pristine map
    /// template and then writes these saved values directly back onto real
    /// cells. This is value state, never a setter/replay log.
    #[serde(default)]
    pub(crate) real_cell_bridge_flags_0x1180: RealCellBridgeFlags0x1180,
    /// Exact value projection of runtime isometric-tile replacement. The
    /// parsed terrain grid is derived/skipped and receives these values before
    /// overlay/bridge/navigation reconstruction on restore.
    #[serde(default)]
    pub(crate) dynamic_terrain_cells: crate::map::resolved_terrain::DynamicTerrainCells,
    pub(crate) bridge_state: Option<BridgeRuntimeState>,
    /// Resident Map+D4 ordered collapse coordinates. Independent of optional
    /// geometry so even standalone fallout/save retains its native publication.
    /// The bridge damage controller owns its mutations and synchronous drain.
    pending_bridge_collapses: bridge_orchestrator::PendingBridgeCells,
    /// Per-cell mutable overlay state (ore density, wall damage, bridge frames).
    /// Seeded from map [OverlayPack] at init, mutated during gameplay.
    pub(crate) overlay_grid: Option<crate::sim::overlay_grid::OverlayGrid>,
    /// Persistent MapClass scenario-crate slots, including accepted ghosts and
    /// their native timer words. This is authoritative save/hash state.
    crate_authority: crate::sim::crates::CrateAuthority,
    /// Per-cell smudge state (craters, scorches). Seeded from map [Smudge]
    /// entries at init, mutated by combat death-handling at runtime.
    pub(crate) smudge_grid: Option<crate::sim::smudge_grid::SmudgeGrid>,
    /// Per-cell radiation field + site registry. Detonations of RadLevel>0
    /// weapons feed it as their damage commits; sites decay before the object
    /// pass (`RadiationState::tick_decay`); foot units take periodic damage
    /// from their cell.
    #[serde(default)]
    pub(crate) radiation: crate::sim::radiation::RadiationState,
    /// `BombListClass`: the carriers of live Crazy Ivan bombs (each record
    /// sits on its carrier) and the BombVisible countdown, owned by `bomb`.
    /// Not saved: a load clears it and rebuilds the carriers.
    #[serde(skip)]
    pub(crate) bombs: crate::sim::bomb::BombList,
    /// The kamikaze tracker (`0x00ABC5F8`): missiles out of their launcher's
    /// control and the cells they fly at, owned by `kamikaze`. Its timer is
    /// not saved; a load restarts it.
    pub(crate) kamikaze: crate::sim::kamikaze::KamikazeTracker,
    /// DiskLaser Save4A7C10 retains delayed shots; emitted LaserDraws remain
    /// copied presentation facts. This owner has no Logic/Display membership.
    disk_lasers: disk_laser::DiskLasers,
    /// The map's isometric playfield diamond ([Map] Size width + the raw
    /// LocalSize rect), set at map init. Threaded into the cell-rect occupancy
    /// validator's final playfield-corner test (the engine diamond, not a
    /// rectangle). `None` only in headless tests with no map loaded.
    #[serde(default)]
    playfield_bounds: Option<crate::sim::cell_rect::PlayfieldBounds>,
    /// Immutable signed `[Map] Size=` height retained for later LocalSize
    /// normalization. The live predicate needs only Size width, but action 40
    /// can rewrite the four LocalSize dwords repeatedly during a scenario.
    #[serde(default)]
    playfield_size_height: Option<i32>,
    /// Monotonic visible-area writer generation. Every successful trigger
    /// action 0x28 advances it, even when two writers normalize to the same
    /// bounds. Presentation consumes this as the global radar/scroll rebuild
    /// edge; cell-local bridge dirtiness is deliberately a separate channel.
    #[serde(default)]
    playfield_revision: u64,
    /// Interned projection of RuleSet's ordered BridgeExplosions references.
    /// Rebuilt at map binding and snapshot restoration; not serialized authority.
    #[serde(skip)]
    bridge_explosions: Vec<InternedId>,
    /// Interned projection of RuleSet's ordered MetallicDebris references,
    /// including unread types without an SHP. Rebuilt at map binding and
    /// snapshot restoration so per-cell selection needs no string interning.
    #[serde(skip)]
    metallic_debris: Vec<InternedId>,
    /// Radar and tactical redraw marks for runtime cell changes.
    #[serde(skip)]
    pub(crate) dirty_cells: crate::sim::dirty_cells::DirtyCells,
    /// Per-player power state (output, drain, low-power flag, spy blackout timer),
    /// assessed by each House's own update.
    pub(crate) power_states: crate::sim::power_system::PowerStates,
    /// Per-owner superweapon instances. Outer key = owner, inner key = SW type ID.
    /// Deterministic iteration via nested BTreeMap.
    pub(crate) super_weapons: crate::sim::superweapon::SuperWeapons,
    /// The Lightning Storm's globals (one at a time).
    pub(crate) lightning_storm: crate::sim::superweapon::lightning_storm::LightningStorm,
    /// The Psychic Dominator's globals (one at a time).
    pub(crate) psychic_dominator: crate::sim::superweapon::psychic_dominator::PsychicDominatorState,
    /// Pending UnitDelivery effects; simulation-owned, saved and hashed.
    #[serde(default)]
    pub(crate) unit_deliveries: crate::sim::superweapon::unit_delivery::UnitDeliveryState,
    /// Ares ChronoWarpStateMachines moving chronoshifted buildings; owned by
    /// `superweapon::chronosphere`, saved and hashed.
    #[serde(default)]
    pub(crate) ares_chrono_warps: crate::sim::superweapon::AresChronoWarps,
    /// The Houses whose Ares firestorm is up (HouseClass+0x1FA); owned by
    /// `sim::ares_firestorm`, saved and hashed.
    #[serde(default)]
    pub(crate) ares_firestorm: crate::sim::ares_firestorm::FirestormHouses,
    /// Every House's Ares tunnel networks (HouseExt+0x64); owned by
    /// `sim::ares_tunnel`, saved and hashed.
    #[serde(default)]
    pub(crate) ares_tunnels: crate::sim::ares_tunnel::AresTunnels,
    /// IonBlastClass's vector (`0x00AA0118`), owned by `ion_blast`. Native
    /// saves no blast; Rust retains pending damaging effects for match restore.
    #[serde(
        default,
        serialize_with = "ion_blast::save",
        deserialize_with = "ion_blast::load"
    )]
    ion_blasts: Vec<ion_blast::IonBlast>,
    /// AlphaShapeClass's vector (`0x0088A0F0`), owned by `alpha_shape`.
    /// Saved, never hashed.
    #[serde(default)]
    alpha_shapes: alpha_shape::AlphaShapes,
    /// Per-cell terrain speed modifier config (slope climb/descend).
    /// Built from [General] rules at map load.
    #[serde(skip)]
    terrain_speed_config: terrain_speed::TerrainSpeedConfig,
    /// Negotiated lockstep ahead window. Offline producers stamp the current
    /// raw issue ordinal; a network transfer owner overwrites that stamp with
    /// `send_current + MaxAhead` before synchronized dispatch.
    input_delay_ticks: u64,
    /// Native Main_Tick termination gates outside House state. These are
    /// front-end connection/session facts, so they are transient and un-hashed.
    #[serde(skip)]
    quit_requested: bool,
    /// One-shot owner-tagged edge raised only when a due native EXIT command
    /// executes at the EventClass tail. App teardown consumes and clears it.
    #[serde(skip)]
    executed_exit_owner: Option<InternedId>,
    /// Remote senders of executed EXIT events this frame, in execution
    /// order: the app runs DestroyConnection(house, 0) for each
    /// (`0x0064C9B1`) and drains them. A sender is the record's header byte.
    #[serde(skip)]
    departed_senders: Vec<i8>,
    /// The header byte of the native record whose command is executing;
    /// `None` while a semantic envelope executes. The DoList host sets it
    /// around each record. VERA shared control: EXIT reads it to tell apart
    /// players sharing a House.
    #[serde(skip)]
    executing_record_sender: Option<i8>,
    #[serde(skip)]
    connection_lost: bool,
    /// Checksum computed by this frame's multiplayer tail, handed to the
    /// frame output. Transient per frame.
    #[serde(skip)]
    frame_sync_checksum: Option<FrameSyncChecksum>,
    /// VERA-only: which frames hash their state for the TickResult, by tick
    /// number; `None` for none. A launch or a loaded save hashes every frame
    /// unless the caller asks for fewer; normal play's frame loop asks for
    /// every [`crate::sim::replay::PLAY_HASH_INTERVAL`]th. Test and dev worlds
    /// ([`Simulation::with_seed`]) hash only when asked. A frame that ends the
    /// match hashes regardless. Never saved or hashed.
    #[serde(skip, default = "every_frame")]
    state_hash_interval: Option<std::num::NonZeroU64>,
    /// One admitted command FIFO. Native frame/flags remain in the record;
    /// remaining semantic commands retain their monotonic scheduler.
    pending_commands: crate::sim::command_queue::DoList<
        queued_command::QueuedCommand,
        { crate::sim::command_queue::NETWORK_COMMAND_CAPACITY },
    >,
    /// Locally issued events retain their shared OutList occupancy until
    /// the post-Logic transfer. Already-admitted/deferred work stays above.
    local_commands: crate::sim::command_queue::LocalCommandStage<
        queued_command::QueuedCommand,
        { crate::sim::command_queue::NETWORK_SOURCE_COMMAND_CAPACITY },
    >,
    /// While the dispatcher temporarily owns the FIFO, this derived count
    /// reserves its occupied native slots for callbacks that admit new work.
    /// Balanced at the dispatch boundary, never saved or hashed.
    #[serde(skip)]
    dispatch_reserved_slots: crate::sim::command_queue::NativeCommandOccupancy,
    /// Non-authoritative copies for this frame's replay output. Admissions
    /// append once; collection drains them. Saved queue entries remain the
    /// only gameplay authority and a restored snapshot starts a new receipt.
    #[serde(skip)]
    frame_command_admissions: Vec<CommandEnvelope>,
    /// The one suspended frame cursor: a House Vox wait or post-Logic
    /// network service. Restore and resume its suffix without replaying work.
    #[serde(default)]
    frame_continuation: Option<FrameContinuation>,
    /// PlanMgr is the sole owner of shared nodes and per-actor plan tokens.
    planning: planning::PlanningState,
    /// Diagnostic playback supplies a batch already containing generated
    /// events. Transient admission context, not gameplay or saved state.
    #[serde(skip)]
    replaying_recorded_commands: bool,
    /// Serialized map trigger state, initialized and mutated by trigger_runtime.
    /// Remains installed while actions call other Simulation mechanisms.
    pub(crate) trigger_runtime: TriggerRuntime,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for Simulation {
    fn default() -> Self {
        Self::new()
    }
}

fn dispatch_tiberium_reduction_inline(
    request: &crate::sim::combat::TiberiumReductionRequest,
    rules: &RuleSet,
    overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    scenario_rng: &mut SimRng,
    overlay_grid: Option<&mut crate::sim::overlay_grid::OverlayGrid>,
    terrain: Option<&mut ResolvedTerrainGrid>,
    ore_growth_state: &mut crate::sim::ore_growth::OreGrowthState,
    source_object_cells: &BTreeSet<(u16, u16)>,
    live_objects: Option<crate::sim::tiberium::NativeCellObjectView<'_>>,
    binary_frame: u32,
    spread_enabled: bool,
    dirty_cells: &mut crate::sim::dirty_cells::DirtyCells,
) {
    let mut context = crate::sim::tiberium::ReduceTiberiumContext {
        overlay_grid,
        ore_growth_state,
        overlay_registry,
        tiberium_types: Some(&rules.tiberium_types),
        resolved_terrain: terrain,
        source_object_cells: Some(source_object_cells),
        live_objects,
        rng: Some(scenario_rng),
        binary_frame,
        spread_enabled,
        dirty_cells: Some(dirty_cells),
    };
    let _ = crate::sim::tiberium::reduce_tiberium(
        &mut context,
        (request.rx, request.ry),
        request.amount,
    );
}

/// World-owned half of Apply_area_damage's per-cell transaction for non-combat
/// producers. Overlay/terrain/RNG are lent by AoELayerContext at each spread
/// entry; this value owns the disjoint Simulation fields needed by the optional
/// tiberium prelude and synchronous wall-navigation callbacks.
pub(crate) struct SimulationAreaDamageCellPrelude<'a> {
    rules: &'a RuleSet,
    tiberium_amount: Option<i32>,
    ore_growth_state: &'a mut crate::sim::ore_growth::OreGrowthState,
    source_object_cells: &'a BTreeSet<(u16, u16)>,
    /// Live terrain-object cell index: the terrain half of the native
    /// `FirstObject` list for the reduction reseed.
    terrain_object_cells: &'a BTreeMap<(u16, u16), u64>,
    binary_frame: u32,
    spread_enabled: bool,
    dirty_cells: &'a mut crate::sim::dirty_cells::DirtyCells,
    zone_grid: &'a mut Option<ZoneGrid>,
    path_grid: &'a mut Option<Arc<PathGrid>>,
    bridge_state: Option<&'a BridgeRuntimeState>,
    playfield_bounds: Option<PlayfieldBounds>,
}

impl crate::sim::combat::combat_aoe::AoECellPrelude for SimulationAreaDamageCellPrelude<'_> {
    fn before_cell(
        &mut self,
        rx: u16,
        ry: u16,
        overlay_grid: Option<&mut crate::sim::overlay_grid::OverlayGrid>,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        terrain: Option<&mut ResolvedTerrainGrid>,
        scenario_rng: Option<&mut SimRng>,
        occupancy: Option<&OccupancyGrid>,
    ) {
        let Some(amount) = self.tiberium_amount else {
            return;
        };
        if !crate::sim::combat::combat_aoe::tiberium_reduction_cell_admitted(
            overlay_grid.as_deref(),
            overlay_registry,
            rx,
            ry,
        ) {
            return;
        }
        let scenario_rng = scenario_rng
            .expect("production Apply_area_damage tiberium prelude requires scenario RNG");
        dispatch_tiberium_reduction_inline(
            &crate::sim::combat::TiberiumReductionRequest { rx, ry, amount },
            self.rules,
            overlay_registry,
            scenario_rng,
            overlay_grid,
            terrain,
            self.ore_growth_state,
            self.source_object_cells,
            occupancy.map(|occupancy| {
                crate::sim::tiberium::NativeCellObjectView::new(
                    occupancy,
                    self.terrain_object_cells,
                )
            }),
            self.binary_frame,
            self.spread_enabled,
            self.dirty_cells,
        );
    }

    fn wall_dirty_step(&mut self, step: WallDirtyStep, packed_coord: (u16, u16)) {
        match step {
            WallDirtyStep::Tactical => self.dirty_cells.mark_tactical(packed_coord),
            WallDirtyStep::Radar => self.dirty_cells.mark_radar([packed_coord]),
        }
    }

    fn wall_navigation_step(
        &mut self,
        terrain: &ResolvedTerrainGrid,
        overlays: &OverlayGrid,
        cell: (u16, u16),
        navigation_changed: bool,
        repair: ZoneRepairKind,
    ) {
        repair_wall_damage_navigation_authorities(
            self.zone_grid,
            self.path_grid,
            terrain,
            overlays,
            self.bridge_state,
            self.playfield_bounds,
            cell,
            navigation_changed,
            repair,
        );
    }
}

pub(crate) fn simulation_area_damage_cell_prelude<'a>(
    rules: &'a RuleSet,
    warhead: &crate::rules::warhead_type::WarheadType,
    base_damage: i32,
    affect_resource: bool,
    scenario_no_damage: bool,
    ore_growth_state: &'a mut crate::sim::ore_growth::OreGrowthState,
    source_object_cells: &'a BTreeSet<(u16, u16)>,
    terrain_object_cells: &'a BTreeMap<(u16, u16), u64>,
    binary_frame: u32,
    spread_enabled: bool,
    dirty_cells: &'a mut crate::sim::dirty_cells::DirtyCells,
    zone_grid: &'a mut Option<ZoneGrid>,
    path_grid: &'a mut Option<Arc<PathGrid>>,
    bridge_state: Option<&'a BridgeRuntimeState>,
    playfield_bounds: Option<PlayfieldBounds>,
) -> SimulationAreaDamageCellPrelude<'a> {
    let amount = base_damage / 10;
    let tiberium_amount =
        (!scenario_no_damage && affect_resource && warhead.tiberium && amount > 0)
            .then_some(amount);
    SimulationAreaDamageCellPrelude {
        rules,
        tiberium_amount,
        ore_growth_state,
        source_object_cells,
        terrain_object_cells,
        binary_frame,
        spread_enabled,
        dirty_cells,
        zone_grid,
        path_grid,
        bridge_state,
        playfield_bounds,
    }
}

pub(crate) fn repair_wall_damage_navigation_authorities(
    zone_grid: &mut Option<ZoneGrid>,
    path_grid: &mut Option<Arc<PathGrid>>,
    terrain: &ResolvedTerrainGrid,
    overlays: &OverlayGrid,
    bridge_state: Option<&BridgeRuntimeState>,
    playfield_bounds: Option<PlayfieldBounds>,
    cell: (u16, u16),
    navigation_changed: bool,
    repair: ZoneRepairKind,
) {
    // Only the wall cell changed: publish it into the installed views. A
    // missing or mis-sized view (loading) is built whole from terrain.
    let installed = path_grid
        .as_mut()
        .filter(|grid| grid.width() == terrain.width() && grid.height() == terrain.height());
    match installed {
        Some(grid) if navigation_changed => {
            let refreshed = terrain.cell(cell.0, cell.1).is_some_and(|resolved| {
                Arc::make_mut(grid).refresh_resolved_cell(resolved, Some(overlays), false)
            });
            debug_assert!(refreshed, "wall Recalc cell must be inside the map");
        }
        Some(_) => {}
        None => {
            *path_grid = Some(Arc::new(PathGrid::from_resolved_terrain_with_bridges(
                terrain,
                Some(overlays),
            )));
        }
    }
    let tail_path_grid = path_grid
        .as_deref()
        .expect("wall repair installed a path grid");
    repair_zone_after_recalc(
        zone_grid,
        tail_path_grid,
        terrain,
        bridge_state,
        playfield_bounds,
        cell,
        repair,
    );
}

/// One native cell zone helper after the cell's Recalc was published:
/// AssignOrphanedCellZone (`0x0056D460`) or MergeAdjacentCellZone
/// (`0x0056D5A0`), then IncrementalRebuildZoneGraphAroundCell (`0x00584550`).
/// A missing zone grid, or one whose bridge inputs changed, is built whole.
pub(crate) fn repair_zone_after_recalc(
    zone_grid: &mut Option<ZoneGrid>,
    path_grid: &PathGrid,
    terrain: &ResolvedTerrainGrid,
    bridge_state: Option<&BridgeRuntimeState>,
    playfield_bounds: Option<PlayfieldBounds>,
    cell: (u16, u16),
    repair: ZoneRepairKind,
) {
    let bridge_records = bridge_state
        .map(BridgeRuntimeState::endpoint_records)
        .unwrap_or(&[]);
    let bridge_geometry = bridge_state.and_then(BridgeRuntimeState::native_zone_source_size);
    if zone_grid
        .as_ref()
        .is_some_and(|zones| !zones.bridge_inputs_match(bridge_records, bridge_geometry))
    {
        *zone_grid = None;
    }
    if let Some(zone_grid) = zone_grid.as_mut() {
        let _ = zone_grid.refresh_base_cell_attributes_at(terrain, cell.0, cell.1);
        let _ = repair_zone_cell(
            zone_grid,
            PackedZoneCoord::new(cell.0 as i16, cell.1 as i16),
            repair,
            path_grid,
            playfield_bounds,
            terrain,
            bridge_records,
        );
    } else {
        *zone_grid = Some(
            ZoneGrid::build_with_native_map_context(
                path_grid,
                terrain,
                bridge_records,
                bridge_geometry,
                playfield_bounds,
            )
            .into(),
        );
    }
}

/// Wall map callbacks over the installed presentation and navigation owners.
/// Native Cell expiry7258D0 has no Techno listener broadcast.
pub(crate) struct SimulationWallRuntimeHost<'a> {
    pub(crate) dirty_cells: &'a mut crate::sim::dirty_cells::DirtyCells,
    pub(crate) zone_grid: &'a mut Option<ZoneGrid>,
    pub(crate) path_grid: &'a mut Option<Arc<PathGrid>>,
    pub(crate) bridge_state: Option<&'a BridgeRuntimeState>,
    pub(crate) playfield_bounds: Option<PlayfieldBounds>,
}

impl WallDamageTransactionHost for SimulationWallRuntimeHost<'_> {
    fn dirty_step(&mut self, step: WallDirtyStep, packed_coord: (u16, u16)) {
        match step {
            WallDirtyStep::Tactical => self.dirty_cells.mark_tactical(packed_coord),
            WallDirtyStep::Radar => self.dirty_cells.mark_radar([packed_coord]),
        }
    }

    fn navigation_step(
        &mut self,
        terrain: &ResolvedTerrainGrid,
        overlays: &OverlayGrid,
        cell: (u16, u16),
        navigation_changed: bool,
        repair: ZoneRepairKind,
    ) {
        repair_wall_damage_navigation_authorities(
            self.zone_grid,
            self.path_grid,
            terrain,
            overlays,
            self.bridge_state,
            self.playfield_bounds,
            cell,
            navigation_changed,
            repair,
        );
    }

    // Ordinary Cell7258D0 has no Techno broadcast; real70D4A0 callers
    // (AreaDamage, wall sale, cliff collapse) own their explicit outer sweep.
    fn pointer_expired(&mut self, _target: WallPointerTarget) {}
}

fn dispatch_smudge_inline(
    request: &crate::sim::combat::SmudgeSpawnRequest,
    rules: &RuleSet,
    overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    occupancy: &OccupancyGrid,
    raw_occupation: &crate::sim::occupancy::RawCellOccupationGrid,
    scenario_rng: &mut SimRng,
    overlay_grid: Option<&mut crate::sim::overlay_grid::OverlayGrid>,
    terrain: Option<&mut ResolvedTerrainGrid>,
    smudge_grid: Option<&mut crate::sim::smudge_grid::SmudgeGrid>,
    ore_growth_state: &mut crate::sim::ore_growth::OreGrowthState,
    source_object_cells: &BTreeSet<(u16, u16)>,
    terrain_object_cells: &BTreeMap<(u16, u16), u64>,
    binary_frame: u32,
    spread_enabled: bool,
    dirty_cells: &mut crate::sim::dirty_cells::DirtyCells,
    construction: &mut crate::sim::smudge_grid::SmudgeConstruction<'_>,
) -> Result<(), crate::rules::overlay_types::TiberiumImageError> {
    let (Some(smudge_grid), Some(overlay_grid), Some(terrain)) =
        (smudge_grid, overlay_grid, terrain)
    else {
        return Ok(());
    };
    let mut tiberium = crate::sim::combat::smudge_dispatch::SmudgeTiberiumContext {
        overlay_grid,
        ore_growth_state,
        overlay_registry,
        tiberium_types: Some(&rules.tiberium_types),
        source_object_cells: Some(source_object_cells),
        live_objects: Some(crate::sim::tiberium::NativeCellObjectView::new(
            occupancy,
            terrain_object_cells,
        )),
        binary_frame,
        spread_enabled,
        dirty_cells,
    };
    crate::sim::combat::smudge_dispatch::dispatch_smudge_request(
        request,
        rules.art(),
        &rules.smudge_types,
        smudge_grid,
        occupancy,
        terrain,
        raw_occupation,
        &mut tiberium,
        scenario_rng,
        Some(construction),
    )
}

/// Existing process RNG owner lent to a detached saved-world candidate.
pub enum SnapshotProcessState<'a> {
    Live(&'a Simulation),
    Cold(&'a MainRng),
}

impl Simulation {
    /// The live CellClass level of a cell in the terrain the simulation owns,
    /// or `None` without terrain or off the map. Bridge-body and cliff writes
    /// update it, so readers never see a load-time copy.
    pub(crate) fn terrain_cell_level(&self, rx: u16, ry: u16) -> Option<u8> {
        Some(self.resolved_terrain.as_ref()?.cell(rx, ry)?.level)
    }

    /// Resolve the CellClass identity returned by MapClass::Get_CellClass and
    /// then dispatch its live GetTargetCoords virtual. Fixed-stride aliases
    /// therefore use the returned real CellClass's canonical coordinate, while
    /// misses retain and restamp the one process-global dummy identity.
    fn wave_cell_target_position(&self, rx: u16, ry: u16) -> ProjectileCoord {
        self.wave_cell_target_position_in(self.resolved_terrain.as_ref(), rx, ry)
    }

    fn wave_cell_target_position_in(
        &self,
        terrain: Option<&ResolvedTerrainGrid>,
        rx: u16,
        ry: u16,
    ) -> ProjectileCoord {
        use crate::sim::cell_rect::{CellRef, get_cellclass_fallback};

        match get_cellclass_fallback(terrain, i32::from(rx), i32::from(ry)) {
            CellRef::Real(cell) => {
                crate::sim::projectile::cell_target_coord(terrain, cell.rx, cell.ry)
            }
            CellRef::Dummy { cell } => {
                let live_dummy = if terrain.is_some() {
                    cell
                } else {
                    // A mapless lookup still addresses Simulation's retained
                    // process dummy. The fallback supplies native i16 packing;
                    // restamp only its coordinate so live level/slope/bridge
                    // bytes remain authoritative.
                    let coord = cell.snapshot().coord;
                    let live_dummy = self.effective_shared_cell_dummy();
                    live_dummy.stamp_coord(coord.0, coord.1);
                    live_dummy
                };
                crate::sim::projectile::dummy_cell_target_coord(&live_dummy)
            }
        }
    }

    pub fn apply_fatal_lifecycle_stage(
        &mut self,
        rules: &RuleSet,
        stage: crate::sim::combat::FatalLifecycleStage,
        stable_id: u64,
        category: EntityCategory,
        uninit_context: UninitContext<'_>,
    ) {
        match stage {
            crate::sim::combat::FatalLifecycleStage::MaintainDamageSmoke { state } => {
                self.maintain_damage_smoke_after_receive(stable_id, state, rules);
            }
            crate::sim::combat::FatalLifecycleStage::BeforeBuildingDestruction => {
                // Building442625..44264C, after Techno701900 has completed
                // its debris and synchronous death weapon. Garrison Scatter
                // draws belong here, before DestructionEffects442665 and its
                // foundation marks and survivors. True Cargo is independent:
                // DestructionEffects441F27 kills it after SpawnSurvivors.
                // Native execution: tools/spatial_oracle/building_garrison_fatal.json.
                if category != EntityCategory::Structure {
                    return;
                }
                // 442625 gates SellBuilding(0,0) at 44263B on CanBeOccupied.
                let object = self
                    .substrate
                    .entities
                    .get(stable_id)
                    .and_then(|entity| self.interner.object_type(entity.type_ref(), rules));
                if object.is_some_and(|object| object.can_be_occupied) {
                    passenger::garrison_eject::sell_building_occupants(
                        self,
                        rules,
                        uninit_context.registry(),
                        stable_id,
                        passenger::garrison_eject::GarrisonEjectMode::Release,
                        uninit_context.effects(),
                    );
                }
                //44264C precedes the recursive destruction effects.
                self.lighting_sources
                    .set_building_light_active(stable_id, false);
            }
            crate::sim::combat::FatalLifecycleStage::AfterDeathEffects => {
                if !matches!(category, EntityCategory::Unit | EntityCategory::Structure) {
                    return;
                }
                // Unit's receiver retains a `Crashable=` type its Crash(0)
                // latched (`0x00738475`) and any other type's sinking hull
                // (`0x00738493`); their own AI terminal calls UnInit. A
                // Magnetron's drop raises the crash latch too, and keeps nothing.
                if self
                    .substrate
                    .entities
                    .get(stable_id)
                    .is_some_and(|entity| {
                        if self
                            .object_type(entity.type_ref(), rules)
                            .is_some_and(|object| object.crashable)
                        {
                            entity.crash.is_crashing()
                        } else {
                            entity.sinking.is_active()
                        }
                    })
                {
                    return;
                }
                // `BuildingClass::AfterDestruction @ 0x00441F60` follows the
                // dying building's UnInit and reads its type and Location.
                let destroyed_building = (category == EntityCategory::Structure)
                    .then(|| self.substrate.entities.get(stable_id))
                    .flatten()
                    .map(|building| {
                        (
                            building.type_ref(),
                            (building.position.rx(), building.position.ry()),
                        )
                    });
                self.uninit_with_context(stable_id, uninit_context);
                if let Some((type_id, origin)) = destroyed_building {
                    self.building_after_destruction(
                        rules,
                        uninit_context.registry(),
                        type_id,
                        origin,
                        uninit_context.effects(),
                    );
                }
            }
        }
    }

    /// The receiver fixture's combat pass over this world
    /// ([`crate::sim::combat::world_fire::tick_combat`]).
    #[cfg(test)]
    fn tick_combat_with_fatal_lifecycle(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        tick_ms: u32,
        logic_order: &[u64],
        fire_suppressed: &BTreeSet<u64>,
        projectile_detonations: &[crate::sim::projectile::ProjectileDetonation],
        frame_effects: FrameEffects<'_>,
    ) -> crate::sim::combat::CombatTickResult {
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        let mut result = crate::sim::combat::world_fire::tick_combat(
            self,
            &mut run,
            rules,
            overlay_registry,
            tick_ms,
            logic_order,
            fire_suppressed,
            projectile_detonations,
        );
        result.consequences.finish_navigation(run.finish());
        result
    }

    /// Live class and mission FireAt deliveries finish before the next
    /// dynamic Logic object slot. The caller retains frame invalidations.
    pub fn commit_fire_visit(
        &mut self,
        visit: crate::sim::combat::world_fire::FireVisit,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        frame_effects: FrameEffects<'_>,
    ) -> damage_consequences::DamageCommitReceipt {
        let _area = crate::sim::frame_profile::area(crate::sim::frame_profile::phase::FIRING);
        #[cfg(test)]
        if let crate::sim::combat::world_fire::FireVisit::Building { id, shot } = &visit
            && crate::sim::combat::receiver_fixture::substitute_building_fire(
                &self.session,
                &mut self.substrate,
                *id,
                *shot,
                rules,
            )
        {
            return damage_consequences::DamageCommitReceipt {
                area_result: None,
                structure_destroyed: false,
                bridge_state_changed: false,
            };
        }
        #[cfg(test)]
        let observed_direct = match &visit {
            crate::sim::combat::world_fire::FireVisit::Direct { id, .. } => Some(*id),
            crate::sim::combat::world_fire::FireVisit::Building { id, .. } => Some(*id),
            _ => None,
        };
        #[cfg(test)]
        if let Some(id) = observed_direct {
            crate::sim::combat::receiver_fixture::observe_fire_visit(self, id, "entry");
        }
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        let mut emit = crate::sim::combat::CombatEmit::default();
        let mut pings = Vec::new();
        crate::sim::combat::world_fire::visit_fire(
            self,
            &mut run,
            visit,
            rules,
            overlay_registry,
            &mut emit,
            &mut pings,
        );
        let crate::sim::combat::CombatEmit {
            effects,
            fire_events,
            // The receiver already committed these inline before returning.
            damage_events: _,
            remove_attack: _,
            unit_facing: _,
            spawn_target_updates: _,
            drain_links: _,
        } = emit;
        let receipt = damage_consequences::DamageConsequences::live_fire(
            effects,
            pings,
            run.finish(),
            fire_events,
        )
        .commit(self, rules, overlay_registry, frame_effects);
        #[cfg(test)]
        if let Some(id) = observed_direct {
            crate::sim::combat::receiver_fixture::observe_fire_visit(self, id, "return");
        }
        receipt
    }

    /// The commit of a visit that fires nothing: no consequences, but it
    /// still delivers the overlay grid's pending navigation receipts and the
    /// smudge grid's dirty cells, as [`Self::commit_fire_visit`] does.
    pub(crate) fn commit_no_fire(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        frame_effects: FrameEffects<'_>,
    ) -> damage_consequences::DamageCommitReceipt {
        damage_consequences::DamageConsequences::live_fire(
            Default::default(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .commit(self, rules, overlay_registry, frame_effects)
    }

    /// Commit a completed Bullet's detonation while its current Logic slot and
    /// physical object are still present. The caller retires the Bullet only
    /// after this transaction returns.
    pub(crate) fn commit_logic_projectile_detonations(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        detonations: &[crate::sim::projectile::ProjectileDetonation],
        frame_effects: FrameEffects<'_>,
    ) -> bool {
        if detonations.is_empty() {
            return false;
        }
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        let commit = crate::sim::combat::world_receiver::commit_projectiles(
            self,
            &mut run,
            detonations,
            rules,
            overlay_registry,
        );
        let terrain_navigation_changed_cells = run.finish();

        #[cfg(test)]
        if let Some(fixture) = self.receiver_fixture.as_mut() {
            let changed = commit.effects.bridge_state_changed;
            fixture
                .tail_effects
                .push((commit.effects, commit.under_attack_events));
            return changed;
        }
        self.absorb_noncombat_damage_effects(
            rules,
            overlay_registry,
            commit.effects,
            commit.under_attack_events,
            terrain_navigation_changed_cells,
            frame_effects,
        )
        .bridge_state_changed
    }

    /// `weapon_index` is FireAt's own argument; `overlay_registry` reaches
    /// the constructor's immediate update.
    pub(crate) fn commit_fired_wave(
        &mut self,
        rules: &RuleSet,
        event: &SimFireEvent,
        wave_type: u8,
        weapon_index: i32,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    ) {
        if let Some(wave) = self.prepare_fired_wave(rules, event, wave_type) {
            // Ares CreateWave (Ares.dll 10055160) stores the BYTE weapon index
            // in the owner's TechnoExt before the constructor runs.
            if rules.ares()
                && let Some(owner) = self.substrate.entities.get_mut(event.attacker_id)
            {
                owner.record_ares_wave_weapon_slot(weapon_index as u8);
            }
            self.admit_fired_wave(event.attacker_id, wave, rules, overlay_registry);
        }
    }

    /// Read the firing transaction directly; construction never installs a second
    /// entity, map, house or RNG authority into the world.
    fn prepare_fired_wave(
        &self,
        rules: &RuleSet,
        event: &SimFireEvent,
        wave_type: u8,
    ) -> Option<crate::sim::wave::Wave> {
        // Only Ares (TechnoClass_Fire_OtherWaves 10056E60) creates the TS
        // laser types 1 and 2.
        debug_assert!(matches!(wave_type, 0 | 3) || (rules.ares() && wave_type < 3));
        let target = match event.target {
            // FireAt aims at the target's vt+0xA4 (`0x006FE1EE`), including
            // a Building's TargetCoordOffset. Wave AI later reads +58 instead.
            crate::sim::combat::TargetKind::Entity(_) => {
                crate::sim::combat::fire_coord::effect_target_coordinate(
                    self,
                    rules,
                    event.target.projectile_target(self),
                )?
            }
            crate::sim::combat::TargetKind::Cell(rx, ry) => self.wave_cell_target_position(rx, ry),
        };
        let wave = if rules.ares() {
            // Ares TechnoClass_Fire_SonicWave/OtherWaves (Ares.dll 10056EF0/
            // 10056E60, hooks 0x6FF449/0x6FF5F5) build both through CreateWave
            // 10055160, which passes &[ESP+0x44] first and &[ESP+0x88] second,
            // and registers the firing weapon in WaveExt.
            crate::sim::wave::Wave::new_owned(
                wave_type,
                event.attacker_id,
                event.target,
                event.fire_coord,
                target,
            )
            .with_ares_weapon(event.weapon_id)
        } else {
            // Sonic 0x006FF465 and Magnetic 0x006FF63C pass the constructor
            // &[ESP+0x88], this target coordinate (0x006FE204), first and
            // &[ESP+0x44], the launch source (`event.fire_coord`: GetFLH or a
            // Dropping projectile's GetCoords), second.
            crate::sim::wave::Wave::new_owned(
                wave_type,
                event.attacker_id,
                event.target,
                target,
                event.fire_coord,
            )
        };
        Some(wave)
    }

    /// Commit identity, constructor cleanup and immediate Logic admission in their
    /// original order. The receiver keeps ownership of all combat/map state.
    fn admit_fired_wave(
        &mut self,
        attacker_id: u64,
        mut wave: crate::sim::wave::Wave,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    ) {
        let stable_id = self.substrate.allocate_stable_id();
        if !wave.constructor_distance_is_live() {
            // Constructor UnInit precedes registration and unique identity,
            // but FireAt stores the returned dead pointer. The stable id only
            // represents that same-frame deferred cleanup window.
            self.waves.spawn(stable_id, wave);
            self.active_wave_links.insert(attacker_id, stable_id);
            let retired =
                self.retire_non_entity_object(stable_id, UninitContext::with_rules(rules));
            debug_assert!(retired);
            return;
        }
        // 75EAA4 calls Create_ID410230 only after the short-distance abort.
        // The Scenario-owned cursor is separate from Rust's stable handle;
        // this chain has no consumer of the Wave's numeric ID itself.
        self.next_native_runtime_id();
        // Constructor75E950 runs an immediate Update_Wave762AF0, including
        // current target+58 and GetFLH(0), before the first Logic AI visit.
        let context = self.wave_update_context(&wave, rules, overlay_registry);
        let terminal = wave.initialize(context, self.resolved_terrain.as_ref());
        self.admit_wave(stable_id, wave);
        self.active_wave_links.insert(attacker_id, stable_id);
        if terminal {
            let retired =
                self.retire_non_entity_object(stable_id, UninitContext::with_rules(rules));
            debug_assert!(retired);
        }
    }

    /// Visit the non-Techno Logic objects from `first_tail_id` on, for
    /// fixtures that run without the live object pass (the receiver fixture's
    /// combat pass, a bullet's flight frames). FireAt appends each bullet,
    /// muzzle anim and wave to the Logic vector as it fires, and
    /// `LogicClass::PerTickUpdate` re-reads the vector's length after every AI
    /// call (`0x0055B613`), so those objects take their first AI later in the
    /// same pass, in append order; an Inviso bullet detonates on that visit.
    /// Anything they append in turn (explosion anims) follows. A detonated
    /// bullet leaves the vector (`LogicClass::Remove @ 0x0055BAE0`), which
    /// shifts the next entry into its slot, and the cursor moves past it: that
    /// entry waits a frame. Production firers append inside the live pass.
    #[cfg(any(test, feature = "test-support"))]
    pub fn visit_combat_tail(
        &mut self,
        first_tail_id: u64,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        frame_effects: FrameEffects<'_>,
    ) -> bool {
        let mut bridge_state_changed = false;
        let mut index = 0;
        while index < self.substrate.logic.len() {
            let stable_id = self.substrate.logic.as_slice()[index];
            if stable_id >= first_tail_id && !self.substrate.entities.contains(stable_id) {
                bridge_state_changed |= self
                    .object_ai_visit_one_with_effects(
                        stable_id,
                        rules,
                        techno_ai::ObjectAiCtx {
                            effects: frame_effects,
                            overlay_registry,
                            ..techno_ai::ObjectAiCtx::default()
                        },
                    )
                    .bridge_state_changed;
            }
            index += 1;
        }
        bridge_state_changed
    }

    /// Walk one Wave damage request in recorded-cell and current Cell-list
    /// order. Each receiver commits before the next occupant is selected, so
    /// fatal UnInit and nested effects are visible to the remaining walk.
    /// This is the receiver walk of `WaveClass::DamageArea` (`0x0075F330`).
    fn commit_logic_wave_damage_request(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        request: &crate::sim::wave::WaveDamageRequest,
        frame_effects: FrameEffects<'_>,
    ) {
        // DamageArea reads WaveClass+0x1D4 at the call boundary. Health and
        // Rust death-animation state do not null that pointer; only the exact
        // PointerExpired callback does. Revalidate the buffered fixture path
        // against the live Wave so an intervening owner UnInit still aborts.
        if self
            .waves
            .get(request.wave_id)
            .and_then(|wave| wave.owner_id())
            != Some(request.firer_id)
        {
            return;
        }

        use crate::sim::occupancy::CellObjectMember as CellObject;

        /// The cell's object list `WaveClass::DamageArea @ 0x0075F330` walks (the
        /// bridge layer's when its height test picks it), in its current order.
        fn current_order(
            occupancy: &crate::sim::occupancy::OccupancyGrid,
            terrain_objects: &crate::sim::terrain_object::TerrainObjectStore,
            rx: u16,
            ry: u16,
            layer: MovementLayer,
        ) -> Vec<CellObject> {
            occupancy
                .cell_objects(rx, ry, layer, terrain_objects.members_at((rx, ry)))
                .collect()
        }

        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        // Wave's synchronous receiver (0x0075F42C) can detonate a DeathWeapon
        // at 0x0070D782. Zero-delay/default-Start impact Anim construction
        // (0x00469C93 -> 0x00422702/0x00424D5A) accesses the live smudge map
        // before returning. Keep that authority resident through recursion.
        // Evidence: active gamemd.exe bodies and caller instructions.
        let mut effects = crate::sim::combat::DeathEffects::default();
        let mut under_attack_events = Vec::new();

        {
            for recorded in &request.recorded_cells {
                let cell = recorded.current_cell(self.resolved_terrain.as_ref());
                // GetWeapon(0) is re-entered exactly once per cell, with the
                // owner's current rank. A null owner aborts DamageArea before
                // any receiver, wall, cliff, or RNG work.
                let Some(firer) = self
                    .waves
                    .get(request.wave_id)
                    .and_then(|wave| wave.owner_id())
                    .and_then(|id| self.substrate.entities.get(id))
                else {
                    break;
                };
                let Some(object_type) = self.interner.object_type(firer.type_ref(), rules) else {
                    break;
                };
                // Ares WaveClass_DamageCell (Ares.dll 10056FA0, hook
                // 0x75F38F) skips GetWeapon(0) for the wave's own weapon.
                let weapon_name = match request.ares_weapon {
                    Some(weapon) => Some(self.interner.resolve(weapon)),
                    None => crate::sim::combat::combat_weapon::primary_for_tier(
                        object_type,
                        firer.veterancy.rank(),
                    ),
                };
                let Some(weapon) = weapon_name.and_then(|name| rules.weapon(name)) else {
                    break;
                };
                let raw_ambient_damage = weapon.ambient_damage;
                let Some(warhead_name) = weapon.warhead.as_deref() else {
                    break;
                };
                let warhead_ref = self.interner.intern(warhead_name);
                let mut shared_damage = raw_ambient_damage;

                // The shared dummy is still a native CellClass entry, so the
                // GetWeapon(0) call above belongs to it too. Its final stamped
                // coordinate cannot own a real cell list, wall, or cliff.
                if !cell.real {
                    continue;
                }
                let (Ok(rx), Ok(ry)) = (u16::try_from(cell.rx), u16::try_from(cell.ry)) else {
                    continue;
                };
                let layer = if crate::sim::cell_kernel::selects_infantry_bridge_layer(
                    cell.structural_bridge,
                    cell.level as u8,
                    request.wave_z,
                ) {
                    MovementLayer::Bridge
                } else {
                    MovementLayer::Ground
                };

                let mut current = current_order(
                    &self.substrate.occupancy,
                    &self.terrain_objects,
                    rx,
                    ry,
                    layer,
                )
                .first()
                .copied();
                while let Some(receiver_object) = current {
                    // Wave75F3E9 reads its current owner again for the comparison
                    // and arg4. A prior callback can have cleared it; arg7 is always null.
                    let firer = self
                        .waves
                        .get(request.wave_id)
                        .and_then(|wave| wave.owner_id());
                    let receiver = match receiver_object {
                        CellObject::Entity(id)
                            if Some(id) != firer
                                && self
                                    .substrate
                                    .entities
                                    .get(id)
                                    .is_some_and(|actor| actor.is_live_on_map()) =>
                        {
                            let event = crate::sim::combat::EntityDamageEvent::direct_receiver(
                                id,
                                shared_damage,
                                0,
                                firer.unwrap_or(crate::sim::combat::RAD_NO_ATTACKER),
                                None,
                                warhead_ref,
                                crate::sim::combat::ReceiverCallFlags {
                                    ignore_defenses: false,
                                    arg6: false,
                                },
                            );
                            Some(crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(
                                event,
                            ))
                        }
                        CellObject::Terrain(id)
                            if self
                                .terrain_objects
                                .get(id)
                                .is_some_and(|tree| tree.is_live() && tree.health() > 0) =>
                        {
                            Some(crate::sim::combat::combat_aoe::AreaDamageReceiver::Terrain(
                                crate::sim::combat::TerrainDamageEvent {
                                    stable_id: id,
                                    rx,
                                    ry,
                                    damage: shared_damage,
                                    distance_leptons: 0,
                                    warhead_ref,
                                    near_center_ic_isolation_eligible: false,
                                    damage_writeback: None,
                                },
                            ))
                        }
                        _ => None,
                    };
                    if let Some(receiver) = receiver {
                        #[cfg(any(test, feature = "test-support"))]
                        self.trace_lifecycle_for_test(
                            LifecycleTestEvent::WaveDamageReceiverSelected {
                                wave_id: request.wave_id,
                                target_id: match receiver_object {
                                    CellObject::Entity(id) | CellObject::Terrain(id) => id,
                                },
                                scenario_rng_state: self.scenario_rng.state(),
                            },
                        );
                        let (nested, mut pings, damage) =
                            crate::sim::combat::world_receiver::commit_receiver(
                                self,
                                &mut run,
                                receiver,
                                rules,
                                overlay_registry,
                            );
                        shared_damage = damage;
                        effects.append(nested);
                        under_attack_events.append(&mut pings);
                    }

                    // Native loads current->NextObject only after its callback.
                    // If UnInit removed the current object, its represented
                    // list link is gone and this walk terminates.
                    let order = current_order(
                        &self.substrate.occupancy,
                        &self.terrain_objects,
                        rx,
                        ry,
                        layer,
                    );
                    current = order
                        .iter()
                        .position(|&item| item == receiver_object)
                        .and_then(|index| order.get(index + 1).copied());
                }

                // ChainReaction's Wave-tail callee (75F44A..75F45F) is a bare
                // RET; Ares 3.0 fills it with CellChainReact (10050DD0). Wall
                // damage follows receivers and reloads raw AmbientDamage,
                // ignoring the shared mutable occupant value.
                if rules.ares() && self.overlay_chain_reacts((rx, ry), overlay_registry) {
                    self.ares_cell_chain_react((rx, ry), rules, overlay_registry, frame_effects);
                }
                if let (Some(grid), Some(registry)) = (self.overlay_grid.as_mut(), overlay_registry)
                    && let Some(overlay_id) = grid.cell(rx, ry).overlay_id
                    && let Some(flags) = registry.flags(overlay_id)
                {
                    let _chain_reaction_no_op = flags.chain_reaction;
                    // Ares 3.0 WaveClass_DamageCell_Wall (1005D7A0, hook
                    // 0x75F46E): only a weapon whose Warhead is `Wall=yes`
                    // damages the wall.
                    if flags.wall
                        && (!rules.ares()
                            || rules
                                .warhead(warhead_name)
                                .is_some_and(|warhead| warhead.wall))
                    {
                        let _wall = {
                            let mut host = SimulationWallRuntimeHost {
                                dirty_cells: &mut self.dirty_cells,
                                zone_grid: &mut self.zone_grid,
                                path_grid: &mut self.path_grid,
                                bridge_state: self.bridge_state.as_ref(),
                                playfield_bounds: self.playfield_bounds,
                            };
                            crate::sim::overlay_grid::damage_wall_overlay_with_runtime_host(
                                grid,
                                registry,
                                self.resolved_terrain.as_mut(),
                                crate::sim::overlay_grid::WallPointerTarget::Real(rx, ry),
                                raw_ambient_damage,
                                &mut self.scenario_rng,
                                Some(&mut host),
                            )
                        };
                        #[cfg(any(test, feature = "test-support"))]
                        effects.wall_mutations.extend(_wall.mutations);
                    }
                }

                // The cliff tail is independent of damage magnitude and
                // Warhead.
                self.roll_cliff_collapse(
                    rx,
                    ry,
                    rules,
                    overlay_registry,
                    frame_effects,
                    &mut effects,
                );
            }
        }

        let terrain_navigation_changed_cells = run.finish();
        if let Some(terrain) = self.resolved_terrain.as_ref() {
            self.real_cell_bridge_flags_0x1180 = terrain.capture_real_cell_bridge_flags_0x1180();
        }
        self.absorb_noncombat_damage_effects(
            rules,
            overlay_registry,
            effects,
            under_attack_events,
            terrain_navigation_changed_cells,
            frame_effects,
        );
    }

    /// The destroyable-cliff roll Wave `DamageArea` and the railgun line
    /// (`0x0070CAE9..0x0070CB2B` at the ground hit, `0x0070CC05..0x0070CC39`
    /// on a Cell target) share. A cell whose tile is a destroyable cliff
    /// (`CellClass::Tile_Is_DestroyableCliff @ 0x00486900`) spends one Scenario
    /// `RandomRanged(0, 99)` draw, including signed chances outside 0..=100,
    /// and collapses (`MapClass::CollapseCliff @ 0x00581140`) when the draw is
    /// below `[CombatDamage] CollapseChance`.
    pub(crate) fn roll_cliff_collapse(
        &mut self,
        rx: u16,
        ry: u16,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        frame_effects: FrameEffects<'_>,
        #[cfg_attr(not(any(test, feature = "test-support")), allow(unused_variables))]
        effects: &mut crate::sim::combat::DeathEffects,
    ) {
        let destroyable_cliff = self
            .resolved_terrain
            .as_ref()
            .is_some_and(|terrain| terrain.is_destroyable_cliff(rx, ry));
        if destroyable_cliff {
            let chance_draw = self.scenario_rng.next_range_u32_inclusive(0, 99) as i32;
            if chance_draw < rules.combat_damage.collapse_chance
                && let Some(mutation) = self.resolved_terrain.as_mut().and_then(|terrain| {
                    terrain.collapse_destroyable_cliff_terrain(
                        rx,
                        ry,
                        overlay_registry.and_then(|registry| registry.cliff_back_rock()),
                        |cell_x, cell_y| {
                            if let Some(grid) = self.overlay_grid.as_mut() {
                                let _ = grid.clear_overlay(cell_x, cell_y);
                            }
                            if let Some(grid) = self.smudge_grid.as_mut() {
                                let _ = grid.clear_cell_slot(cell_x, cell_y);
                            }
                        },
                    )
                })
            {
                // Cliff stamps change Cell+11B without refreshing
                // retained lighting; publish geometry before any later
                // ordered source/owner callback samples these cells.
                self.publish_cell_lighting_levels(
                    mutation
                        .original_footprint
                        .iter()
                        .chain(&mutation.changed_cells)
                        .copied(),
                );
                // Native performs one complete zone rebuild after the
                // two sparse stamps and before its three footprint
                // passes. The Rust navigation owner rebuilds all
                // movement zones as the corresponding single unit.
                self.rebuild_dynamic_navigation(rules);

                // Pass three's externally represented effects remain
                // strictly interleaved: detach this CellClass target,
                // then dirty this radar cell, in old-TMP row order.
                for &coord in &mutation.original_footprint {
                    // Map5814D4/581BE6:70D4A0 then radar, per old footprint cell.
                    let _receipt = self.stop_all_targeting_cell(
                        coord.0,
                        coord.1,
                        rules,
                        overlay_registry,
                        frame_effects,
                    );
                    #[cfg(any(test, feature = "test-support"))]
                    effects.cell_target_detaches.extend(_receipt.cell_detaches);
                    self.dirty_cells.mark_radar([coord]);
                }
                for &coord in &mutation.original_footprint {
                    self.dirty_cells.mark_tactical_once(coord);
                }

                // Resolve the three types in native order, then make
                // two row-major attempts at each of the 15 grid cells.
                // Every representable allocation is successful, so
                // each attempt consumes type, X, Y, and delay draws.
                let anim_types = crate::rules::effect_asset_catalog::CLIFF_COLLAPSE_ANIMS
                    .map(|name| self.interner.intern(name));
                for &(cell_x, cell_y) in &mutation.animation_cells {
                    for _ in 0..2 {
                        let type_index = self.scenario_rng.next_range_u32_inclusive(0, 2) as usize;
                        // 0x0058173A..0x005817C1, 0x00581E40..0x00581EC7: the
                        // first draw offsets Y, the second X.
                        let jitter_y = self.scenario_rng.next_range_u32_inclusive(0, 16) as i32 - 8;
                        let jitter_x =
                            self.scenario_rng.next_range_u32_inclusive(0, 24) as i32 - 12;
                        let level = self
                            .resolved_terrain
                            .as_ref()
                            .expect("collapse terrain retained")
                            .collapse_animation_level(cell_x, cell_y);
                        let delay = self.scenario_rng.next_range_u32_inclusive(0, 2) as u16;
                        let world_coord = crate::sim::anim_class::AnimWorldCoord {
                            x: i32::from(cell_x)
                                .wrapping_mul(256)
                                .wrapping_add(128)
                                .wrapping_add(jitter_x),
                            y: i32::from(cell_y)
                                .wrapping_mul(256)
                                .wrapping_add(128)
                                .wrapping_add(jitter_y),
                            z: i32::from(level).wrapping_mul(104),
                        };
                        let mut descriptor = crate::sim::components::AnimClassSpawnDescriptor::new(
                            anim_types[type_index],
                            cell_x as u16,
                            cell_y as u16,
                            SimFixed::from_num(128 + jitter_x),
                            SimFixed::from_num(128 + jitter_y),
                            level as u8,
                        );
                        descriptor.delay = delay;
                        descriptor.loop_count = 1;
                        descriptor.draw_flags = 0x600;
                        descriptor.z_adjust = 0;
                        descriptor.reverse = false;
                        // AnimClass construction completes before the
                        // next attempt selects its type. This matters
                        // when the selected AnimType consumes Scenario
                        // RNG for RandomRate during construction.
                        let _ = self.spawn_anim_at_world(rules, descriptor, world_coord);
                    }
                }

                let terrain = self
                    .resolved_terrain
                    .as_ref()
                    .expect("collapse terrain retained");
                for &(cell_x, cell_y) in &mutation.changed_cells {
                    if let Some(cell) = terrain.cell(cell_x, cell_y) {
                        self.dynamic_terrain_cells.record(cell);
                    }
                }
            }
        }
    }

    /// Complete one direct object ReceiveDamage call before its caller resumes.
    /// Unlike Apply_area_damage, a direct call has no collected area or area-wide
    /// Iron Curtain isolation decision. Nested deaths, world mutations and their
    /// publication finish before a live cell-list caller reads its successor.
    pub(crate) fn commit_direct_damage_receiver(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        event: crate::sim::combat::EntityDamageEvent,
        frame_effects: FrameEffects<'_>,
    ) -> damage_consequences::DamageCommitReceipt {
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        let (effects, under_attack_events) = crate::sim::combat::world_receiver::commit_entities(
            self,
            &mut run,
            std::slice::from_ref(&event),
            Some(false),
            rules,
            overlay_registry,
        );
        let terrain_navigation_changed_cells = run.finish();
        self.absorb_noncombat_damage_effects(
            rules,
            overlay_registry,
            effects,
            under_attack_events,
            terrain_navigation_changed_cells,
            frame_effects,
        )
    }

    /// `ReceiveDamage(&Health, 0, C4Warhead=, NULL, 1, 1, NULL)` (vt+0x16C):
    /// the self-destruct that ends a flying locomotor's owner when it has
    /// nowhere to go, in Fly's Stop_Moving (`0x004CD0CD`) and landing retry
    /// (`0x004CEBC7`) and Jumpjet's Stop_Moving (`0x0054B6B6`). Native passes
    /// the Health field itself; this uses the shared bridge_ground stock
    /// C4Warhead=Super fatal-path quotient, not general aliased packet
    /// support: override-only early damage-pointer writes remain outside it.
    pub fn receive_own_health_c4(
        &mut self,
        id: u64,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        frame_effects: FrameEffects<'_>,
    ) {
        let Some(health) = self.substrate.entities.get(id).map(|e| e.health.current()) else {
            return;
        };
        let warhead = self.interner.intern(&rules.bridge_warheads.c4_name);
        self.commit_direct_damage_receiver(
            rules,
            overlay_registry,
            crate::sim::combat::EntityDamageEvent::direct_receiver(
                id,
                health,
                0,
                crate::sim::combat::RAD_NO_ATTACKER,
                None,
                warhead,
                crate::sim::combat::ReceiverCallFlags {
                    ignore_defenses: true,
                    arg6: true,
                },
            ),
            frame_effects,
        );
    }

    /// Terrain counterpart of a direct object receiver. Native bridge fallout
    /// forces Object damage, while Terrain's Wood/Immune gate still applies.
    pub(crate) fn commit_direct_terrain_damage_receiver(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        event: crate::sim::combat::TerrainDamageEvent,
        ignore_defenses: bool,
        frame_effects: FrameEffects<'_>,
    ) -> damage_consequences::DamageCommitReceipt {
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        let (effects, under_attack_events, _) = crate::sim::combat::world_receiver::commit_terrain(
            self,
            &mut run,
            event,
            ignore_defenses,
            rules,
            overlay_registry,
        );
        let terrain_navigation_changed_cells = run.finish();
        self.absorb_noncombat_damage_effects(
            rules,
            overlay_registry,
            effects,
            under_attack_events,
            terrain_navigation_changed_cells,
            frame_effects,
        )
    }

    /// Commit one non-combat Apply_area_damage hit list through the ordinary
    /// ReceiveDamage -> death transaction, then hand its deferred outputs back
    /// to the world owner. `hits` remains in CellClass/object-list order; the
    /// combat helper enters a nested DeathWeapon before advancing to the next
    /// hit.
    pub(crate) fn commit_noncombat_aoe_hits(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        hits: &[crate::sim::combat::EntityDamageEvent],
        frame_effects: FrameEffects<'_>,
    ) {
        let receivers = hits
            .iter()
            .copied()
            .map(crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity)
            .collect::<Vec<_>>();
        self.commit_noncombat_aoe_receivers(rules, overlay_registry, &receivers, frame_effects);
    }

    /// World-owned entry for a complete non-combat Apply_area_damage receiver
    /// vector, including TerrainClass records in captured object-list order.
    pub(crate) fn commit_noncombat_aoe_receivers(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        receivers: &[crate::sim::combat::combat_aoe::AreaDamageReceiver],
        frame_effects: FrameEffects<'_>,
    ) -> damage_consequences::DamageCommitReceipt {
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(frame_effects);
        let (effects, under_attack_events, area_result) =
            crate::sim::combat::world_receiver::commit_area_with_dispatch(
                self,
                &mut run,
                receivers,
                rules,
                overlay_registry,
            );
        let terrain_navigation_changed_cells = run.finish();
        let mut receipt = self.absorb_noncombat_damage_effects(
            rules,
            overlay_registry,
            effects,
            under_attack_events,
            terrain_navigation_changed_cells,
            frame_effects,
        );
        receipt.area_result = Some(area_result);
        receipt
    }

    /// World-owned half of a non-combat damage transaction. Physical death
    /// consequences already happened recursively in combat; this consumes the
    /// same lifecycle/presentation/terrain outputs without leaving an alternate
    /// zero-HP object registered for the next LogicClass visit.
    pub(crate) fn absorb_noncombat_damage_effects(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: crate::sim::combat::DeathEffects,
        under_attack_events: Vec<crate::sim::combat::UnderAttackEvent>,
        terrain_navigation_changed_cells: Vec<(u16, u16)>,
        frame_effects: FrameEffects<'_>,
    ) -> damage_consequences::DamageCommitReceipt {
        damage_consequences::DamageConsequences::immediate(
            effects,
            under_attack_events,
            terrain_navigation_changed_cells,
        )
        .commit(self, rules, overlay_registry, frame_effects)
    }

    /// HouseClass::NotifyUnderAttack4F93E0 submits its radar/EVA/Voc before
    /// the dynamic House Tag walk4F95D4. Callbacks may change alliances or
    /// client admission state, so both selection and delivery precede them.
    pub(crate) fn notify_house_under_attack(
        &mut self,
        event: crate::sim::combat::UnderAttackEvent,
        rules: &RuleSet,
        registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        self.submit_under_attack_warning(event, rules, effects);
        self.raise_house_attacked_tags(event.owner, rules, registry, effects);
    }

    /// Unit73851D/738530 and Temporal71B04C/71B05F submit radar/EVA before
    /// returning to their caller. House4F93E0 reaches the same boundary before
    /// its Tags. A later AoE receiver must not overtake this warning.
    pub(crate) fn submit_under_attack_warning(
        &mut self,
        event: crate::sim::combat::UnderAttackEvent,
        rules: &RuleSet,
        effects: FrameEffects<'_>,
    ) {
        Self::dispatch_under_attack_events(
            &self.interner,
            &self.session,
            &self.house_alliances,
            &mut self.sound_events,
            &self.houses,
            &[event],
            rules,
        );
        // Unit7384D8 and Temporal71B009 compare Owner with PlayerPtr before
        // entering their radar/EVA block. Keep all-owner producer facts for
        // replay, but only the reached local Unit call consumes this prefix.
        // HouseNotify can also warn a local ally of a nonlocal building.
        let building_warning = matches!(
            event.line,
            crate::sim::combat::UnderAttackLine::House { .. }
        );
        if building_warning || self.session.current_house() == Some(event.owner) {
            effects.flush_sound(self, rules);
        }
    }

    /// `HouseClass::NotifyUnderAttack @ 0x004F93E0` for a building warning,
    /// plus the ore-miner pings ([`crate::sim::combat::UnderAttackLine`]).
    ///
    /// The victim's own line: the radar diamond (type 4 miner / type 3 base,
    /// `0x004F94E4`/`0x004F9544`) is requested for the victim house; the app
    /// keeps the local-player filter and admits it there. The ally line (`0x004F955D..0x004F95B3`,
    /// a House line reached on every client): every *other* human house that the victim house
    /// lists in its own ally bitfield (`House+0x5788`, read at `0x004F9450`
    /// through `IsAlliedWith`'s one-way rule) hears
    /// `EVA_OurAllyIsUnderAttack` behind `CreateRadarEvent(0x10, cell)`,
    /// unless the victim's country is `MultiplayPassive=` in a non-campaign
    /// mode (`0x004F945D..0x004F9472`). Native has no other rate limit.
    pub(crate) fn dispatch_under_attack_events(
        interner: &StringInterner,
        session: &ScenarioSession,
        house_alliances: &HouseAlliances,
        sound_events: &mut FrameChannel<SimSoundEvent>,
        houses: &Houses,
        events: &[crate::sim::combat::UnderAttackEvent],
        rules: &RuleSet,
    ) {
        let game_mode_nonzero = session.game_mode_nonzero();
        for event in events {
            let Some(object) = interner.object_type(event.victim_type, rules) else {
                continue;
            };
            // House4F9491..4F94A3: a deployed miner needs both predicates.
            // OreMiner producers have already admitted their own victims.
            // Native corpus: tools/spatial_oracle/temporal_house_notice.json.
            let (miner, allies) = match event.line {
                crate::sim::combat::UnderAttackLine::OreMiner => (true, false),
                crate::sim::combat::UnderAttackLine::House { allies } => (
                    object.undeploys_into.is_some() && object.resource_gatherer,
                    allies,
                ),
            };
            let event_type = if miner {
                RadarEventType::HarvesterUnderAttack
            } else {
                RadarEventType::BaseUnderAttack
            };
            if event.own_alert {
                sound_events.emit(SimSoundEvent::UnderAttack {
                    rx: event.rx,
                    ry: event.ry,
                    owner: event.owner,
                    miner,
                    radar: RadarEventRequest::new(event_type, event.rx, event.ry),
                });
            }
            if !allies {
                continue;
            }
            let victim_passive = houses
                .get(&event.owner)
                .is_some_and(|house| house.multiplay_passive());
            if game_mode_nonzero && victim_passive {
                continue;
            }
            let listeners: Vec<InternedId> = houses
                .order()
                .iter()
                .copied()
                .filter(|&listener| {
                    listener != event.owner
                        && houses.get(&listener).is_some_and(|house| house.is_human())
                        && house_alliances.is_allied(interner, event.owner, listener)
                })
                .collect();
            for listener in listeners {
                sound_events.emit(SimSoundEvent::AllyUnderAttack {
                    owner: listener,
                    radar: RadarEventRequest::new(
                        RadarEventType::AllyUnderAttack,
                        event.rx,
                        event.ry,
                    ),
                });
            }
        }
    }

    /// `TechnoClass::Death_Announcement @ 0x004D98C0` for damage kills
    /// and the living-hull Squid cull: owner passes `HouseClass::IsHumanPlayer @ 0x0050B6F0`
    /// (`0x004D98CA`; the local player natively, every human house here with
    /// the app filtering), then `CreateRadarEvent(7, cell)` (`0x004D98FE`,
    /// 8-cell dedupe, admitted client-side) gates `EVA_UnitLost`
    /// (`0x004D9911`).
    pub(crate) fn dispatch_unit_lost_events(
        &mut self,
        events: &[crate::sim::combat::UnitLostEvent],
    ) {
        for event in events {
            if !self.owner_is_human(event.owner) {
                continue;
            }
            // Only the Ares event interns its line. A game without Ares must
            // not intern one here: a new ID changes later hashes.
            let ares = event.ares.as_ref().map(|ares| AresUnitLostLine {
                eva: self.interner.intern(&ares.eva),
                radar_event: ares.radar_event,
            });
            self.sound_events.emit(SimSoundEvent::UnitLost {
                owner: event.owner,
                radar: RadarEventRequest::new(RadarEventType::UnitLost, event.rx, event.ry),
                type_id: event.type_id,
                ares,
            });
        }
    }

    /// Observe all three logical RNG objects without exposing mutation.
    pub fn rng_views(&self) -> SimulationRngViews<'_> {
        SimulationRngViews {
            scenario: self.scenario_rng.logical_view(),
            main: self.main_rng.logical_state(),
            mapgen: self.mapgen_rng.logical_view(),
        }
    }

    /// Summarise this tick for cross-engine parity comparison.
    ///
    /// Read-only and side-effect free: the caller decides whether to record it, so
    /// enabling capture cannot perturb the run being measured. The RNG cursor comes from
    /// the main stream, which is the one the original engine exposes globally.
    pub fn parity_digest(&self) -> crate::sim::parity_digest::ParityDigest {
        let views = self.rng_views();
        crate::sim::parity_digest::ParityDigest::capture(
            self.session.tick(),
            self.entities(),
            &self.houses,
            views.main.index_a,
            views.main.index_b,
            views.scenario.index_a,
            views.scenario.index_b,
        )
    }

    /// Capture all three complete logical RNG objects as immutable evidence.
    pub fn rng_state(&self) -> SimulationRngState {
        SimulationRngState {
            scenario: self.scenario_rng.logical_state(),
            main: self.main_rng.logical_state(),
            mapgen: self.mapgen_rng.logical_state(),
        }
    }

    /// LoadContent67E730 does not restore process Main/MapGen. ScenarioLoad
    /// 689470 -> post-read683560 has already reset Scenario to Seed(0).
    /// The candidate stages the one process Main cursor: draws made while the
    /// load is prepared advance it, and the commit moves it into that cell
    /// (`install_fresh_process_main`). In-scenario loading keeps the live
    /// seed and MapGen; the cold shell starts MapGen from the CRT Seed(0)
    /// object (native fixture in world/rng_routing_tests.rs).
    pub(crate) fn retain_process_state_for_load(&mut self, process: SnapshotProcessState<'_>) {
        match process {
            SnapshotProcessState::Live(live) => {
                self.session.record_random_seed(live.session.seed());
                self.main_rng = live.main_rng.staged_copy();
                self.mapgen_rng = live.mapgen_rng.clone();
                self.bind_shared_cell_dummy(live.effective_shared_cell_dummy());
                self.substrate
                    .raw_cell_occupation
                    .retain_process_dummy_from(&live.substrate.raw_cell_occupation);
            }
            SnapshotProcessState::Cold(main) => {
                self.session.record_random_seed(0);
                self.main_rng = main.staged_copy();
                self.mapgen_rng = SimRng::new(0);
            }
        }
    }

    /// Replay reconstructs a fresh launch, then restores its captured startup
    /// clocks/cursors. This is deliberately separate from native player Load,
    /// whose Scenario RNG reset and retained process cursors remain unchanged.
    pub fn restore_replay_startup(
        &mut self,
        session: crate::sim::scenario_session::ScenarioSession,
        scenario: SimRng,
        main: SimRng,
        mapgen: SimRng,
    ) -> Result<(), String> {
        if self.session.tick() != 0
            || self.session.binary_frame() != 0
            || session.tick() != 0
            || session.binary_frame() != 0
        {
            return Err("replay startup must precede the first ordinary frame".into());
        }
        if !self.session.started() {
            return Err(
                "replay startup requires the completed loader's started publication".into(),
            );
        }
        if session.seed() != self.session.seed() || session.map_name() != self.session.map_name() {
            return Err("replay startup seed/map differs from its constructed world".into());
        }
        if !scenario.valid_checkpoint() || !main.valid_checkpoint() || !mapgen.valid_checkpoint() {
            return Err("invalid replay RNG checkpoint".into());
        }
        if session
            .current_house()
            .is_some_and(|owner| !self.houses.contains_key(&owner))
        {
            return Err("replay startup House is absent from the constructed world".into());
        }
        self.session = session;
        // ScenarioSession.started is process state, deliberately serde-skipped.
        // Retain the fresh loader's StartScenario683E75 publication: Tag6E4F60
        // consumes it when adjusting the active trigger traversal cursors.
        self.session.publish_started();
        self.scenario_rng = scenario;
        // Keep the existing process draw capabilities attached when the
        // normal rendered loader already installed its Main owner.
        self.main_rng.install_from(main.into());
        self.mapgen_rng = mapgen;
        Ok(())
    }

    /// Init_Random_Number_System52FC20, ordinary offline menu-load tail
    /// 52E619. The caller supplies the resolved clock/override seed. Both
    /// Scenario and process Main are reseeded, Main in its shared process
    /// cell; MapGen is untouched. In-game options resume does not reach this
    /// caller. Executed full-state controls:
    /// tools/rmg_oracle/vectors/rng.json::menu_rng_cases.
    pub fn initialize_random_number_system(&mut self, seed: u32) {
        self.session.record_random_seed(u64::from(seed));
        self.scenario_rng = SimRng::new(u64::from(seed));
        self.main_rng.install_from(MainRng::new(u64::from(seed)));
    }

    /// Apply the successful load's native MapClass Resize reconstruction to
    /// every modeled field of the fixed fallback CellClass.
    ///
    /// `MouseClass::Load` dispatch at `0x005BE150` routes restored dimensions through
    /// `MapClass::Resize @ 0x00565C10`, whose unconditional call to
    /// `CellClass::Constructor @ 0x0047BBF0` reconstructs the fixed dummy in
    /// place. Player loads reset a detached candidate before fallible restoration,
    /// so a rejected transactional load cannot mutate the running world.
    pub(crate) fn reconstruct_cellclass_dummy_for_map_resize(&mut self) {
        self.effective_shared_cell_dummy()
            .reconstruct_for_map_resize();
        self.trigger_runtime.reconstruct_dummy_for_map_resize();
        self.substrate
            .base_reservations
            .reconstruct_dummy_for_map_resize();
        self.substrate
            .raw_cell_occupation
            .reconstruct_dummy_for_map_resize();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn retain_player_load_process_for_test(&mut self, process: SnapshotProcessState<'_>) {
        self.retain_process_state_for_load(process);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reconstruct_map_dummy_for_test(&mut self) {
        self.reconstruct_cellclass_dummy_for_map_resize();
    }

    /// Adopt the process-global CellClass identity already bound to a load's
    /// resolved grid, before that grid is cloned into Simulation.
    pub fn bind_shared_cell_dummy(&mut self, shared_cell_dummy: SharedCellDummy) {
        self.shared_cell_dummy = shared_cell_dummy.clone();
        if let Some(terrain) = self.resolved_terrain.as_mut() {
            terrain.bind_shared_cell_dummy(shared_cell_dummy);
        }
    }

    /// Rebind a successfully prepared map to the retained process selector.
    /// The map owner keeps its catalogs on the same lazy table identity.
    pub fn bind_tile_variant_selector(
        &mut self,
        selector: crate::map::tile_variant_selector::TileVariantSelector,
    ) {
        if let Some(terrain) = self.resolved_terrain.as_mut() {
            terrain.bind_tile_variant_selector(selector);
        }
    }

    // Read access for the client crate. In-crate code changes these slots only
    // through each sub-owner's operations.
    pub fn interner(&self) -> &crate::sim::intern::StringInterner {
        &self.interner
    }

    pub fn production(&self) -> &ProductionState {
        &self.production
    }

    pub fn session(&self) -> &ScenarioSession {
        &self.session
    }

    pub fn scenario_rng(&self) -> &SimRng {
        &self.scenario_rng
    }

    pub fn main_rng(&self) -> &MainRng {
        &self.main_rng
    }

    pub fn mapgen_rng(&self) -> &SimRng {
        &self.mapgen_rng
    }

    pub fn native_unique_ids(&self) -> Option<&crate::sim::native_identity::NativeUniqueIdCursor> {
        self.native_unique_ids.as_ref()
    }

    pub fn fog(&self) -> &FogState {
        &self.fog
    }

    pub fn house_alliances(&self) -> &HouseAlliances {
        &self.house_alliances
    }

    pub fn sound_events(&self) -> &[SimSoundEvent] {
        self.sound_events.as_slice()
    }

    pub fn lighting_sources(&self) -> &crate::sim::light_sources::LightingSources {
        &self.lighting_sources
    }

    pub fn fire_events(&self) -> &[SimFireEvent] {
        self.fire_events.as_slice()
    }

    pub fn projectiles(&self) -> &crate::sim::projectile::ProjectileStore {
        &self.projectiles
    }

    pub fn waves(&self) -> &crate::sim::wave::WaveStore {
        &self.waves
    }

    pub fn team_script_vm(&self) -> &TeamScriptVm {
        &self.team_script_vm
    }

    pub fn houses(&self) -> &crate::sim::houses::Houses {
        &self.houses
    }

    /// Trigger-runtime read access for external observers. Every mutation
    /// stays with the trigger owners; see [`TriggerRuntime`]'s view
    /// accessors.
    pub fn trigger_runtime(&self) -> &TriggerRuntime {
        &self.trigger_runtime
    }

    pub fn zone_grid(&self) -> Option<&ZoneGrid> {
        self.zone_grid.as_ref()
    }

    pub fn resolved_terrain(&self) -> Option<&ResolvedTerrainGrid> {
        self.resolved_terrain.as_ref()
    }

    pub fn real_cell_bridge_flags_0x1180(&self) -> &RealCellBridgeFlags0x1180 {
        &self.real_cell_bridge_flags_0x1180
    }

    pub fn bridge_state(&self) -> Option<&BridgeRuntimeState> {
        self.bridge_state.as_ref()
    }

    pub fn overlay_grid(&self) -> Option<&crate::sim::overlay_grid::OverlayGrid> {
        self.overlay_grid.as_ref()
    }

    pub fn crate_authority(&self) -> &crate::sim::crates::CrateAuthority {
        &self.crate_authority
    }

    pub(crate) fn crate_slot_updates(&mut self) -> crate::sim::crates::CrateSlotUpdates<'_> {
        crate::sim::crates::CrateSlotUpdates::new(&mut self.crate_authority, &mut self.scenario_rng)
    }

    pub(super) fn reset_crates_after_user_load(
        &mut self,
        saved_land: &SavedCellLandValues,
    ) -> Result<(), crate::sim::snapshot::SnapshotRestoreError> {
        let overlays = self.overlay_grid.as_mut().ok_or(
            crate::sim::snapshot::SnapshotRestoreError::MissingMapAuthorityComponent {
                component: "OverlayGrid",
            },
        )?;
        self.crate_authority.reset_coordinates_after_user_load();
        overlays.reset_crate_fields_after_user_load(saved_land.allocated_cells());
        Ok(())
    }

    pub fn smudge_grid(&self) -> Option<&crate::sim::smudge_grid::SmudgeGrid> {
        self.smudge_grid.as_ref()
    }

    pub fn radiation(&self) -> &crate::sim::radiation::RadiationState {
        &self.radiation
    }

    pub fn playfield_bounds(&self) -> Option<crate::sim::cell_rect::PlayfieldBounds> {
        self.playfield_bounds
    }

    pub fn playfield_size_height(&self) -> Option<i32> {
        self.playfield_size_height
    }

    /// Advances on every frame step and every debug-trainer write. Between
    /// frames the world changes otherwise only through command queues,
    /// interning and per-input selection effects, none of which reach house,
    /// production, power or superweapon state; a presentation cache of values
    /// derived from those holds while this and the rules serial are unchanged.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Mark a write that a presentation cache keyed on [`Self::revision`]
    /// must see.
    pub(crate) fn note_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn playfield_revision(&self) -> u64 {
        self.playfield_revision
    }

    pub fn bridge_explosions(&self) -> &[InternedId] {
        &self.bridge_explosions
    }

    pub fn metallic_debris(&self) -> &[InternedId] {
        &self.metallic_debris
    }

    pub fn radar_terrain_dirty_cells(&self) -> &[(u16, u16)] {
        self.dirty_cells.radar()
    }

    pub fn radar_terrain_dirty_generation(&self) -> u64 {
        self.dirty_cells.radar_generation()
    }

    pub fn power_states(&self) -> &BTreeMap<InternedId, PowerState> {
        self.power_states.as_map()
    }

    pub fn super_weapons(
        &self,
    ) -> &BTreeMap<InternedId, BTreeMap<InternedId, crate::sim::superweapon::SuperWeaponInstance>>
    {
        self.super_weapons.as_map()
    }

    pub fn lightning_storm(&self) -> &crate::sim::superweapon::lightning_storm::LightningStorm {
        &self.lightning_storm
    }

    pub fn psychic_dominator(
        &self,
    ) -> &crate::sim::superweapon::psychic_dominator::PsychicDominatorState {
        &self.psychic_dominator
    }

    pub fn terrain_speed_config(&self) -> &terrain_speed::TerrainSpeedConfig {
        &self.terrain_speed_config
    }

    /// Wire the cliff/slope coefficients from `[General]` into the live
    /// config; it otherwise holds the compiled vanilla defaults.
    pub(crate) fn install_terrain_speed_rules(
        &mut self,
        general: &crate::rules::ruleset::GeneralRules,
    ) {
        self.terrain_speed_config = terrain_speed::TerrainSpeedConfig::from_general(
            general.tracked_uphill,
            general.tracked_downhill,
            general.wheeled_uphill,
            general.wheeled_downhill,
        );
    }

    /// The authored `Full_Init`'s `InitCellAttributes(0)` value-only total,
    /// recorded once by the authored map install.
    pub(crate) fn record_authored_tiberium_value_total(&mut self, total: i32) {
        self.authored_tiberium_value_total = Some(total);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn authored_tiberium_value_total(&self) -> Option<i32> {
        self.authored_tiberium_value_total
    }

    /// A mission or production step placed new objects this frame; the frame
    /// tail folds it into the tick's `spawned_entities`.
    pub(crate) fn note_mission_spawned_entities(&mut self) {
        self.mission_spawned_entities = true;
    }

    /// Every Techno+324 Wave link, by owner.
    pub(crate) fn active_wave_links(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.active_wave_links
            .iter()
            .map(|(&owner, &wave)| (owner, wave))
    }

    /// Objects holding a custom sound loop.
    pub(crate) fn custom_sound_objects(&self) -> impl Iterator<Item = u64> + '_ {
        self.object_custom_sounds.keys().copied()
    }

    pub fn input_delay_ticks(&self) -> u64 {
        self.input_delay_ticks
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_requested
    }

    pub fn base_reservations(&self) -> &crate::sim::cell_rect::CellReservationGrid {
        &self.substrate.base_reservations
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_delete(&self) -> &DeferredDeleteQueue {
        &self.substrate.pending_delete
    }

    pub fn air_slots(&self) -> &crate::sim::occupancy::AirSlotGrid {
        &self.substrate.air_slots
    }

    pub fn next_stable_object_id(&self) -> u64 {
        self.substrate.next_stable_object_id.peek()
    }

    // App and harness entry points into sub-owners. Each runs the sub-owner's
    // own operation; the client never holds a mutable sub-owner.

    /// The loader's GameMode install, at startup or from an admitted save
    /// ([`ScenarioSession::set_game_mode`]).
    pub fn install_session_mode(&mut self, mode: crate::sim::scenario_session::ScenarioGameMode) {
        if mode.is_network() && !self.session.game_mode().is_network() {
            // VERA network adaptation: Init_Random_Number_System52FC20 seeds
            // Scenario/Main, leaving process MapGen alone. MapGen598030 also
            // supplies bridge repair's overlay variants, so a shared match
            // must not inherit each client's unrelated RMG/repair history.
            // Rejoin/watch use this same fresh start before replaying history.
            // On a generated map this also replaces the post-RMG cursor the
            // bootstrap installed (Generate598960 leaves MapGen advanced, and
            // gamemd's repairs continue from it), so a generated network map's
            // repair variants differ from gamemd's for the same map seed. The
            // match seed is the one value every peer, rejoiner and watcher
            // already holds. Truncated to 32 bits as for Scenario/Main, it gives
            // MapGen their seeded state, from which it advances on its own.
            self.mapgen_rng = SimRng::new(self.session.seed());
        }
        self.session.set_game_mode(mode);
    }

    /// The accepted network setup's MaxAhead ([`ScenarioSession::install_network_timing`]).
    pub fn install_network_timing(&mut self, max_ahead_frames: i32) {
        self.session.install_network_timing(max_ahead_frames);
    }

    /// The WOL start's tournament value and clan lists
    /// ([`ScenarioSession::install_wol_start`]).
    pub fn install_wol_start(&mut self, tournament: i32, squad_lists: [Vec<String>; 2]) {
        self.session.install_wol_start(tournament, squad_lists);
    }

    /// The map's waypoints ([`ScenarioSession::install_waypoints`]).
    pub fn install_waypoints(
        &mut self,
        waypoints: &std::collections::HashMap<u32, crate::map::waypoints::Waypoint>,
    ) {
        self.session.install_waypoints(waypoints);
    }

    /// StartScenario683E75 and a committed LoadGame67E6C4 publish A8ED5C=1
    /// ([`ScenarioSession::publish_started`]).
    pub fn publish_scenario_started(&mut self) {
        self.session.publish_started();
    }

    /// MainGame48CEBF and the restart clear A8ED5C ([`ScenarioSession::retire_started`]).
    pub fn retire_scenario_started(&mut self) {
        self.session.retire_started();
    }

    /// BattleControlTerminated686570 on shell return
    /// ([`ScenarioSession::reset_campaign_mission_counter_on_shell_exit`]).
    pub fn reset_campaign_mission_counter_on_shell_exit(&mut self) {
        self.session.reset_campaign_mission_counter_on_shell_exit();
    }

    /// MapSelect5AE1FA/5AE0B8 publishes the selected stage before EvadeSave4C6180.
    pub fn set_campaign_map_stage(&mut self, stage: u16) {
        self.session.set_campaign_map_stage(stage);
    }

    /// The outgoing scene's live ambient Rules writes, returned once it stops
    /// ([`ScenarioLightingState::retire_ambient_change_inputs`]).
    pub fn retire_ambient_change_inputs(
        &mut self,
    ) -> [Option<crate::util::native_x87::NativeF64Bits>; 2] {
        self.session.lighting_mut().retire_ambient_change_inputs()
    }

    /// Harness registration of a house in array order ([`Houses::register`]).
    pub fn register_house(&mut self, house: HouseState) {
        self.houses.register(house);
    }

    /// Harness exemption of `house` from the defeat scan
    /// ([`HouseState::make_multiplay_passive`]); false when it is unknown.
    pub fn make_house_multiplay_passive(&mut self, house: InternedId) -> bool {
        let Some(state) = self.houses.get_mut(&house) else {
            return false;
        };
        state.make_multiplay_passive();
        true
    }

    /// The authored loader runs the final InitCellAttributes sweep on the live
    /// map grid outside the simulation, then installs it again through
    /// [`Self::install_resolved_terrain_for_new_map`].
    pub(crate) fn take_resolved_terrain_for_load(&mut self) -> Option<ResolvedTerrainGrid> {
        self.resolved_terrain.take()
    }

    /// Install the bridge record vector a load builds from the map grid's
    /// CellClass state, or its rebuild after a crate `OverlayClass::Mark` batch.
    pub(crate) fn install_bridge_runtime(&mut self, bridges: BridgeRuntimeState) {
        self.bridge_state = Some(bridges);
    }

    /// Install the map's `[Smudge]` grid and mark the cells it seeded dirty.
    pub(crate) fn install_smudge_grid(&mut self, smudges: SmudgeGrid) {
        self.smudge_grid = Some(smudges);
        Self::flush_smudge_dirty(&mut self.smudge_grid, &mut self.dirty_cells);
    }

    /// Install the native unique-id cursor a scenario prefix plan staged,
    /// before terrain Fill constructs the first map object.
    pub(crate) fn install_native_unique_id_cursor(&mut self, cursor: NativeUniqueIdCursor) {
        self.native_unique_ids = Some(cursor);
    }

    // Client-crate fixtures for operations that take their owners.

    #[cfg(any(test, feature = "test-support"))]
    pub fn bomb_defuse_for_test(&mut self, carrier: u64) {
        Self::bomb_defuse(
            &mut self.substrate,
            &mut self.bombs,
            &mut self.sound_events,
            carrier,
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bomb_list_update_for_test(&mut self, rules: &RuleSet) {
        Self::bomb_list_update(
            &self.interner,
            &mut self.substrate,
            &self.houses,
            &self.resolved_terrain,
            &mut self.bombs,
            &mut self.sound_events,
            rules,
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn light_building_for_test(&mut self, id: u64, rules: &RuleSet) {
        self.light_building(id, rules);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn initialize_campaign_current_house_for_test(
        &mut self,
        ini: &crate::rules::ini_parser::IniFile,
    ) {
        crate::sim::scenario_bootstrap::initialize_campaign_current_house(
            &mut self.session,
            &mut self.houses,
            ini,
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bomb_attach_for_test(&mut self, planter: u64, target: Option<u64>, rules: &RuleSet) {
        self.bomb_attach(planter, target, None, rules);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn suspend_production_for_test(
        &mut self,
        owner: &str,
        category: crate::sim::production::ProductionCategory,
    ) -> bool {
        crate::sim::production::suspend_production(
            &self.interner,
            &mut self.production,
            &self.session,
            owner,
            category,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_trigger_variable_for_test(&mut self, global: bool, index: i32, set: bool) -> bool {
        Self::set_trigger_variable(
            &self.session,
            &mut self.scenario_rng,
            &mut self.trigger_runtime,
            global,
            index,
            set,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_object_display_for_test(
        &mut self,
        id: u64,
        layer: display_layers::DisplayLayer,
    ) {
        Self::submit_object_display(&mut self.substrate, id, layer);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn apply_runtime_bridge_mark_stamp_for_test(
        &mut self,
        stamp: crate::map::bridge_facts::BridgeFlagStamp,
        family: crate::map::bridge_facts::BridgeStampFamily,
    ) {
        Self::apply_runtime_bridge_mark_stamp(
            &mut self.resolved_terrain,
            &mut self.real_cell_bridge_flags_0x1180,
            stamp,
            family,
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_scenario_for_test(&mut self, duration: i32) -> Vec<TriggerEffect> {
        self.session.pause_scenario(duration)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn expire_scenario_pause_for_test(&mut self) -> Vec<TriggerEffect> {
        self.session.expire_scenario_pause()
    }

    // Client-crate fixtures; in-crate tests use the fields.

    #[cfg(any(test, feature = "test-support"))]
    pub fn session_mut_for_test(&mut self) -> &mut ScenarioSession {
        &mut self.session
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fog_mut_for_test(&mut self) -> &mut FogState {
        &mut self.fog
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn substrate_mut_for_test(&mut self) -> &mut ObjectSubstrate {
        &mut self.substrate
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn overlay_grid_mut_for_test(
        &mut self,
    ) -> &mut Option<crate::sim::overlay_grid::OverlayGrid> {
        &mut self.overlay_grid
    }

    /// One live overlay cell for a fixture, over an empty grid sized to the
    /// terrain when none is installed yet.
    #[cfg(any(test, feature = "test-support"))]
    pub fn overlay_cell_mut_for_test(
        &mut self,
        rx: u16,
        ry: u16,
    ) -> &mut crate::sim::overlay_grid::OverlayCell {
        let terrain = self
            .resolved_terrain
            .as_ref()
            .expect("an overlay fixture needs terrain");
        let (width, height) = (terrain.width(), terrain.height());
        self.overlay_grid
            .get_or_insert_with(|| OverlayGrid::new(width, height))
            .cell_mut_for_test(rx, ry)
    }

    /// One overlay placed for a fixture with the Land, blocking and Zone it
    /// projects onto the Cell ([`recalc_overlay_passability`]), over an empty
    /// grid sized to the terrain when none is installed yet.
    #[cfg(any(test, feature = "test-support"))]
    pub fn place_overlay_for_test(
        &mut self,
        cell: (u16, u16),
        overlay_id: u8,
        data: u8,
        registry: &crate::rules::overlay_types::OverlayTypeRegistry,
    ) {
        let terrain = self
            .resolved_terrain
            .as_mut()
            .expect("an overlay fixture needs terrain");
        let grid = self
            .overlay_grid
            .get_or_insert_with(|| OverlayGrid::new(terrain.width(), terrain.height()));
        grid.place_overlay(cell.0, cell.1, overlay_id, data);
        recalc_overlay_passability(grid, terrain, registry, cell.0, cell.1);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn houses_mut_for_test(&mut self) -> &mut crate::sim::houses::Houses {
        &mut self.houses
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn resolved_terrain_mut_for_test(&mut self) -> &mut Option<ResolvedTerrainGrid> {
        &mut self.resolved_terrain
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn house_alliances_mut_for_test(&mut self) -> &mut HouseAllianceMap {
        self.house_alliances.as_map_mut_for_test()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn scenario_rng_mut_for_test(&mut self) -> &mut SimRng {
        &mut self.scenario_rng
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn super_weapons_mut_for_test(
        &mut self,
    ) -> &mut BTreeMap<InternedId, BTreeMap<InternedId, crate::sim::superweapon::SuperWeaponInstance>>
    {
        self.super_weapons.map_mut_for_test()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_sound_events_for_test(&mut self) -> Vec<SimSoundEvent> {
        self.sound_events.take_for_test()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn crate_authority_mut_for_test(&mut self) -> &mut crate::sim::crates::CrateAuthority {
        &mut self.crate_authority
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn radiation_mut_for_test(&mut self) -> &mut crate::sim::radiation::RadiationState {
        &mut self.radiation
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn power_states_mut_for_test(&mut self) -> &mut BTreeMap<InternedId, PowerState> {
        self.power_states.map_mut_for_test()
    }

    /// The power fixture's assessment of every House from the live buildings.
    #[cfg(any(test, feature = "test-support"))]
    pub fn assess_power_for_test(&mut self, rules: &RuleSet) {
        crate::sim::power_system::tick_power_states(
            &mut self.power_states,
            &mut self.substrate.entities,
            rules,
            &self.interner,
            self.session.binary_frame(),
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lighting_sources_mut_for_test(
        &mut self,
    ) -> &mut crate::sim::light_sources::LightingSources {
        &mut self.lighting_sources
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bridge_state_mut_for_test(&mut self) -> &mut Option<BridgeRuntimeState> {
        &mut self.bridge_state
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn playfield_bounds_mut_for_test(
        &mut self,
    ) -> &mut Option<crate::sim::cell_rect::PlayfieldBounds> {
        &mut self.playfield_bounds
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_playfield_bounds_for_test(
        &mut self,
        bounds: Option<crate::sim::cell_rect::PlayfieldBounds>,
    ) {
        self.playfield_bounds = bounds;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_playfield_size_height_for_test(&mut self, height: Option<i32>) {
        self.playfield_size_height = height;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn playfield_size_height_mut_for_test(&mut self) -> &mut Option<i32> {
        &mut self.playfield_size_height
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_rule_handles_for_test(
        &mut self,
        handles: Option<crate::sim::type_handle_table::ResolvedRuleHandles>,
    ) {
        self.rule_handles = handles;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_quit_requested_for_test(&mut self, requested: bool) {
        self.quit_requested = requested;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_connection_lost_for_test(&mut self, lost: bool) {
        self.connection_lost = lost;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_terrain_speed_config_for_test(&mut self, config: terrain_speed::TerrainSpeedConfig) {
        self.terrain_speed_config = config;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn link_active_wave_for_test(&mut self, owner: u64, wave: u64) {
        self.active_wave_links.insert(owner, wave);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn waves_mut_for_test(&mut self) -> &mut crate::sim::wave::WaveStore {
        &mut self.waves
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lightning_storm_mut_for_test(
        &mut self,
    ) -> &mut crate::sim::superweapon::lightning_storm::LightningStorm {
        &mut self.lightning_storm
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn projectiles_mut_for_test(&mut self) -> &mut crate::sim::projectile::ProjectileStore {
        &mut self.projectiles
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn main_rng_mut_for_test(&mut self) -> &mut MainRng {
        &mut self.main_rng
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn interner_mut_for_test(&mut self) -> &mut crate::sim::intern::StringInterner {
        &mut self.interner
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn psychic_dominator_mut_for_test(
        &mut self,
    ) -> &mut crate::sim::superweapon::psychic_dominator::PsychicDominatorState {
        &mut self.psychic_dominator
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn production_mut_for_test(&mut self) -> &mut ProductionState {
        &mut self.production
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn native_unique_ids_mut_for_test(
        &mut self,
    ) -> &mut Option<crate::sim::native_identity::NativeUniqueIdCursor> {
        &mut self.native_unique_ids
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn mapgen_rng_mut_for_test(&mut self) -> &mut SimRng {
        &mut self.mapgen_rng
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn real_cell_bridge_flags_0x1180_mut_for_test(&mut self) -> &mut RealCellBridgeFlags0x1180 {
        &mut self.real_cell_bridge_flags_0x1180
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn metallic_debris_mut_for_test(&mut self) -> &mut Vec<InternedId> {
        &mut self.metallic_debris
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_fire_events_for_test(&mut self) {
        self.fire_events.clear_for_test();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bridge_explosions_mut_for_test(&mut self) -> &mut Vec<InternedId> {
        &mut self.bridge_explosions
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn base_reservations_mut_for_test(
        &mut self,
    ) -> &mut crate::sim::cell_rect::CellReservationGrid {
        &mut self.substrate.base_reservations
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_next_stable_object_id_for_test(&mut self, next: u64) {
        self.substrate.next_stable_object_id.set_for_test(next);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn anims_mut_for_test(&mut self) -> &mut crate::sim::anim_class::AnimStore {
        &mut self.substrate.anims
    }

    /// Saved isometric-tile replacements, reapplied on restore.
    pub fn dynamic_terrain_cells(&self) -> &crate::map::resolved_terrain::DynamicTerrainCells {
        &self.dynamic_terrain_cells
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn dynamic_terrain_cells_mut_for_test(
        &mut self,
    ) -> &mut crate::map::resolved_terrain::DynamicTerrainCells {
        &mut self.dynamic_terrain_cells
    }

    /// Install a newly constructed map grid and capture the real CellClass
    /// `0x1180` value authority after row-major OverlayPack marking.
    pub fn install_resolved_terrain_for_new_map(&mut self, resolved_terrain: ResolvedTerrainGrid) {
        let grid = resolved_terrain.cell_grid();
        self.houses.configure_cell_grid(grid);
        self.terrain_objects.configure_cell_grid(grid);
        self.bind_shared_cell_dummy(resolved_terrain.shared_cell_dummy());
        self.real_cell_bridge_flags_0x1180 =
            resolved_terrain.capture_real_cell_bridge_flags_0x1180();
        self.dynamic_terrain_cells.clear();
        self.resolved_terrain = Some(resolved_terrain);
        // A fresh grid restarts its mutation epoch; drop any plane keyed on the old one.
        self.movement_pass_cache = Default::default();
    }

    /// Apply one live runtime setter and update only the allocated real-cell
    /// serialized values it changed. Missing slots remain owned solely by the
    /// process dummy and are intentionally absent from Scenario payload.
    #[cfg(any(test, feature = "test-support"))]
    pub fn apply_runtime_bridge_flag_stamp(
        &mut self,
        stamp: crate::map::bridge_facts::BridgeFlagStamp,
    ) {
        let Some(terrain) = self.resolved_terrain.as_ref() else {
            return;
        };
        if !terrain.bridge_flag_authority_matches_shape(&self.real_cell_bridge_flags_0x1180) {
            self.real_cell_bridge_flags_0x1180 = terrain.capture_real_cell_bridge_flags_0x1180();
        }
        let updates = self
            .resolved_terrain
            .as_mut()
            .expect("terrain presence checked before runtime bridge setter")
            .apply_runtime_bridge_flag_stamp(stamp);
        for (index, flags) in updates {
            self.real_cell_bridge_flags_0x1180
                .set_allocated_cell(index, flags);
        }
    }

    /// High-bridge anchor construction uses the same literal setter as bridge
    /// damage/repair, but it additionally creates the family/anchor relations
    /// from which Rust derives live bridge topology.
    pub(crate) fn apply_runtime_bridge_mark_stamp(
        resolved_terrain: &mut Option<ResolvedTerrainGrid>,
        real_cell_bridge_flags_0x1180: &mut RealCellBridgeFlags0x1180,
        stamp: crate::map::bridge_facts::BridgeFlagStamp,
        family: crate::map::bridge_facts::BridgeStampFamily,
    ) {
        let Some(terrain) = resolved_terrain.as_ref() else {
            return;
        };
        if !terrain.bridge_flag_authority_matches_shape(real_cell_bridge_flags_0x1180) {
            *real_cell_bridge_flags_0x1180 = terrain.capture_real_cell_bridge_flags_0x1180();
        }
        let updates = resolved_terrain
            .as_mut()
            .expect("terrain presence checked before runtime bridge Mark setter")
            .apply_runtime_bridge_mark_stamp(stamp, family);
        for (index, flags) in updates {
            real_cell_bridge_flags_0x1180.set_allocated_cell(index, flags);
        }
    }

    /// Synthetic fixtures may assign a detached grid directly. Production
    /// construction binds both owners, but gameplay must still read the live
    /// handle attached to the actual CellClass table it queried.
    pub fn effective_shared_cell_dummy(&self) -> SharedCellDummy {
        self.resolved_terrain
            .as_ref()
            .map(ResolvedTerrainGrid::shared_cell_dummy)
            .unwrap_or_else(|| self.shared_cell_dummy.clone())
    }

    /// Install the Scenario cursor advanced by the pre-IsoMapPack Fill pass.
    /// Called only by sim's opaque bootstrap owner; Main remains independently
    /// owned by the terrain variant selector.
    pub(super) fn install_terrain_load_advanced_scenario_rng(&mut self, scenario_rng: SimRng) {
        self.scenario_rng = scenario_rng;
    }

    /// Install the Main cursor advanced by one-time terrain variant-table
    /// generation. Called only by sim's opaque bootstrap owner; Scenario
    /// remains independently owned by the Fill pass.
    pub(super) fn install_variant_advanced_main_rng(&mut self, main_rng: SimRng) {
        self.main_rng = main_rng.into();
    }

    /// Bind a successful fresh or saved scenario to the retained process Main
    /// cell: its staged cursor moves into the process cell, and the
    /// simulation continues from that cursor in a cell of its own.
    /// App orchestration must first cancel the outgoing playback callbacks.
    ///
    /// Residual (sim-scale deviation, docs/sim-thread.md): gamemd's one Main
    /// RNG serves the logic's sounds and the interface alike; here the
    /// simulation thread and the app each draw their own copy from the
    /// install on. Main is outside saves and the state hash, so only which
    /// random voice or variation plays can differ from gamemd.
    pub fn install_fresh_process_main(&mut self, process: &MainRng) {
        let staged = std::mem::replace(&mut self.main_rng, process.shared_owner());
        process.install_from(staged);
        self.main_rng = process.detached_copy();
    }

    /// Install the process MapGen cursor prepared by the bootstrap owner.
    pub(super) fn install_generated_mapgen_rng(&mut self, mapgen_rng: SimRng) {
        self.mapgen_rng = mapgen_rng;
    }

    /// Publish a completed RMG run into the resident process cursor. Original
    /// Generate598960 advances MapGen in place and returns without restoring
    /// it; preview OK/Cancel leave it unchanged (59664C,59951F..599527).
    pub fn install_mapgen_continuation(
        &mut self,
        continuation: crate::rng_continuation::MapGenRngContinuation,
    ) {
        self.install_generated_mapgen_rng(SimRng::from_mapgen_continuation(continuation));
    }

    /// Carry the resident process cursor through a fresh Scenario replacement.
    /// Original52FC20 reseeds Scenario/Main only. The outgoing world remains
    /// inactive throughout loading, so this opaque snapshot has no competing
    /// draw authority and the fresh bootstrap consumes it exactly once.
    pub fn mapgen_continuation_for_fresh_load(
        &self,
    ) -> crate::rng_continuation::MapGenRngContinuation {
        self.mapgen_rng.mapgen_continuation()
    }

    /// Campaign ClearScene/SetDefaults retain these Scenario flag bits. The
    /// inactive loader can carry their existing owners' draw-free projection
    /// through map reads without creating a second mutable flags word.
    /// Original683610/686B20; cold Scenario ctor6833F3 word0x8088.
    pub fn retained_campaign_special_flags(&self) -> crate::map::basic::SpecialFlagsSection {
        crate::map::basic::SpecialFlagsSection {
            inert: Some(self.session.no_damage()),
            tiberium_grows: Some(self.session.tiberium_grows_flag()),
            tiberium_spreads: Some(self.session.tiberium_spreads_flag()),
            destroyable_bridges: Some(
                self.bridge_state
                    .as_ref()
                    .is_none_or(|state| state.is_destroyable()),
            ),
            harvester_immune: Some(self.session.harvester_immune()),
            ..Default::default()
        }
    }

    /// Create a new empty simulation with the test fixtures' seed. Test builds
    /// only: a launch constructs through `ScenarioDescriptor`
    /// (`Simulation::from_descriptor`, `ScenarioBootstrapRng::into_simulation`),
    /// so no match can start on the default seed (AT-3).
    #[cfg(any(test, feature = "test-support"))]
    pub fn new() -> Self {
        Self::with_seed(DEFAULT_SIM_SEED)
    }

    /// Bind the interner's type handles ([`StringInterner::bind_types`]) and
    /// build the pre-resolved rule handles beside them. Call once at sim init
    /// AFTER `intern_rule_type_ids`, and again after load once the RuleSet is
    /// available. Idempotent: the warhead names are already interned on every
    /// re-resolution path, so serialized interner state cannot grow or reorder
    /// (a save made before MoveFlash's name was interned here gains it at the
    /// end on load).
    ///
    /// MoveFlash (Rules+0xBB4) enters the interner here, after the rules
    /// types, as it does in every game of a match: a LAN or online flash only
    /// looks its name up (`spawn_move_flash`), since a name only the clicking
    /// game added would renumber that game's later names.
    ///
    /// [`StringInterner::bind_types`]: crate::sim::intern::StringInterner::bind_types
    pub fn resolve_type_handles(&mut self, rules: &RuleSet) {
        self.interner.bind_types(rules);
        self.rule_handles = Some(crate::sim::type_handle_table::ResolvedRuleHandles::resolve(
            rules,
            &mut self.interner,
        ));
        if !rules.general.move_flash.name.is_empty() {
            self.interner.intern(&rules.general.move_flash.name);
        }
    }

    /// Intern every rules type id (infantry, vehicle, aircraft, building,
    /// `[SuperWeaponTypes]`) so `interner.get(type_id)` succeeds for any type
    /// this ruleset references, and a command naming one carries the same id
    /// in every world built from these rules: the Chrono Warp is clicked
    /// without ever being granted. Moved from `RuleSet::intern_all_ids` (F04):
    /// interning is sim-side work over rules-owned canonical names.
    pub fn intern_rule_type_ids(&mut self, rules: &RuleSet) {
        for id in rules
            .infantry_ids
            .iter()
            .chain(&rules.vehicle_ids)
            .chain(&rules.aircraft_ids)
            .chain(&rules.building_ids)
            .chain(&rules.super_weapon_order)
        {
            self.interner.intern(id);
        }
    }

    /// Resolve the rules-owned ordered AnimType lists in this world's interner.
    /// These IDs are derived, never portable between independently constructed
    /// worlds. Native ReadGeneral owns the list names/order; both map binding
    /// and snapshot restoration project those names through this one writer.
    pub fn resolve_rule_animation_lists(&mut self, rules: &RuleSet) {
        self.bridge_explosions = rules
            .bridge_rules
            .explosions
            .iter()
            .map(|name| self.interner.intern(name))
            .collect();
        self.metallic_debris = rules
            .general
            .metallic_debris
            .iter()
            .map(|name| self.interner.intern(name))
            .collect();
    }

    /// Pre-resolved rule handles for combat comparisons.
    ///
    /// # Panics
    /// Panics if `resolve_type_handles` has not run (init and load both call it
    /// before any combat tick).
    pub fn rule_handles(&self) -> crate::sim::type_handle_table::ResolvedRuleHandles {
        self.rule_handles.expect(
            "Simulation::resolve_type_handles must run at sim init \
             before combat reads warhead handles",
        )
    }

    /// The rule handles, or `None` before `resolve_type_handles` has run.
    pub(crate) fn resolved_rule_handles(
        &self,
    ) -> Option<crate::sim::type_handle_table::ResolvedRuleHandles> {
        self.rule_handles
    }

    pub fn take_fps_unit_control(&mut self, id: u64, rules: &RuleSet) {
        if self.fps_controlled_entity == Some(id) {
            return;
        }
        if self.session.game_mode().is_network() {
            self.set_fps_controlled_entity(Some(id));
            return;
        }
        let Some(entity) = self.substrate.entities.get(id) else {
            return;
        };
        let owner = self.interner.resolve(entity.owner()).to_owned();
        // Clear the unit's RTS order before direct control takes ownership.
        self.apply_command_with_overlays(
            &owner,
            &Command::Stop { entity_id: id },
            rules,
            Some(rules.overlay_registry()),
            FrameEffects::default(),
        );
        self.set_fps_controlled_entity(Some(id));
    }

    fn local_fps_controlled_entity(&self) -> Option<u64> {
        self.fps_controlled_entity
            .filter(|_| !self.session.game_mode().is_network())
    }

    /// Set or clear the entity piloted directly by standalone 3D FPS mode, and immediately reveal
    /// fog around its position for the local viewer so FPS & 2D PiP never open into black shroud.
    pub fn set_fps_controlled_entity(&mut self, id: Option<u64>) {
        if let Some(prev_id) = self.fps_controlled_entity {
            self.restore_rts_unit_control(prev_id);
            self.clear_fps_magnet_wave_for(prev_id);
        }
        self.fps_controlled_entity = id;
        self.fps_recent_target = None;
        self.fps_air_landed = false;
        self.fps_aircraft_rtb = None;
        self.fps_aim_world_hint = None;
        self.fps_fire_feedback = None;
        self.fps_miner_auto_return = None;
        self.fps_firing_held = false;
        self.fps_force_fire_held = false;
        self.fps_sov_yuri_state = fps_units_sov_yuri::FpsSovYuriModeState::default();
        self.fps_passenger_cooldowns.clear();
        self.fps_open_topped_last_aim = None;
        self.fps_magnet_beam = None;
        if let Some(held) = self.fps_magnet_held.take()
            && !self.fps_magnet_falling.contains(&held)
        {
            self.fps_magnet_falling.push(held);
        }
        if let Some(uid) = id {
            if let Some(ent) = self.substrate.entities.get_mut(uid) {
                ent.attack_target.set(None);
                ent.navigation.stop_moving();
                ent.navigation.store_nav_com(None);
            }
            self.reveal_fps_surroundings();
        } else {
            self.fps_direct_move = None;
        }
    }

    pub fn set_fps_combat_scales(&mut self, rof_percent: u16, range_percent: u16) {
        self.fps_rof_percent = rof_percent.clamp(25, 1000);
        self.fps_range_percent = range_percent.clamp(50, 1000);
    }

    pub fn fps_rof_mult(&self) -> f32 {
        (f32::from(self.fps_rof_percent.clamp(25, 1000)) / 100.0).max(0.25)
    }

    pub fn fps_range_mult(&self) -> f32 {
        (f32::from(self.fps_range_percent.clamp(50, 1000)) / 100.0).max(0.5)
    }

    pub fn fps_magnet_held(&self) -> Option<u64> {
        self.fps_magnet_held
    }

    pub fn is_magnet_airborne(&self, id: u64) -> bool {
        self.fps_magnet_held == Some(id) || self.fps_magnet_falling.contains(&id)
    }

    fn clear_fps_magnet_wave_for(&mut self, caster_id: u64) {
        if let Some(wid) = self.active_wave_links.remove(&caster_id) {
            let _ = self.unregister_logic_object(wid);
            self.waves.remove(wid);
        }
    }

    /// Update active FPS Magnetron (`TELE`) hold-to-levitate / release-to-drop beam state and return
    /// current visual beam endpoint in world space.
    pub fn set_fps_magnet_beam(
        &mut self,
        cmd: Option<(u64, Option<u64>, [f32; 3])>,
    ) -> Option<[f32; 3]> {
        let prev_caster = self.fps_magnet_beam.map(|(cid, _, _)| cid);
        self.fps_magnet_beam = cmd;
        let Some((caster_id, hint_tid, aim_world)) = cmd else {
            if let Some(cid) = prev_caster {
                self.clear_fps_magnet_wave_for(cid);
            }
            if let Some(held) = self.fps_magnet_held.take()
                && !self.fps_magnet_falling.contains(&held)
            {
                self.fps_magnet_falling.push(held);
            }
            return None;
        };
        let target_id = self.fps_magnet_held.or(hint_tid).filter(|&t| t != caster_id);
        if let Some(tid) = target_id
            && let Some(ent) = self.substrate.entities.get(tid)
            && ent.lifecycle.object_alive()
            && !ent.lifecycle.in_limbo()
        {
            let loc = crate::sim::movement::ground_pose::object_location(
                ent,
                self.resolved_terrain.as_ref(),
            );
            let tx = loc.x as f32 / 256.0;
            let tz = loc.y as f32 / 256.0;
            let ty = (loc.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                * crate::map::terrain::ELEVATION_TO_WORLD
                + 0.42;
            return Some([tx, ty, tz]);
        }
        Some(aim_world)
    }

    /// Record the local human viewer house whose shroud/fog reveals around the FPS unit.
    pub fn set_fps_viewer_name(&mut self, viewer_name: Option<&str>) {
        self.fps_viewer_house = viewer_name.and_then(|n| self.interner.get(n));
        if self.fps_controlled_entity.is_some() {
            self.reveal_fps_surroundings();
        }
    }

    /// Sync tight entity-local 3D model AABB offsets `(min_off, max_off)` from 3D presentation
    /// so FPS ray/bullet hit detection binds directly to actual rendered solid model content.
    pub fn update_fps_entity_local_bounds(&mut self, updates: &[(u64, [f32; 3], [f32; 3])]) {
        for &(eid, bmin, bmax) in updates {
            self.fps_entity_local_bounds.insert(eid, (bmin, bmax));
        }
        if self.fps_entity_local_bounds.len() > 2048 {
            self.fps_entity_local_bounds
                .retain(|id, _| self.substrate.entities.get(*id).is_some());
        }
    }

    /// Reveal shroud & live fog around the FPS-controlled entity matching its real RA2 `Sight`
    /// (and covering the isometric vertical lift projection in the 2D PiP while airborne).
    pub(crate) fn reveal_fps_surroundings(&mut self) {
        self.reveal_fps_surroundings_with_rules(None);
    }

    pub(crate) fn reveal_fps_surroundings_with_rules(
        &mut self,
        rules: Option<&crate::rules::ruleset::RuleSet>,
    ) {
        let Some(id) = self.fps_controlled_entity else {
            return;
        };
        let Some((rx, ry, unit_owner, sight_radius, height_lep)) = self
            .substrate
            .entities
            .get(id)
            .filter(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo())
            .map(|e| {
                let raw = self.interner.resolve(e.type_ref());
                let rule_sight = rules
                    .and_then(|r| r.object(raw))
                    .map(|o| o.sight.clamp(4, 14) as u16)
                    .unwrap_or(9);
                let h = crate::sim::movement::air_movement::current_fly_height(
                    e,
                    self.resolved_terrain.as_ref(),
                );
                (e.position.rx(), e.position.ry(), e.owner(), rule_sight, h)
            })
        else {
            return;
        };
        let lift_cells = if height_lep >= crate::util::lepton::HIGH_FLIGHT_THRESHOLD_LEPTONS as i32
        {
            // In 2D isometric projection, 104 leptons lifts the sprite 15 px vertically
            // (0.5 cells NW per 15 px), so reveal along the airborne sight cone as well so the
            // airborne craft never sits inside black shroud in the bottom-left 2D PiP.
            let lift_px = (height_lep as f32 * 15.0)
                / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32;
            (lift_px / 30.0).ceil().clamp(1.0, 8.0) as u16
        } else {
            0
        };
        let viewer = self.fps_viewer_house.or_else(|| self.session.current_house());
        let reveal_for = |fog: &mut crate::sim::vision::FogState, house: InternedId| {
            fog.reveal_fps_circle(house, rx, ry, sight_radius);
            if lift_cells > 0 {
                let air_rx = rx.saturating_sub(lift_cells);
                let air_ry = ry.saturating_sub(lift_cells);
                fog.reveal_fps_circle(house, air_rx, air_ry, (sight_radius / 2).max(5));
            }
        };
        if let Some(v) = viewer {
            reveal_for(&mut self.fog, v);
        }
        if Some(unit_owner) != viewer {
            reveal_for(&mut self.fog, unit_owner);
        }
    }

    /// Set direct straight-line FPS velocity `(vx_cells_per_tick, vz_cells_per_tick, aim_facing)`
    /// bypassing tile pathfinding while FPS mode pilots `fps_controlled_entity`.
    pub fn set_fps_direct_move(&mut self, mv: Option<(f32, f32, u16)>) {
        let was_moving = self
            .fps_direct_move
            .is_some_and(|(vx, vz, _)| vx * vx + vz * vz > 1e-4);
        let now_moving = mv.is_some_and(|(vx, vz, _)| vx * vx + vz * vz > 1e-4);
        if let Some(id) = self.fps_controlled_entity {
            let frame = self.session.binary_frame();
            if let Some(ent) = self.substrate.entities.get_mut(id)
                && let Some(disguise) = ent.disguise.as_mut()
            {
                if now_moving {
                    disguise.clear_unit();
                    disguise.block_reacquisition(frame, 30);
                } else if was_moving && !now_moving {
                    disguise.block_reacquisition(frame, 30);
                }
            }
        }
        self.fps_direct_move = mv;
    }

    /// Update whether the FPS fire trigger is held down so Gattling spin-up / cool-down
    /// and looping sound match original RA2 `RateUp`/`RateDown` per tick.
    pub fn set_fps_firing_held(&mut self, held: bool) {
        self.fps_firing_held = held;
    }

    /// Update whether the FPS player holds `Ctrl` (force-fire). Set before the
    /// magnetron is stepped or a bullet is spawned so both read the same value.
    pub fn set_fps_force_fire_held(&mut self, held: bool) {
        self.fps_force_fire_held = held;
    }

    /// Whether the FPS player selected Boris's airstrike designator with R.
    pub fn fps_boris_is_airstrike_mode(&self, unit_id: u64) -> bool {
        self.fps_sov_yuri_state.boris_mode.get(&unit_id)
            == Some(&fps_units_sov_yuri::FpsBorisWeaponMode::LaserAirstrike)
    }

    /// Whether the given piloted Boomer (`BSUB`) is explicitly switched to
    /// cruise-missile mode (`R`).
    pub fn fps_boomer_is_cruise_mode(&self, unit_id: u64) -> bool {
        self.fps_sov_yuri_state
            .boomer_mode
            .get(&unit_id)
            .copied()
            .unwrap_or_default()
            == fps_units_sov_yuri::FpsBoomerWeaponMode::CruiseMissile
    }

    /// `F` interaction for the piloted unit: Allied adapter first, then the
    /// Soviet/Yuri adapter. Returns a unified result the camera consumes.
    pub fn fps_handle_interact_f(
        &mut self,
        unit_id: u64,
        target_id: Option<u64>,
        aim_cell: Option<(u16, u16)>,
        force_fire: bool,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> FpsInteractResult {
        let facility = fps_units_allied::fps_special_facility_interact_f(
            self,
            unit_id,
            target_id,
            aim_cell,
            force_fire,
            rules,
            overlay_registry,
            effects,
        );
        if facility.consumed {
            return FpsInteractResult {
                consumed: true,
                message: facility.message,
                tracer: facility.tracer,
                new_attached_id: facility.new_attached_id,
                target_damage: facility.target_damage,
            };
        }
        let allied = fps_units_allied::fps_allied_interact_f(
            self,
            unit_id,
            target_id,
            aim_cell,
            rules,
            overlay_registry,
            effects,
        );
        if allied.consumed {
            return FpsInteractResult {
                consumed: true,
                message: allied.message,
                tracer: allied.tracer,
                new_attached_id: allied.new_attached_id,
                target_damage: allied.target_damage,
            };
        }
        let aim = fps_units_sov_yuri::FpsSovYuriAim {
            target_id,
            cell: aim_cell,
            world: None,
            force_fire,
        };
        let mut sov_state = std::mem::take(&mut self.fps_sov_yuri_state);
        let soviet = fps_units_sov_yuri::fps_sov_yuri_interact_f(
            self,
            &mut sov_state,
            unit_id,
            aim,
            rules,
            overlay_registry,
            effects,
        );
        self.fps_sov_yuri_state = sov_state;
        FpsInteractResult {
            consumed: soviet.consumed,
            message: soviet.message,
            tracer: soviet.tracer,
            new_attached_id: soviet.new_attached_id,
            target_damage: None,
        }
    }

    /// `R` special for the piloted unit: Allied adapter first, then the
    /// Soviet/Yuri adapter.
    pub fn fps_handle_special_r(
        &mut self,
        unit_id: u64,
        target_id: Option<u64>,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> FpsInteractResult {
        let allied = fps_units_allied::fps_allied_special_r(
            self,
            unit_id,
            target_id,
            rules,
            overlay_registry,
            effects,
        );
        if allied.consumed {
            return FpsInteractResult {
                consumed: true,
                message: allied.message,
                tracer: allied.tracer,
                new_attached_id: allied.new_attached_id,
                target_damage: allied.target_damage,
            };
        }
        let mut sov_state = std::mem::take(&mut self.fps_sov_yuri_state);
        let soviet = fps_units_sov_yuri::fps_sov_yuri_special_r(
            self,
            &mut sov_state,
            unit_id,
            rules,
            overlay_registry,
            effects,
        );
        self.fps_sov_yuri_state = sov_state;
        FpsInteractResult {
            consumed: soviet.consumed,
            message: soviet.message,
            tracer: soviet.tracer,
            new_attached_id: soviet.new_attached_id,
            target_damage: None,
        }
    }

    fn world_dir_to_ra2_facing(dx: f32, dz: f32) -> u16 {
        let len = (dx * dx + dz * dz).sqrt();
        if len <= 1e-5 {
            return 0;
        }
        let (tx, tz) = (dx / len, dz / len);
        let mut best_step = 0_u8;
        let mut best_dot = -2.0_f32;
        for step in 0..32_u8 {
            let fwd = crate::map::voxel_pose::voxel_body_facing(step) * glam::Vec4::X;
            let wx = fwd.x;
            let wz = -fwd.y;
            let wlen = (wx * wx + wz * wz).sqrt().max(1e-5);
            let d = (wx * tx + wz * tz) / wlen;
            if d > best_dot {
                best_dot = d;
                best_step = step;
            }
        }
        u16::from(best_step) << 11
    }

    fn world_xyz_to_proj_coord(pos: [f32; 3]) -> ProjectileCoord {
        let z_lep = ((pos[1] / crate::map::terrain::ELEVATION_TO_WORLD)
            * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
            .round() as i32;
        ProjectileCoord::new(
            (pos[0] * 256.0).round() as i32,
            (pos[2] * 256.0).round() as i32,
            z_lep,
        )
    }

    /// Keeps `substrate.occupancy` and `entity.lifecycle.cell_marked` consistent
    /// after direct FPS position/layer changes (walk, takeoff, teleport, Magnetron lift).
    /// Airborne entities (`entity_layer != GROUND`) must never occupy cell lists,
    /// otherwise `foot_mark_remove` skips them on retirement and crashes cell blocker queries.
    fn sync_fps_entity_occupancy(&mut self, id: u64, old_rx: u16, old_ry: u16) {
        let terrain_ref = self.resolved_terrain.as_ref();
        let Some((
            new_rx,
            new_ry,
            cell_marked,
            desired_layer,
            sub_cell,
            insertion,
            alive,
        )) = self.substrate.entities.get(id).map(|e| {
            let valid_cell = terrain_ref.is_none_or(|t| {
                t.native_fixed_cell_index(e.position.rx() as i16, e.position.ry() as i16)
                    .is_some()
            });
            let desired = valid_cell
                .then(|| crate::sim::occupancy::cell_list_layer_for_entity(e, terrain_ref))
                .flatten();
            let sub = if e.category() == EntityCategory::Infantry {
                e.sub_cell()
            } else {
                None
            };
            (
                e.position.rx(),
                e.position.ry(),
                e.lifecycle.cell_marked(),
                desired,
                sub,
                crate::sim::occupancy::CellListInsertion::from_category(e.category()),
                e.lifecycle.object_alive() && !e.lifecycle.in_limbo(),
            )
        }) else {
            self.substrate.occupancy.remove_on_layer(
                old_rx,
                old_ry,
                id,
                crate::sim::movement::locomotor::MovementLayer::Ground,
            );
            self.substrate.occupancy.remove_on_layer(
                old_rx,
                old_ry,
                id,
                crate::sim::movement::locomotor::MovementLayer::Bridge,
            );
            return;
        };

        let can_occupy = alive && desired_layer.is_some();
        if !can_occupy {
            for (rx, ry) in [(old_rx, old_ry), (new_rx, new_ry)] {
                self.substrate.occupancy.remove_on_layer(
                    rx,
                    ry,
                    id,
                    crate::sim::movement::locomotor::MovementLayer::Ground,
                );
                self.substrate.occupancy.remove_on_layer(
                    rx,
                    ry,
                    id,
                    crate::sim::movement::locomotor::MovementLayer::Bridge,
                );
            }
            // Keep live airborne entities marked (`cell_marked == true`)! Native RA2
            // `is_high_flying` (`Object5F6B90`) requires `cell_marked && height >= 208`;
            // clearing `cell_marked` made FPS aircraft invisible and immune to all enemy AA.
            if alive
                && !cell_marked
                && let Some(e) = self.substrate.entities.get_mut(id)
            {
                let _ = e.lifecycle.admit_mark_down();
            }
            return;
        }
        if !cell_marked
            && let Some(e) = self.substrate.entities.get_mut(id)
        {
            let _ = e.lifecycle.admit_mark_down();
        }

        let target_layer = desired_layer.expect("checked Some above");
        let already_at_target = new_rx == old_rx
            && new_ry == old_ry
            && self.substrate.occupancy.get(new_rx, new_ry).is_some_and(|occ| {
                occ.occupants
                    .iter()
                    .any(|o| o.entity_id == id && o.layer == target_layer)
                    && !occ
                        .occupants
                        .iter()
                        .any(|o| o.entity_id == id && o.layer != target_layer)
            });
        if already_at_target {
            return;
        }
        for (rx, ry) in [(old_rx, old_ry), (new_rx, new_ry)] {
            self.substrate.occupancy.remove_on_layer(
                rx,
                ry,
                id,
                crate::sim::movement::locomotor::MovementLayer::Ground,
            );
            self.substrate.occupancy.remove_on_layer(
                rx,
                ry,
                id,
                crate::sim::movement::locomotor::MovementLayer::Bridge,
            );
        }
        self.substrate
            .occupancy
            .add(new_rx, new_ry, id, target_layer, sub_cell, insertion);
    }

    /// Deprecated FPS chrono adapter kept as a thin delegate: the single
    /// owner of the FPS chrono jump is [`Self::fps_chrono_teleport_to`].
    pub fn fps_chrono_teleport(
        &mut self,
        unit_id: u64,
        target_wx: f32,
        target_wz: f32,
        rules: &crate::rules::ruleset::RuleSet,
    ) -> Result<[f32; 3], &'static str> {
        self.fps_chrono_teleport_to(
            unit_id,
            target_wx,
            target_wz,
            rules,
            FrameEffects::default(),
        )
    }

    pub fn toggle_fps_deploy(
        &mut self,
        rules: &crate::rules::ruleset::RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    ) -> Result<bool, &'static str> {
        let Some(id) = self.fps_controlled_entity else {
            return Err("当前未接管单位");
        };
        let effects = FrameEffects::default();
        if let Some((host_id, embarked)) = self.fps_embarked_host(id) {
            self.fps_direct_move = None;
            return match embarked {
                FpsEmbarkedKind::Garrison => {
                    let ejected = crate::sim::passenger::garrison_eject::sell_building_occupants(
                        self,
                        rules,
                        overlay_registry,
                        host_id,
                        crate::sim::passenger::garrison_eject::GarrisonEjectMode::Release,
                        effects,
                    );
                    if ejected > 0 {
                        Ok(false)
                    } else {
                        Err("驻军无法撤离")
                    }
                }
                FpsEmbarkedKind::Transport => {
                    let unloaded =
                        fps_units_allied::transport_unload_all(self, host_id, rules, overlay_registry, effects);
                    if unloaded > 0 {
                        Ok(false)
                    } else {
                        Err("当前载具无法卸客")
                    }
                }
                FpsEmbarkedKind::Bunker => Err("碉堡内请使用 F 撤离"),
            };
        }
        let Some((cat, raw_type, doing, is_deployed, is_deploying, is_landing)) = self
            .substrate
            .entities
            .get(id)
            .filter(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo() && e.health.current() > 0)
            .map(|e| {
                (
                    e.category(),
                    self.interner.resolve(e.type_ref()).to_string(),
                    e.mission_leaf.as_infantry().map_or(0, |s| s.doing()),
                    e.is_fully_deployed(),
                    e.unit_deploying(),
                    e.landing_for_deploy(),
                )
            })
        else {
            return Err("当前接管单位已失效");
        };
        let effects = FrameEffects::default();
        self.fps_direct_move = None;
        if let Some(ent) = self.substrate.entities.get_mut(id) {
            ent.navigation.stop_moving();
            ent.navigation.store_nav_com(None);
        }

        match cat {
            EntityCategory::Infantry => {
                let Some(object) = rules.object(&raw_type) else {
                    return Err("无法读取步兵配置");
                };
                if !object.deployer {
                    return Err("当前步兵不支持部署");
                }
                let currently_deployed = is_deployed || matches!(doing, 27..=30);
                if currently_deployed {
                    let undeployed_seq = if object.undeploy_delay <= -1 {
                        self.infantry_do_action(id, 31, true, rules, effects)
                            .unwrap_or(false)
                    } else {
                        false
                    };
                    if !undeployed_seq {
                        let _ = self.infantry_do_action(id, 0, true, rules, effects);
                        if let Some(ent) = self.substrate.entities.get_mut(id) {
                            ent.native_crush_immunity.revoke();
                        }
                    }
                    let _ = self.substrate.mission_assign_exact(
                        id,
                        crate::sim::mission::MissionId::from_known(
                            crate::sim::mission::MissionType::Guard,
                        ),
                        self.session.binary_frame(),
                    );
                    let _ = self.assign_destination_represented(id, None, rules, None, effects);
                    Ok(false)
                } else {
                    let _ = self.infantry_mission_unload(id, rules, effects);
                    let after_doing = self
                        .substrate
                        .entities
                        .get(id)
                        .and_then(|e| e.mission_leaf.as_infantry().map(|s| s.doing()))
                        .unwrap_or(0);
                    if !matches!(after_doing, 27..=30) {
                        let _ = self.infantry_do_action(id, 28, true, rules, effects);
                        if let Some(ent) = self.substrate.entities.get_mut(id)
                            && !object.deployed_crushable
                        {
                            ent.native_crush_immunity.grant();
                        }
                    }
                    // For `UndeployDelay >= 0` `DeployFire=` infantry (YURI/YURIPR),
                    // fire the `AreaFire` deploy pulse (`PsiWave`/`SuperPsiWave`) on `G`.
                    if object.deploy_fire && object.undeploy_delay >= 0 {
                        let _ = self.fps_fire_deploy_area_weapon(
                            id,
                            rules,
                            overlay_registry,
                            effects,
                        );
                    }
                    Ok(true)
                }
            }
            EntityCategory::Unit | EntityCategory::Aircraft => {
                let ent_ref = self.substrate.entities.get(id).expect("live entity");
                let (deploy_rx, deploy_ry) = (ent_ref.position.rx(), ent_ref.position.ry());
                let is_mcv = crate::sim::mcv_deploy::is_mcv(self, ent_ref, rules);
                let fires_on_deploy = crate::sim::deploy::unit_fires_on_deploy(self, ent_ref, rules);
                let is_simple = crate::sim::unit_simple_deploy::is_simple_deployer(self, ent_ref, rules);
                let is_transport =
                    crate::sim::transport_unload::is_vehicle_transport_type(self, ent_ref, rules);
                let deploy_to_land = rules.object(&raw_type).is_some_and(|o| o.deploy_to_land);

                if is_mcv {
                    if !crate::sim::deploy::issue_order(self, id, rules, effects) {
                        return Err("当前地形或状态无法展开基地车");
                    }
                    let _ = self
                        .substrate
                        .mission_commence_exact(id, self.session.binary_frame());
                    Ok(true)
                } else if fires_on_deploy {
                    self.unit_deploy_fire_unload(id, rules, overlay_registry, effects);
                    Ok(true)
                } else if is_simple {
                    let currently_deployed = is_deployed || is_deploying || is_landing;
                    if currently_deployed {
                        if deploy_to_land {
                            self.fps_air_landed = false;
                        }
                        if is_landing && !is_deployed {
                            if let Some(ent) = self.substrate.entities.get_mut(id) {
                                ent.clear_landing_for_deploy();
                            }
                        } else {
                            let _ = self.update_unit_simple_deploy(id, false, rules, effects);
                        }
                        Ok(false)
                    } else {
                        if deploy_to_land
                            && !self.can_deploy_to_land_at(id, (deploy_rx, deploy_ry), rules)
                        {
                            return Err("下面地形不够平，无法部署");
                        }
                        if deploy_to_land {
                            self.fps_air_landed = true;
                            if let Some(ent) = self.substrate.entities.get_mut(id) {
                                ent.request_landing_for_deploy();
                            }
                        }
                        let _ = self.mission_queue_exact(
                            id,
                            crate::sim::mission::MissionId::from_known(
                                crate::sim::mission::MissionType::Unload,
                            ),
                            0,
                            self.session.binary_frame(),
                            &crate::sim::mission::authority::LiveReadyInputProvider { rules },
                        );
                        let _ = self
                            .substrate
                            .mission_commence_exact(id, self.session.binary_frame());
                        let _ = self.unit_simple_mission_unload(id, rules, effects);
                        Ok(true)
                    }
                } else if is_transport {
                    // Transports (`BFRT`, `FV`, `LCRF`, `SAPC`) have no deploy stance:
                    // pressing G immediately unloads embarked passengers.
                    let unloaded = fps_units_allied::transport_unload_all(
                        self,
                        id,
                        rules,
                        overlay_registry,
                        effects,
                    );
                    if unloaded > 0 {
                        Ok(true)
                    } else {
                        Err("运输舱内没有可释放的步兵/乘员")
                    }
                } else if rules.object(&raw_type).is_some_and(|o| o.harvester) {
                    let has_cargo = self
                        .substrate
                        .entities
                        .get(id)
                        .and_then(|e| e.miner.as_ref())
                        .is_some_and(|m| !m.cargo().is_empty());
                    if !has_cargo {
                        return Err("矿舱为空，无需倒矿");
                    }
                    if fps_specials_a::fps_unload_miner_if_at_refinery(self, id, rules).is_some() {
                        Ok(true)
                    } else {
                        Err("请先驶近己方精炼厂再按 G 手动倒矿（按 R 自动回矿场）")
                    }
                } else {
                    Err("当前单位不支持部署")
                }
            }
            EntityCategory::Structure => {
                // Deployed miner (`SMIN` -> refinery and back): the building's
                // `Selling` mission packs it up and `finish_undeploy` spawns
                // the `UndeploysInto=` unit with a new stable id.
                let Some(object) = rules.object(&raw_type) else {
                    return Err("无法读取建筑配置");
                };
                if object.infantry_absorb {
                    let ejected = crate::sim::transport_unload::building_mission_unload_absorber(
                        self,
                        rules,
                        id,
                        overlay_registry,
                        effects,
                    );
                    if ejected > 0 {
                        return Ok(false);
                    }
                    return Err("生化反应炉内没有可释放的步兵");
                }
                match fps_specials_a::fps_deploy_special(
                    object,
                    EntityCategory::Structure,
                    rules,
                ) {
                    Some(fps_specials_a::FpsDeploySpecial::BuildingUndeploysInto(_)) => {
                        if !self.undeploy_building(id, rules, overlay_registry, effects) {
                            return Err("当前建筑无法收回成单位");
                        }
                        Ok(false)
                    }
                    _ => Err("当前建筑不支持部署"),
                }
            }
        }
    }

    /// Advance the FPS-controlled entity along its WASD velocity vector using authentic RA2
    /// unit speeds, vehicle hull/turret steering, wall collision, and playfield air-wall bounds.
    pub fn fps_is_walking(&self, entity_id: u64) -> bool {
        self.fps_controlled_entity == Some(entity_id)
            && self
                .fps_direct_move
                .is_some_and(|(vx, vz, _)| vx.hypot(vz) > 1e-3)
            && !self
                .substrate
                .entities
                .get(entity_id)
                .is_some_and(|e| e.is_fully_deployed() || e.unit_deploying() || e.landing_for_deploy())
    }

    pub(super) fn step_fps_direct_control(
        &mut self,
        rules: Option<&crate::rules::ruleset::RuleSet>,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    ) {
        self.step_fps_direct_control_with_effects(rules, overlay_registry, FrameEffects::default());
    }

    /// Advance pending FPS autopilot orders (aircraft airfield RTB + cooldown
    /// reload, or war-miner auto-return to refinery) when no manual WASD input
    /// is overriding them.
    fn step_fps_autopilot_move(
        &mut self,
        id: u64,
        old_rx: u16,
        old_ry: u16,
        cur_xy: [i32; 2],
        rules: Option<&crate::rules::ruleset::RuleSet>,
    ) -> Option<(f32, f32, u16)> {
        if let Some(mut rtb) = self.fps_aircraft_rtb {
            if rtb.aircraft_id != id {
                self.fps_aircraft_rtb = None;
            } else {
                let airfield_live = self.substrate.entities.get(rtb.airfield_id).is_some_and(|b| {
                    b.lifecycle.object_alive() && !b.lifecycle.in_limbo() && b.health.current() > 0
                });
                if !airfield_live {
                    self.fps_aircraft_rtb = None;
                    self.fps_air_landed = false;
                    return None;
                }
                let tx = rtb.target_xy[0] as f32 / 256.0;
                let ty = rtb.target_xy[1] as f32 / 256.0;
                let cx = cur_xy[0] as f32 / 256.0;
                let cy = cur_xy[1] as f32 / 256.0;
                let dx = tx - cx;
                let dy = ty - cy;
                let dist = dx.hypot(dy);
                if dist > 0.25 {
                    self.fps_air_landed = false;
                    let nx = dx / dist;
                    let ny = dy / dist;
                    return Some((nx, ny, Self::world_dir_to_ra2_facing(nx, ny)));
                }
                if dist > 0.04
                    && let Some(e) = self.substrate.entities.get_mut(id)
                {
                    // Align cleanly onto the exact airfield parking-slot center.
                    let step_x = (cur_xy[0] + rtb.target_xy[0]) / 2;
                    let step_y = (cur_xy[1] + rtb.target_xy[1]) / 2;
                    e.position.put_world_xy([step_x, step_y]);
                }
                self.fps_air_landed = true;
                self.substrate.set_aircraft_dock(id, Some(rtb.airfield_id));
                let ground_z = crate::sim::movement::ground_pose::ground_surface_z_at(
                    cur_xy,
                    false,
                    self.resolved_terrain.as_ref(),
                    None,
                )
                .unwrap_or_else(|| {
                    self.resolved_terrain
                        .as_ref()
                        .and_then(|t| t.cell(old_rx, old_ry))
                        .map_or(0, |c| {
                            i32::from(c.level as i8)
                                * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                        })
                });
                let near_pad = self
                    .substrate
                    .entities
                    .get(id)
                    .and_then(|e| e.position.exact_z_leptons())
                    .unwrap_or(ground_z)
                    <= ground_z + 48;
                if near_pad {
                    rtb.reload_cooldown_ticks -= 1;
                    if rtb.reload_cooldown_ticks <= 0 {
                        let full = self
                            .substrate
                            .entities
                            .get_mut(id)
                            .and_then(crate::sim::game_entity::GameEntity::ammo_mut)
                            .is_none_or(|ammo| {
                                if ammo.current() < ammo.max() {
                                    ammo.reload_round();
                                }
                                ammo.current() >= ammo.max()
                            });
                        if full {
                            self.fps_aircraft_rtb = None;
                            return None;
                        }
                        rtb.reload_cooldown_ticks = rtb.reload_interval_ticks;
                    }
                }
                self.fps_aircraft_rtb = Some(rtb);
                return None;
            }
        }
        if let Some((miner_id, bay_id)) = self.fps_miner_auto_return {
            if miner_id != id {
                self.fps_miner_auto_return = None;
                return None;
            }
            let r = rules?;
            if fps_specials_a::fps_unload_miner_if_at_refinery(self, id, r).is_some()
                || self
                    .substrate
                    .entities
                    .get(id)
                    .and_then(|e| e.miner.as_ref())
                    .is_none_or(|m| m.cargo().is_empty())
            {
                self.fps_miner_auto_return = None;
                return None;
            }
            let Some((bx, by)) = self.substrate.entities.get(bay_id).and_then(|b| {
                (b.lifecycle.object_alive() && !b.lifecycle.in_limbo() && b.health.current() > 0)
                    .then(|| {
                        let (fw, fh) = self
                            .object_type(b.type_ref(), r)
                            .map_or((1, 1), |o| o.foundation.dimensions());
                        (
                            f32::from(b.position.rx()) + f32::from(fw) * 0.5,
                            f32::from(b.position.ry()) + f32::from(fh) * 0.5,
                        )
                    })
            }) else {
                self.fps_miner_auto_return = None;
                return None;
            };
            let cx = cur_xy[0] as f32 / 256.0;
            let cy = cur_xy[1] as f32 / 256.0;
            let dx = bx - cx;
            let dy = by - cy;
            let dist = dx.hypot(dy);
            if dist > 0.2 {
                let nx = dx / dist;
                let ny = dy / dist;
                return Some((nx, ny, Self::world_dir_to_ra2_facing(nx, ny)));
            }
        }
        None
    }

    pub(super) fn step_fps_direct_control_with_effects(
        &mut self,
        rules: Option<&crate::rules::ruleset::RuleSet>,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        let Some(id) = self.fps_controlled_entity else {
            return;
        };
        if self
            .fps_direct_move
            .is_some_and(|(vx, vz, _)| vx.hypot(vz) > 1e-3)
        {
            Self::temporal_release_if_warping(
                &mut self.substrate,
                &mut self.houses,
                &mut self.power_states,
                id,
                rules.is_some_and(|r| r.ares_form()),
            );
        }
        // Strip any autonomous AI target/navigation order while player pilots this entity.
        if let Some(ent) = self.substrate.entities.get_mut(id) {
            ent.attack_target.set(None);
            ent.navigation.stop_moving();
            ent.navigation.store_nav_com(None);
        }
        // A deployed miner building stays attached only so `G` can pack it up
        // and the player can look around; WASD drive is disabled.
        if self
            .substrate
            .entities
            .get(id)
            .is_some_and(|e| !fps_specials_a::fps_direct_drive_allowed(e.category()))
        {
            self.fps_direct_move = None;
            return;
        }
        let (
            old_rx,
            old_ry,
            cur_xy,
            on_bridge,
            cat,
            mover_owner,
            speed_type,
            raw_speed,
            body_rot,
            turret_rot,
            steady_hull,
            is_airborne,
            target_flight_level,
            is_locked_deployed,
            crusher_cap,
            crusher_all_walls,
        ) = {
            let Some(ent) = self.substrate.entities.get(id) else {
                return;
            };
            if !ent.lifecycle.object_alive() || ent.lifecycle.in_limbo() || ent.health.current() <= 0
            {
                return;
            }
            let type_name = self.interner.resolve(ent.type_ref());
            let obj = rules.and_then(|r| r.object(type_name));
            let speed_type = obj.map_or(SpeedType::Track, |o| o.speed_type);
            let raw_speed = obj.map_or(5, |o| o.speed).max(1);
            // Authentic `ROT=` progression: heavy hulls (Dreadnought, V3,
            // Apocalypse) turn slowly and deliberately; scouts stay nimble.
            let body_rot = fps_body_rot_from(obj);
            let turret_rot = fps_turret_rot_from(obj);
            // Missile ships keep the hull rock-steady while idle so launches
            // never sway the ship left/right under the camera.
            let steady_hull = matches!(
                type_name.to_ascii_uppercase().as_str(),
                "DRED" | "DREAD" | "V3" | "BSUB"
            );
            let loco_is_air = ent.locomotor.as_ref().is_some_and(|l| {
                matches!(
                    l.active_kind(),
                    crate::rules::locomotor_type::LocomotorKind::Fly
                        | crate::rules::locomotor_type::LocomotorKind::Jumpjet
                )
            });
            let is_airborne = ent.category() == EntityCategory::Aircraft
                || speed_type == SpeedType::Winged
                || loco_is_air;
            let default_fl = rules.map_or(500, |r| r.general.flight_level);
            let target_fl = obj
                .map_or(default_fl, |o| o.flight_level(default_fl))
                .max(620);
            let is_locked_deployed = ent.is_fully_deployed()
                || ent.unit_deploying()
                || ent.landing_for_deploy()
                || (ent.category() == EntityCategory::Infantry
                    && ent
                        .infantry_sprite_pose()
                        .is_some_and(|(d, _)| matches!(d, 27 | 28 | 29 | 31)));
            let regular_crusher = ent.mover_facts.regular_crusher()
                || obj.is_some_and(|o| {
                    crate::sim::combat::veterancy::is_crusher(ent.veterancy.rank_kind(), o)
                });
            let omni_crusher =
                ent.mover_facts.omni_crusher() || obj.is_some_and(|o| o.omni_crusher);
            let crusher_cap = crate::sim::movement::bump_crush::CrushCapability::new(
                regular_crusher,
                omni_crusher,
            );
            let crusher_all_walls = omni_crusher
                || obj.is_some_and(|o| {
                    o.movement_zone == crate::rules::locomotor_type::MovementZone::CrusherAll
                });
            (
                ent.position.rx(),
                ent.position.ry(),
                crate::sim::movement::ground_pose::position_world_xy(&ent.position),
                ent.on_bridge(),
                ent.category(),
                ent.owner(),
                speed_type,
                raw_speed,
                body_rot,
                turret_rot,
                steady_hull,
                is_airborne,
                target_fl,
                is_locked_deployed,
                crusher_cap,
                crusher_all_walls,
            )
        };
        let layer_before = rules.and_then(|r| self.entity_display_layer(id, r));
        self.step_fps_gattling(id, rules, effects);
        let manual_moving = self
            .fps_direct_move
            .is_some_and(|(vx, vz, _)| vx.hypot(vz) > 1e-3);
        if manual_moving {
            self.fps_aircraft_rtb = None;
            self.fps_miner_auto_return = None;
            // V3 / Dreadnought / Boomer: driving away while a round is still
            // on its rail (`is_prelaunch`) cleanly cancels that launch. Rounds
            // already in Climb/Cruise/Dive keep flying to their target.
            if let Some(r) = rules {
                let _ = self.fps_spawner_abort_prelaunch(id, r, effects);
            }
            if self.fps_air_landed
                && is_airborne
                && rules
                    .and_then(|r| {
                        self.substrate
                            .entities
                            .get(id)
                            .and_then(|e| self.object_type(e.type_ref(), r))
                    })
                    .is_some_and(|o| o.airport_bound)
            {
                self.fps_air_landed = false;
            }
        }
        let effective_move = if manual_moving {
            self.fps_direct_move
        } else {
            self.step_fps_autopilot_move(id, old_rx, old_ry, cur_xy, rules)
                .or(self.fps_direct_move)
        };
        let Some((vx, vz, aim_facing)) = effective_move else {
            if is_airborne && (self.fps_air_landed || !is_locked_deployed) {
                let ground_z_lep = crate::sim::movement::ground_pose::ground_surface_z_at(
                    cur_xy,
                    false,
                    self.resolved_terrain.as_ref(),
                    None,
                )
                .unwrap_or_else(|| {
                    self.resolved_terrain
                        .as_ref()
                        .and_then(|t| t.cell(old_rx, old_ry))
                        .map_or(0, |c| {
                            i32::from(c.level as i8)
                                * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                        })
                });
                let target_z_lep = if self.fps_air_landed {
                    ground_z_lep
                } else {
                    ground_z_lep + target_flight_level
                };
                let mut air_landed_now = None;
                if let Some(ent) = self.substrate.entities.get_mut(id) {
                    let cur_z = ent.position.exact_z_leptons().unwrap_or(ground_z_lep);
                    let max_step = if (target_z_lep - cur_z).abs() > 140 { 36 } else { 20 };
                    let delta = (target_z_lep - cur_z).clamp(-max_step, max_step);
                    let min_z = if self.fps_air_landed {
                        ground_z_lep
                    } else {
                        ground_z_lep + 420
                    };
                    let new_z = (cur_z + delta).max(min_z);
                    ent.position.put_z(new_z);
                    ent.on_bridge.store(false);
                    ent.rocking = None;
                    air_landed_now = Some(self.fps_air_landed && (new_z - ground_z_lep) <= 16);
                }
                if let Some(landed_now) = air_landed_now {
                    if landed_now {
                        self.substrate.aircraft_tracker_remove(id);
                    } else {
                        Self::aircraft_tracker_add(&self.session, &mut self.substrate, id);
                        Self::aircraft_tracker_update_cell(
                            &self.session,
                            &mut self.substrate,
                            id,
                            (old_rx as i16, old_ry as i16),
                        );
                    }
                    self.sync_fps_entity_occupancy(id, old_rx, old_ry);
                    if let Some(r) = rules {
                        let layer_after = self.entity_display_layer(id, r);
                        if layer_after != layer_before {
                            Self::submit_entity_display(
                                &self.interner,
                                &mut self.substrate,
                                &self.resolved_terrain,
                                id,
                                r,
                                None,
                            );
                        }
                    }
                }
            }
            return;
        };
        let binary_frame = self.session.binary_frame();
        let is_landed_air_vehicle =
            is_airborne && self.fps_air_landed && cat != EntityCategory::Infantry;
        let movement_locked = is_locked_deployed || is_landed_air_vehicle;
        let effectively_airborne = is_airborne && !self.fps_air_landed;

        let lep_per_tick =
            crate::util::fixed_math::ra2_speed_to_leptons_per_frame(raw_speed).max(10) as f32;
        let dx_lep = if movement_locked {
            0
        } else {
            (vx * lep_per_tick).round() as i32
        };
        let dy_lep = if movement_locked {
            0
        } else {
            (vz * lep_per_tick).round() as i32
        };
        let moving = !movement_locked && (dx_lep != 0 || dy_lep != 0);

        let bridge_state_at = |ux: u16, uy: u16| -> (bool, bool) {
            if ux == old_rx && uy == old_ry {
                return (on_bridge, true);
            }
            if let (Some(pg), Some(terrain)) = (self.path_grid.as_ref(), self.resolved_terrain.as_ref())
                && let (Some(src_c), Some(dst_c)) = (pg.cell(old_rx, old_ry), pg.cell(ux, uy))
            {
                let src_h = src_c.ground_level as i8 as i16;
                let dst_h = dst_c.ground_level as i8 as i16;
                let slope_ramp = terrain.cell(old_rx, old_ry).is_some_and(|c| c.slope_type != 0);
                let cur_h = if on_bridge { src_h + 4 } else { src_h };
                let dst_deck_h = dst_h + 4;
                let next_bridge = dst_c.has_structural_bridge()
                    && dst_c.bridge_walkable
                    && (on_bridge
                        || (dst_deck_h - cur_h).abs() <= 1
                        || (slope_ramp && (dst_deck_h - cur_h).abs() <= 2));
                // Prevent falling off the side of a high bridge straight into a 3+ level canyon/water drop,
                // while always allowing normal bridgehead bank/ramp exits.
                let dst_slope = terrain.cell(ux, uy).is_some_and(|c| c.slope_type != 0);
                let cliff_drop = on_bridge && !next_bridge && !dst_slope
                    && (src_h + 4 - dst_h) >= 3;
                let height_ok = !cliff_drop;
                return (next_bridge, height_ok);
            }
            (on_bridge, true)
        };

        let is_low_bridge = |rx: u16, ry: u16| {
            self.overlay_grid.as_ref().is_some_and(|grid| {
                let overlay = grid.cell(rx, ry);
                overlay.overlay_id.is_some_and(|id| {
                    crate::rules::overlay_types::is_bridge_overlay_index(id)
                        && !crate::rules::overlay_types::is_high_bridge_index(id)
                }) && crate::sim::bridge_state::cell_render_state(overlay, 0).is_some()
            })
        };
        let shore_is_blocked = |rx: i32, ry: i32| {
            let (Ok(rx), Ok(ry)) = (u16::try_from(rx), u16::try_from(ry)) else {
                return false;
            };
            self.resolved_terrain
                .as_ref()
                .and_then(|terrain| terrain.cell(rx, ry))
                .is_some_and(|cell| {
                    fps_terrain::shore_blocks_land_motion(cell, speed_type)
                        && !is_low_bridge(rx, ry)
                        && !bridge_state_at(rx, ry).0
                })
        };
        let cell_walkable = |rx: i32, ry: i32| -> bool {
            let Some(terrain) = self.resolved_terrain.as_ref() else {
                return (0..128).contains(&rx) && (0..128).contains(&ry);
            };
            if rx < 0
                || ry < 0
                || rx >= i32::from(terrain.width())
                || ry >= i32::from(terrain.height())
            {
                return false;
            }
            let (ux, uy) = (rx as u16, ry as u16);
            // Enforce map playfield diamond air-wall so units/aircraft cannot leave the map edge.
            if (ux != old_rx || uy != old_ry)
                && self.playfield_bounds.is_some()
                && !crate::sim::cell_rect::cell_is_in_playfield_height_aware(
                    (rx, ry),
                    self.playfield_bounds,
                    Some(terrain),
                )
            {
                return false;
            }
            if effectively_airborne {
                return true;
            }
            let (cand_on_bridge, bridge_height_ok) = bridge_state_at(ux, uy);
            if !bridge_height_ok {
                return false;
            }
            let on_low_bridge = is_low_bridge(ux, uy);
            let pg_walkable = self
                .path_grid
                .as_ref()
                .and_then(|pg| pg.cell(ux, uy))
                .is_some_and(|c| c.ground_walkable);
            let cell_wall_flags = self
                .overlay_grid
                .as_ref()
                .zip(overlay_registry)
                .and_then(|(grid, registry)| {
                    grid.cell(ux, uy)
                        .overlay_id
                        .and_then(|oid| registry.flags(oid))
                });
            let cell_has_wall_overlay = cell_wall_flags.is_some_and(|f| f.wall);
            if let Some(cell) = terrain.cell(ux, uy) {
                let land = cell.land_type;
                // Only block pure Rock cliffs here; Wall cells defer to the authentic RA2
                // overlay crusher check below so CrusherAll/OmniCrusher (e.g. Battle Fortress)
                // can crush concrete walls and Crushers can crush Crushable fences/sandbags.
                let is_blocked_rock_wall = (land == crate::rules::terrain_rules::LandType::Rock as u8
                    || (land == crate::rules::terrain_rules::LandType::Wall as u8
                        && !cell_has_wall_overlay))
                    && !pg_walkable
                    && cell.slope_type == 0;
                match speed_type {
                    SpeedType::Float | SpeedType::FloatBeach => {
                        // Keep edge spawns movable within their current cell.
                        if (ux != old_rx || uy != old_ry)
                            && !fps_terrain::shore_admits_naval(cell, speed_type)
                        {
                            return false;
                        }
                    }
                    SpeedType::Hover | SpeedType::Amphibious => {
                        // Amphibious / Hovercraft traverse both Water and normal land, blocked only by cliffs/walls unless on bridge.
                        if is_blocked_rock_wall && !cand_on_bridge && !on_low_bridge {
                            return false;
                        }
                    }
                    _ => {
                        if (fps_terrain::shore_blocks_land_motion(cell, speed_type)
                            || is_blocked_rock_wall)
                            && !cand_on_bridge
                            && !on_low_bridge
                        {
                            return false;
                        }
                    }
                }
            }
            // Authentic RA2 wall overlay passability: CrusherAll/OmniCrusher (Battle Fortress)
            // crushes all walls (GAWALL/NAWALL/YAWALL); ordinary Crushers crush Crushable walls/fences.
            if (ux != old_rx || uy != old_ry)
                && let Some(f) = cell_wall_flags
                && f.wall
            {
                let can_crush_wall = (f.wall && crusher_all_walls)
                    || (f.crushable && crusher_cap.can_crush_units());
                if !can_crush_wall {
                    return false;
                }
            }
            // Allow staying in or exiting current building footprint (War Factory, Service Depot, etc.),
            // and allow open Gates & factory/repair pads; only block walking into solid walls of other buildings.
            if (ux != old_rx || uy != old_ry)
                && let Some(occ) = self.substrate.occupancy.get(ux, uy)
                && occ.occupants.iter().any(|o| {
                    if o.entity_id == id {
                        return false;
                    }
                    let already_inside_building = self
                        .substrate
                        .occupancy
                        .get(old_rx, old_ry)
                        .is_some_and(|old_occ| old_occ.occupants.iter().any(|oo| oo.entity_id == o.entity_id));
                    if already_inside_building {
                        return false;
                    }
                    self.substrate.entities.get(o.entity_id).is_some_and(|e| {
                        if e.category() != EntityCategory::Structure
                            || !e.lifecycle.object_alive()
                            || e.lifecycle.in_limbo()
                            || e.is_open_gate()
                        {
                            return false;
                        }
                        let sraw = self.interner.resolve(e.type_ref());
                        !rules
                            .and_then(|r| r.object(sraw))
                            .is_some_and(|obj| obj.weapons_factory || obj.unit_repair)
                    })
                })
            {
                return false;
            }
            // Trees & Ore Drills (`terrain_objects`): solid collision volume on their occupied cell
            // for both vehicles and ground infantry (kept strictly within that cell without spilling out).
            if (ux != old_rx || uy != old_ry)
                && self
                    .terrain_objects
                    .id_at((ux, uy))
                    .is_some_and(|tid| self.terrain_objects.get(tid).is_some_and(|o| o.is_live()))
            {
                return false;
            }
            true
        };

        // Solid ground unit anti-clipping check: allow crushers to roll over crushable enemies,
        // while blocking clipping through non-crushable vehicles and infantry.
        let body_blocked_at = |cand_x: i32, cand_y: i32| -> bool {
            if effectively_airborne || cat == EntityCategory::Structure {
                return false;
            }
            for other in self.substrate.entities.values() {
                let oid = other.stable_id();
                if oid == id
                    || !other.lifecycle.object_alive()
                    || other.lifecycle.in_limbo()
                    || other.health.current() <= 0
                {
                    continue;
                }
                let ocat = other.category();
                if !matches!(ocat, EntityCategory::Unit | EntityCategory::Infantry) {
                    continue;
                }
                if crate::sim::movement::air_movement::is_high_flying(
                    other,
                    self.resolved_terrain.as_ref(),
                    rules.map(|r| (r, &self.interner)),
                ) {
                    continue;
                }
                if other.on_bridge() != on_bridge {
                    continue;
                }
                let crushable_enemy = crate::sim::movement::bump_crush::can_crush(
                    crusher_cap,
                    crate::sim::movement::bump_crush::CrushTarget::from_entity(other, binary_frame),
                    |owner| {
                        crate::sim::combat::combat_weapon::is_ally_by_object(
                            Some(&self.house_alliances),
                            &self.interner,
                            mover_owner,
                            owner,
                        )
                    },
                );
                if crushable_enemy {
                    continue;
                }
                let min_sep: i64 = match (cat, ocat) {
                    (EntityCategory::Unit, EntityCategory::Unit) => {
                        2 * i64::from(fps_terrain::VEHICLE_BODY_RADIUS_LEPTONS)
                    }
                    (EntityCategory::Unit, EntityCategory::Infantry)
                    | (EntityCategory::Infantry, EntityCategory::Unit) => 122,
                    _ => 72,
                };
                let [ox, oy] = crate::sim::movement::ground_pose::position_world_xy(&other.position);
                let new_dx = i64::from(cand_x) - i64::from(ox);
                let new_dy = i64::from(cand_y) - i64::from(oy);
                let new_d2 = new_dx * new_dx + new_dy * new_dy;
                if new_d2 >= min_sep * min_sep {
                    continue;
                }
                let cur_dx = i64::from(cur_xy[0]) - i64::from(ox);
                let cur_dy = i64::from(cur_xy[1]) - i64::from(oy);
                let cur_d2 = cur_dx * cur_dx + cur_dy * cur_dy;
                if new_d2 < cur_d2 {
                    return true;
                }
            }
            false
        };

        let move_allowed = |xy: [i32; 2]| {
            let rx = crate::util::lepton::lepton_to_cell(xy[0]);
            let ry = crate::util::lepton::lepton_to_cell(xy[1]);
            cell_walkable(rx, ry)
                && (effectively_airborne
                    || cat != EntityCategory::Unit
                    || matches!(
                        speed_type,
                        SpeedType::Float | SpeedType::FloatBeach | SpeedType::Hover | SpeedType::Amphibious
                    )
                    || fps_terrain::hull_clears_shore(cur_xy, xy, shore_is_blocked))
                && !body_blocked_at(xy[0], xy[1])
        };
        let (mut best_x, mut best_y) = (cur_xy[0], cur_xy[1]);
        if moving {
            let cand_xy = [cur_xy[0].saturating_add(dx_lep), cur_xy[1].saturating_add(dy_lep)];
            if move_allowed(cand_xy) {
                best_x = cand_xy[0];
                best_y = cand_xy[1];
            } else if dx_lep != 0 && move_allowed([cand_xy[0], cur_xy[1]]) {
                best_x = cand_xy[0];
            } else if dy_lep != 0 && move_allowed([cur_xy[0], cand_xy[1]]) {
                best_y = cand_xy[1];
            }
        }

        let new_rx = crate::util::lepton::lepton_to_cell(best_x).clamp(0, i32::from(u16::MAX)) as u16;
        let new_ry = crate::util::lepton::lepton_to_cell(best_y).clamp(0, i32::from(u16::MAX)) as u16;
        let new_on_bridge = if !is_airborne
            && cat != EntityCategory::Structure
            && (new_rx != old_rx || new_ry != old_ry)
        {
            bridge_state_at(new_rx, new_ry).0
        } else if is_airborne {
            false
        } else {
            on_bridge
        };
        let terrain_ref = self.resolved_terrain.as_ref();
        let path_ref = self.path_grid.as_deref();
        let on_low_bridge_dst = !is_airborne && is_low_bridge(new_rx, new_ry);
        let air_ground_z_lep = if is_airborne || on_low_bridge_dst {
            crate::sim::movement::ground_pose::ground_surface_z_at(
                [best_x, best_y],
                false,
                terrain_ref,
                None,
            )
            .unwrap_or_else(|| {
                terrain_ref
                    .and_then(|t| t.cell(new_rx, new_ry))
                    .map_or(0, |c| {
                        i32::from(c.level as i8)
                            * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                    })
            })
        } else {
            0
        };
        let mut air_landed_now = None;
        if let Some(ent) = self.substrate.entities.get_mut(id) {
            if cat == EntityCategory::Unit && !is_airborne {
                let has_turret = ent.barrel_facing.is_some();
                if moving {
                    let move_facing = Self::world_dir_to_ra2_facing(vx, vz);
                    let reverse_angle = (move_facing.wrapping_sub(aim_facing)) as i16;
                    if has_turret && reverse_angle.abs() > 24576 {
                        // Reversing a turreted vehicle with `S`: keep hull facing forward, reverse tracks cleanly.
                    } else {
                        // Native `ROT=`: the hull eases onto the travel heading
                        // over several ticks instead of snapping to it.
                        ent.body_facing.set_rot(body_rot);
                        ent.body_facing.set(move_facing, binary_frame);
                    }
                } else if !has_turret && !steady_hull {
                    // A turretless hull only swings toward the pilot's aim
                    // while actually engaging, and only past a deadzone, so
                    // small idle mouse jitter never wiggles the whole vehicle.
                    let heading = ent.body_facing.current(binary_frame);
                    let aim_error = (aim_facing.wrapping_sub(heading)) as i16;
                    if self.fps_firing_held && aim_error.unsigned_abs() > 2048 {
                        ent.body_facing.set_rot(body_rot);
                        ent.body_facing.set(aim_facing, binary_frame);
                    }
                }
                if let Some(barrel) = ent.barrel_facing.as_mut() {
                    // `TurretROT=`: the turret tracks the crosshair gradually
                    // and never teleports to it.
                    barrel.set_rot(turret_rot);
                    barrel.set(aim_facing, binary_frame);
                }
            } else if is_airborne {
                // Airborne aircraft/jumpjets have no rotating turret: turn
                // smoothly toward the pilot heading (`aim_facing`) instead of
                // snapping sideways/backward on WASD strafe.
                let air_rot = turret_rot.max(body_rot).clamp(10, 24);
                ent.body_facing.set_rot(air_rot);
                ent.body_facing.set(aim_facing, binary_frame);
                if let Some(barrel) = ent.barrel_facing.as_mut() {
                    barrel.set_rot(air_rot);
                    barrel.set(aim_facing, binary_frame);
                }
                ent.rocking = None;
            } else {
                // Infantry facing is instantaneous in the native infantry
                // animation; leave it as before.
                ent.body_facing.set_rot(127);
                ent.body_facing.set(aim_facing, binary_frame);
                if let Some(barrel) = ent.barrel_facing.as_mut() {
                    barrel.set_rot(127);
                    barrel.set(aim_facing, binary_frame);
                }
            }
            // Missile ships never sway while piloted: launch impulses would
            // otherwise rock the hull sideways under the 1P camera.
            if steady_hull {
                ent.rocking = None;
            }
            if moving {
                if cat == EntityCategory::Unit && binary_frame.is_multiple_of(2) {
                    ent.body_frame_counter.advance();
                }
                ent.navigation.stop_moving();
                ent.navigation.store_nav_com(None);
                ent.position.put_world_xy([best_x, best_y]);
                if !is_airborne {
                    ent.on_bridge.store(new_on_bridge);
                    if let Some(loco) = ent.locomotor.as_mut() {
                        loco.store_ground_layer(new_on_bridge);
                    }
                    ent.position.set_height(new_on_bridge, 0, terrain_ref, path_ref);
                    if on_low_bridge_dst {
                        let cur_z = ent.position.exact_z_leptons().unwrap_or(air_ground_z_lep);
                        ent.position.put_z(cur_z.max(air_ground_z_lep + 18));
                    }
                }
            }
            if is_airborne && (self.fps_air_landed || !is_locked_deployed) {
                let cur_z = ent.position.exact_z_leptons().unwrap_or(air_ground_z_lep);
                let target_z = if self.fps_air_landed {
                    air_ground_z_lep
                } else {
                    air_ground_z_lep + target_flight_level
                };
                let max_step = if (target_z - cur_z).abs() > 140 { 36 } else { 20 };
                let delta = (target_z - cur_z).clamp(-max_step, max_step);
                let min_z = if self.fps_air_landed {
                    air_ground_z_lep
                } else {
                    air_ground_z_lep + 420
                };
                let new_z = (cur_z + delta).max(min_z);
                ent.position.put_z(new_z);
                ent.on_bridge.store(false);
                air_landed_now = Some(self.fps_air_landed && (new_z - air_ground_z_lep) <= 16);
            }
        }
        if let Some(landed_now) = air_landed_now {
            if landed_now {
                self.substrate.aircraft_tracker_remove(id);
            } else {
                Self::aircraft_tracker_add(&self.session, &mut self.substrate, id);
                Self::aircraft_tracker_update_cell(
                    &self.session,
                    &mut self.substrate,
                    id,
                    (new_rx as i16, new_ry as i16),
                );
            }
        }
        self.sync_fps_entity_occupancy(id, old_rx, old_ry);
        if let Some(r) = rules {
            let layer_after = self.entity_display_layer(id, r);
            if layer_after != layer_before {
                Self::submit_entity_display(
                    &self.interner,
                    &mut self.substrate,
                    &self.resolved_terrain,
                    id,
                    r,
                    None,
                );
            }
        }
        // Authentic RA2 FPS tank/crusher drive-over crushing for walls & crushable enemy units/infantry.
        if moving && !effectively_airborne && (crusher_cap.can_crush_units() || crusher_all_walls) {
            if let (Some(r), Some(reg)) = (rules, overlay_registry)
                && let Some(oid) = self
                    .overlay_grid
                    .as_ref()
                    .and_then(|g| g.cell(new_rx, new_ry).overlay_id)
                && reg
                    .flags(oid)
                    .is_some_and(|f| (f.wall && crusher_all_walls) || (f.crushable && crusher_cap.can_crush_units()))
            {
                if let Some(sound) = reg.flags(oid).and_then(|f| f.crush_sound.as_ref())
                    && let Some(actor) = self.substrate.entities.get(id)
                {
                    self.sound_events
                        .emit(SimSoundEvent::wall_crushed(sound.clone(), &actor.position));
                    effects.flush_sound(self, r);
                }
                self.apply_wall_damage(
                    crate::sim::overlay_grid::WallPointerTarget::Real(new_rx, new_ry),
                    -1,
                    reg,
                );
                if let Some(actor) = self.substrate.entities.get_mut(id) {
                    actor.rocking_mut().recoil_after_overlay_crush();
                }
            }
            if let Some(r) = rules {
                let victims: Vec<(u64, EntityCategory, i32, [f32; 3], i32, u8)> = self
                    .substrate
                    .entities
                    .values()
                    .filter(|v| {
                        let vid = v.stable_id();
                        if vid == id
                            || !v.lifecycle.object_alive()
                            || v.lifecycle.in_limbo()
                            || v.health.current() <= 0
                            || !matches!(v.category(), EntityCategory::Infantry | EntityCategory::Unit)
                            || v.on_bridge() != new_on_bridge
                        {
                            return false;
                        }
                        if crate::sim::movement::air_movement::is_high_flying(
                            v,
                            self.resolved_terrain.as_ref(),
                            Some((r, &self.interner)),
                        ) {
                            return false;
                        }
                        let [vx_l, vy_l] =
                            crate::sim::movement::ground_pose::position_world_xy(&v.position);
                        let dx = i64::from(best_x) - i64::from(vx_l);
                        let dy = i64::from(best_y) - i64::from(vy_l);
                        let reach: i64 = if v.category() == EntityCategory::Unit { 172 } else { 156 };
                        if dx * dx + dy * dy > reach * reach {
                            return false;
                        }
                        crate::sim::movement::bump_crush::can_crush(
                            crusher_cap,
                            crate::sim::movement::bump_crush::CrushTarget::from_entity(
                                v,
                                binary_frame,
                            ),
                            |owner| {
                                crate::sim::combat::combat_weapon::is_ally_by_object(
                                    Some(&self.house_alliances),
                                    &self.interner,
                                    mover_owner,
                                    owner,
                                )
                            },
                        )
                    })
                    .map(|v| {
                        let vid = v.stable_id();
                        let loc = crate::sim::movement::ground_pose::object_location(
                            v,
                            self.resolved_terrain.as_ref(),
                        );
                        let wx = loc.x as f32 / 256.0;
                        let wz = loc.y as f32 / 256.0;
                        let wy = (loc.z as f32
                            / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                            * crate::map::terrain::ELEVATION_TO_WORLD
                            + 0.25;
                        let (val, kind) = self.fps_target_meta(vid, r);
                        (vid, v.category(), v.health.current(), [wx, wy, wz], val, kind)
                    })
                    .collect();
                let mut crushed_unit = false;
                let any_victims = !victims.is_empty();
                let crusher_loc = self.substrate.entities.get(id).map(|e| {
                    crate::sim::movement::ground_pose::object_location(
                        e,
                        self.resolved_terrain.as_ref(),
                    )
                });
                for (victim, vcat, vhp, vpos, tval, tkind) in victims {
                    if let (Some(cloc), Some(vent)) =
                        (crusher_loc, self.substrate.entities.get(victim))
                    {
                        crate::sim::movement::bump_crush::emit_crush_kill_sounds_at(
                            vent,
                            cloc,
                            r,
                            &mut self.interner,
                            &mut self.sound_events,
                        );
                    }
                    if vcat == EntityCategory::Unit {
                        crushed_unit = true;
                        self.unit_death_explosion(
                            r,
                            victim,
                            &mut Vec::new(),
                            overlay_registry,
                            effects,
                        );
                    }
                    self.free_all_captures(victim, r, overlay_registry, effects);
                    self.record_the_kill(
                        victim,
                        crate::sim::combat::KillSource::Techno(Some(id)),
                        crate::sim::combat::KillCallback::Terminal,
                        UninitContext::new(r, overlay_registry).with_effects(effects),
                    );
                    self.apply_lifecycle_request(
                        crate::sim::lifecycle_request::LifecycleRequest::Uninit {
                            stable_id: victim,
                            reason: crate::sim::lifecycle_request::UninitReason::Crush,
                        },
                        r,
                        overlay_registry,
                        effects,
                    );
                    self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                    self.fps_impact_events.push(FpsImpactEvent {
                        seq: self.fps_impact_seq,
                        start_pos: vpos,
                        hit_pos: vpos,
                        target_id: Some(victim),
                        target_value: tval,
                        target_kind: tkind,
                        hit_enemy: true,
                        killed: true,
                        damage_dealt: vhp.max(1),
                        color: [1.0, 0.28, 0.16],
                        is_beam: false,
                        is_electric: false,
                        is_explosive: vcat == EntityCategory::Unit,
                    });
                }
                if crushed_unit && let Some(crusher) = self.substrate.entities.get_mut(id) {
                    crusher.rocking_mut().tilt_after_unit_crush();
                } else if any_victims
                    && crusher_cap.omni_crusher
                    && let Some(crusher) = self.substrate.entities.get_mut(id)
                {
                    crusher.rocking_mut().recoil_after_overlay_crush();
                }
            }
        }
        if moving && (new_rx != old_rx || new_ry != old_ry) {
            self.reveal_fps_surroundings_with_rules(rules);
        }
    }

    /// Drive native RA2 Gattling spin-up / cool-down and looping stage audio each FPS tick.
    fn step_fps_gattling(
        &mut self,
        id: u64,
        rules: Option<&crate::rules::ruleset::RuleSet>,
        effects: FrameEffects<'_>,
    ) {
        let Some(r) = rules else {
            return;
        };
        let is_gattling = self
            .substrate
            .entities
            .get(id)
            .and_then(|ent| self.object_type(ent.type_ref(), r))
            .is_some_and(|o| o.is_gattling);
        if !is_gattling {
            return;
        }
        if self.fps_firing_held {
            self.gattling_increase(id, r, 1, effects);
        } else if self
            .substrate
            .entities
            .get(id)
            .is_some_and(|e| e.gattling.value() > 0)
        {
            self.gattling_update(id, r, 1, effects);
        }
    }

    /// Whether the FPS LMB trigger from `id` has any real combat effect.
    ///
    /// Non-combat hulls (MCVs, Engineer, Spy, Chrono Miner, unarmed hover
    /// transport) and deployed structures answer `false`, so the fire path
    /// never invents a phantom `SA` round. Repair weapons count (an Engineer
    /// in an IFV, and the War Miner's `M60`), as do spawner pools, open-topped
    /// transports with armed passengers, and units whose special click arm
    /// (`C4`, `Suicide`, Temporal/MindControl warheads, Boris) does the work.
    /// Host container `(host_id, kind)` when `unit_id` is currently embarked inside
    /// a garrisoned structure, bunker, or passenger transport (`in_limbo`).
    pub fn fps_embarked_host(&self, unit_id: u64) -> Option<(u64, FpsEmbarkedKind)> {
        self.substrate.entities.values().find_map(|host| {
            let hid = host.stable_id();
            if hid == unit_id
                || !host.lifecycle.object_alive()
                || host.lifecycle.in_limbo()
                || host.health.current() <= 0
            {
                return None;
            }
            if host.category() == EntityCategory::Structure
                && host.passenger_role().occupants().ids().contains(&unit_id)
            {
                return Some((hid, FpsEmbarkedKind::Garrison));
            }
            if host.bunker.occupant() == Some(unit_id) {
                return Some((hid, FpsEmbarkedKind::Bunker));
            }
            if host
                .passenger_role()
                .cargo()
                .is_some_and(|cargo| cargo.passengers().contains(&unit_id))
            {
                return Some((hid, FpsEmbarkedKind::Transport));
            }
            None
        })
    }

    pub fn fps_entity_has_combat_weapon(&self, id: u64, rules: &RuleSet) -> bool {
        let Some(ent) = self.substrate.entities.get(id) else {
            return false;
        };
        let in_garrison = ent.lifecycle.in_limbo()
            && self
                .fps_embarked_host(id)
                .is_some_and(|(_, kind)| kind == FpsEmbarkedKind::Garrison);
        if !ent.lifecycle.object_alive()
            || (ent.lifecycle.in_limbo() && !in_garrison)
            || ent.health.current() <= 0
        {
            return false;
        }
        if ent.category() == EntityCategory::Structure {
            return false;
        }
        let Some(obj) = self.object_type(ent.type_ref(), rules) else {
            return false;
        };
        let upper = self.interner.resolve(ent.type_ref()).to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "AMCV" | "SMCV" | "PCV" | "ENGI" | "SPY" | "CMIN" | "LCRF"
        ) {
            return false;
        }
        // Spawn-manager pools (V3 / Dreadnought / Boomer / Carrier / Destroyer)
        // fire their own interceptable rounds.
        if ent
            .spawn_manager
            .as_ref()
            .is_some_and(|manager| !manager.slots().is_empty())
        {
            return true;
        }
        // OpenTopped hulls fight through their embarked passengers.
        if obj.open_topped
            && (!fps_specials_b::fps_open_topped_passenger_shots(self, id, false, rules).is_empty()
                || !fps_specials_b::fps_open_topped_passenger_shots(self, id, true, rules)
                    .is_empty())
        {
            return true;
        }
        // A real primary/secondary/gunner weapon, offensive or repair.
        let has_weapon = (0..crate::rules::object_type::WEAPON_SLOT_COUNT).any(|slot| {
            obj.weapon_at(slot)
                .or_else(|| obj.elite_weapon_at(slot))
                .and_then(|name| rules.weapon(name))
                .is_some_and(|weapon| weapon.damage != 0)
        });
        if has_weapon {
            return true;
        }
        if upper == "BORIS" || upper == "TELE" {
            return true;
        }
        // C4 sabotage and warhead-driven click arms fire without a bullet.
        fps_specials_b::fps_special_profile(self, id, rules).is_some_and(|profile| {
            profile.c4 || profile.click != fps_specials_b::FpsClickAction::Fire
        })
    }

    /// Enqueue a real 3D projectile along the FPS aim ray using the piloted unit's weapon stats.
    /// Returns `Some(report_sound)` if a round was chambered and fired (respecting weapon ROF cooldown).
    pub fn spawn_fps_bullet(
        &mut self,
        shooter_id: u64,
        origin_xyz: [f32; 3],
        dir_xyz: [f32; 3],
        rules: &RuleSet,
        color: [f32; 3],
        is_beam: bool,
    ) -> Option<String> {
        self.spawn_fps_bullet_with_target(
            shooter_id, None, origin_xyz, dir_xyz, rules, color, is_beam,
        )
    }

    /// As [`Self::spawn_fps_bullet`], with the aimed target id so the stream-A
    /// admission gates and native weapon-slot selection can see it.
    /// Provide the exact 3D crosshair hit position right before
    /// `spawn_fps_bullet_with_target` so parabolic missiles, spawners, and
    /// converging open-topped ports lock onto the player's true reticle target.
    pub fn set_fps_aim_world_hint(&mut self, world: Option<[f32; 3]>) {
        self.fps_aim_world_hint = world;
    }

    /// Take and clear any special fire feedback message queued during
    /// `spawn_fps_bullet_with_target`.
    pub fn take_fps_fire_feedback(&mut self) -> Option<String> {
        self.fps_fire_feedback.take()
    }

    /// Spawn a physical 3D projectile from the FPS-controlled entity toward `dir_xyz`.
    /// Callers pass `target_id` (the crosshair-picked entity) so the per-unit
    /// admission gates and native weapon-slot selection can see it.
    pub fn spawn_fps_bullet_with_target(
        &mut self,
        shooter_id: u64,
        target_id: Option<u64>,
        origin_xyz: [f32; 3],
        dir_xyz: [f32; 3],
        rules: &RuleSet,
        color: [f32; 3],
        is_beam: bool,
    ) -> Option<String> {
        // Unarmed / non-combatant hulls (MCV, Engineer, Spy, miner, deployed
        // refinery, empty BFRT) never invent a phantom round from the LMB.
        if !self.fps_entity_has_combat_weapon(shooter_id, rules) {
            return None;
        }
        let aim_world_hint = self.fps_aim_world_hint.take();
        self.fps_fire_feedback = None;
        if self.fps_fire_cooldown_ticks > 0 {
            return None;
        }
        let len_sq = dir_xyz[0] * dir_xyz[0] + dir_xyz[1] * dir_xyz[1] + dir_xyz[2] * dir_xyz[2];
        if len_sq <= 1e-6 {
            return None;
        }
        let inv_len = 1.0 / len_sq.sqrt();
        let dir = [dir_xyz[0] * inv_len, dir_xyz[1] * inv_len, dir_xyz[2] * inv_len];

        let Some(ent) = self.substrate.entities.get(shooter_id) else {
            return None;
        };
        let in_garrison = ent.lifecycle.in_limbo()
            && self
                .fps_embarked_host(shooter_id)
                .is_some_and(|(_, kind)| kind == FpsEmbarkedKind::Garrison);
        if !ent.lifecycle.object_alive()
            || (ent.lifecycle.in_limbo() && !in_garrison)
            || ent.health.current() <= 0
        {
            return None;
        }
        let shooter_owner = ent.owner();
        let cat = ent.category();
        let vet_u16 = ent.veterancy.rank();
        let vet_rank = ent.veterancy.rank_kind();
        let raw_type = self.interner.resolve(ent.type_ref()).to_string();
        let obj = rules.object(&raw_type);
        let inf_deployed = cat == EntityCategory::Infantry
            && (ent.is_fully_deployed()
                || ent
                    .infantry_sprite_pose()
                    .is_some_and(|(d, _)| matches!(d, 28..=30)));
        let use_deployed_secondary = inf_deployed
            || (ent.is_fully_deployed()
                && (raw_type.eq_ignore_ascii_case("SCHP")
                    || obj.is_some_and(|o| o.is_simple_deployer)));
        let raw_type_upper = raw_type.to_ascii_uppercase();
        let boomer_cruise_mode = raw_type_upper == "BSUB" && self.fps_boomer_is_cruise_mode(shooter_id);
        let bsub_torpedo_mode =
            raw_type_upper == "BSUB" && !boomer_cruise_mode && dir_xyz[1].abs() < 0.18;
        let is_torpedo = bsub_torpedo_mode || matches!(raw_type_upper.as_str(), "SUB" | "SQD");
        let gunner_slot = ent.current_weapon_number();
        let is_gunner_unit = obj.is_some_and(|o| o.gunner);
        let is_gattling_unit = obj.is_some_and(|o| o.is_gattling);
        let gat_stage = ent.gattling.stage().clamp(0, 2);
        let gat_aa_aim = is_gattling_unit && dir[1] > 0.25;
        // A deployed miner building is an FPS view attachment only; it keeps
        // responding to G but never fires. Stream-A types with no `Primary=`
        // (CMIN/SMIN) and dog bites the retail gates refuse must not invent a
        // 28-damage SA round.
        if cat == EntityCategory::Structure {
            return None;
        }
        let fps_admission = fps_specials_a::fps_fire_admission(self, shooter_id, target_id, rules);
        if !matches!(
            fps_admission,
            fps_specials_a::FpsFireAdmission::Allowed
                | fps_specials_a::FpsFireAdmission::NotSpecial
        ) {
            return None;
        }
        // Remember the live aim/fire target so rally escorts can assist the
        // player's first-person focus (expires after ~90 ticks).
        if let Some(tid) = target_id
            && self
                .substrate
                .entities
                .get(tid)
                .is_some_and(|target| target.lifecycle.object_alive() && target.health.current() > 0)
        {
            self.fps_recent_target =
                Some((tid, self.session.tick().saturating_add(FPS_RECENT_TARGET_TICKS)));
        }
        // Terrorist / Demolition Truck: `TechnoClass::FireAt`'s Suicide arm
        // damages its owner for Strength and launches no bullet.
        if fps_specials_b::fps_click_action(self, shooter_id, None, rules)
            == fps_specials_b::FpsClickAction::Suicide
        {
            let rof = obj
                .and_then(|o| crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16))
                .and_then(|name| rules.weapon(name))
                .map_or(30.0, |w| w.rof.max(1) as f32);
            self.fps_fire_cooldown_ticks =
                ((rof / self.fps_rof_mult()).round() as u16).clamp(1, 240);
            let _ = self.fps_suicide_shot(shooter_id, rules, None, FrameEffects::default());
            return Some(String::new());
        }
        // Per-unit FPS fire gates and special arms. These run before the
        // ordinary bullet is built so a refused shot spawns nothing and an arm
        // that owns its own projectile (spawn-manager missiles, Boris' MiG
        // strike) never duplicates a phantom ballistic bullet.
        let force_fire = self.fps_force_fire_held;
        if let Some(tid) = target_id
            && let Some(tanya_c4) = fps_units_allied::fps_tanya_c4_unit_if_close(
                self,
                shooter_id,
                tid,
                force_fire,
                rules,
                Some(rules.overlay_registry()),
                FrameEffects::default(),
            )
        {
            self.fps_fire_cooldown_ticks = 24;
            // The C4 arm's own VFX/tracer is the feedback; no robotic message.
            self.fps_fire_feedback = None;
            self.emit_fps_special_feedback(tanya_c4.tracer, Some(tid), rules);
            return Some(String::new());
        }
        if raw_type_upper == "ROBO"
            && fps_units_allied::fps_robot_tank_operational(self, shooter_id, rules).is_err()
        {
            return None;
        }
        let resolved_aim = if target_id.is_none() {
            let mut hit_pt = aim_world_hint.unwrap_or([
                origin_xyz[0] + dir[0] * 18.0,
                origin_xyz[1] + dir[1] * 18.0,
                origin_xyz[2] + dir[2] * 18.0,
            ]);
            if aim_world_hint.is_none()
                && let Some(terrain) = self.resolved_terrain.as_ref()
            {
                let elev_scale = crate::map::terrain::ELEVATION_TO_WORLD;
                let max_x = f32::from(terrain.width().saturating_sub(1)).max(0.0);
                let max_z = f32::from(terrain.height().saturating_sub(1)).max(0.0);
                for step in 2..=64 {
                    let t = step as f32 * 0.5;
                    let wx = (origin_xyz[0] + dir[0] * t).clamp(0.0, max_x);
                    let wy = origin_xyz[1] + dir[1] * t;
                    let wz = (origin_xyz[2] + dir[2] * t).clamp(0.0, max_z);
                    let rx = wx.floor() as u16;
                    let ry = wz.floor() as u16;
                    let gy = terrain
                        .cell(rx, ry)
                        .map_or(0.0, |c| f32::from(c.level as i8) * elev_scale);
                    hit_pt = [wx, wy, wz];
                    if wy <= gy + 0.15 {
                        break;
                    }
                }
            }
            if let Some(terrain) = self.resolved_terrain.as_ref() {
                let max_x = f32::from(terrain.width().saturating_sub(1)).max(0.0);
                let max_z = f32::from(terrain.height().saturating_sub(1)).max(0.0);
                hit_pt[0] = hit_pt[0].clamp(0.0, max_x);
                hit_pt[2] = hit_pt[2].clamp(0.0, max_z);
            }
            (
                Some((hit_pt[0].max(0.0).floor() as u16, hit_pt[2].max(0.0).floor() as u16)),
                hit_pt,
            )
        } else {
            (
                None,
                aim_world_hint.unwrap_or([
                    origin_xyz[0] + dir[0] * 6.0,
                    origin_xyz[1] + dir[1] * 6.0,
                    origin_xyz[2] + dir[2] * 6.0,
                ]),
            )
        };
        let aim = fps_units_sov_yuri::FpsSovYuriAim {
            target_id,
            cell: resolved_aim.0,
            world: Some(resolved_aim.1),
            force_fire,
        };
        // Boris in `LaserAirstrike` mode: the click designates a building and
        // summons the real MiGs instead of firing the AKM.
        if raw_type_upper == "BORIS" {
            let sov_state = std::mem::take(&mut self.fps_sov_yuri_state);
            let boris = fps_units_sov_yuri::fps_boris_laser_airstrike(
                self,
                &sov_state,
                shooter_id,
                aim,
                rules,
                Some(rules.overlay_registry()),
                FrameEffects::default(),
            );
            self.fps_sov_yuri_state = sov_state;
            if let Some(outcome) = boris.filter(|outcome| outcome.consumed) {
                self.fps_fire_cooldown_ticks = 30;
                self.fps_fire_feedback = None;
                self.emit_fps_special_feedback(outcome.tracer, target_id, rules);
                return Some(String::new());
            }
        }
        // Carrier / Destroyer run their spawn-manager pool (Hornets / ASW
        // Ospreys) ahead of the deck cannon; a surface Destroyer target falls
        // through to the ordinary cannon, while Carrier never conjures fake rounds.
        if raw_type_upper == "CARRIER" || raw_type_upper == "DEST" {
            let resolved_underwater_sub = if raw_type_upper == "DEST" && target_id.is_none() {
                resolved_aim.0.and_then(|(ax, ay)| {
                    self.substrate.entities.values().find_map(|e| {
                        let eid = e.stable_id();
                        if eid == shooter_id
                            || !e.lifecycle.object_alive()
                            || e.lifecycle.in_limbo()
                            || e.health.current() <= 0
                            || e.death.is_dying()
                        {
                            return None;
                        }
                        if !force_fire
                            && crate::sim::combat::combat_weapon::is_ally_by_object(
                                Some(&self.house_alliances),
                                &self.interner,
                                shooter_owner,
                                e.owner(),
                            )
                        {
                            return None;
                        }
                        let obj = self.object_type(e.type_ref(), rules)?;
                        let tname = self.interner.resolve(e.type_ref());
                        let is_sub = obj.underwater
                            || tname.eq_ignore_ascii_case("SUB")
                            || tname.eq_ignore_ascii_case("BSUB")
                            || tname.eq_ignore_ascii_case("SQD");
                        if !is_sub {
                            return None;
                        }
                        let dx = f32::from(e.position.rx()) - f32::from(ax);
                        let dy = f32::from(e.position.ry()) - f32::from(ay);
                        (dx.hypot(dy) <= 2.5).then_some(eid)
                    })
                })
            } else {
                None
            };
            let eff_target_id = target_id.or(resolved_underwater_sub);
            let aim_underwater = eff_target_id
                .and_then(|target| {
                    let entity = self.substrate.entities.get(target)?;
                    let object = self.object_type(entity.type_ref(), rules)?;
                    let tname = self.interner.resolve(entity.type_ref());
                    Some(
                        object.underwater
                            || tname.eq_ignore_ascii_case("SUB")
                            || tname.eq_ignore_ascii_case("BSUB")
                            || tname.eq_ignore_ascii_case("SQD"),
                    )
                })
                .unwrap_or(false)
                || dir[1] < -0.12;
            if let Some(outcome) = fps_units_allied::fps_carrier_or_dest_sync_spawns(
                self,
                shooter_id,
                eff_target_id,
                resolved_aim.0,
                aim_underwater,
                force_fire,
                rules,
                FrameEffects::default(),
            ) && outcome.consumed
            {
                self.fps_fire_cooldown_ticks = 30;
                self.fps_fire_feedback = None;
                self.emit_fps_special_feedback(outcome.tracer, eff_target_id, rules);
                return Some(String::new());
            }
            if raw_type_upper == "CARRIER" {
                return None;
            }
        }
        // V3 / Dreadnought / Boomer cruise mode: launch the real interceptable
        // spawn-manager rockets when the pool has a ready round, and never
        // conjure an unlinked phantom bullet out of thin air.
        if matches!(raw_type_upper.as_str(), "V3" | "DRED" | "DREAD" | "BSUB") {
            let sov_state = std::mem::take(&mut self.fps_sov_yuri_state);
            let volley = fps_units_sov_yuri::fps_try_fire_spawner_missiles(
                self,
                &sov_state,
                shooter_id,
                aim,
                rules,
                Some(rules.overlay_registry()),
                FrameEffects::default(),
            );
            self.fps_sov_yuri_state = sov_state;
            if let Some(outcome) = volley.filter(|outcome| outcome.consumed) {
                self.fps_fire_cooldown_ticks = 30;
                // The launched rockets and the reticle hitmarker are the
                // feedback; never nag about reload state or "stop moving".
                self.fps_fire_feedback = None;
                self.emit_fps_special_feedback(outcome.tracer, target_id, rules);
                return Some(String::new());
            }
            if matches!(raw_type_upper.as_str(), "V3" | "DRED" | "DREAD") {
                return None;
            }
        }
        // `Ammo=` aircraft (ORCA/BEAG and any Aircraft) spend one round per
        // shot and refuse at zero until the `R` RTB refills them.
        if fps_units_allied::fps_allied_aircraft_check_and_consume_ammo(
            self, shooter_id, rules,
        )
        .is_err()
        {
            return None;
        }
        if self
            .fps_aircraft_rtb
            .is_some_and(|rtb| rtb.aircraft_id == shooter_id)
        {
            self.fps_aircraft_rtb = None;
        }
        if self.fps_air_landed && obj.is_some_and(|o| o.airport_bound) {
            self.fps_air_landed = false;
        }
        let mut weapon = obj
            .and_then(|o| {
                if o.is_gattling {
                    let slot = (gat_stage as usize) * 2 + usize::from(gat_aa_aim);
                    if vet_rank == crate::sim::combat::veterancy::VeterancyRank::Elite {
                        o.elite_weapon_at(slot).or_else(|| o.weapon_at(slot))
                    } else {
                        o.weapon_at(slot)
                    }
                    .or_else(|| crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16))
                    .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
                } else if o.gunner {
                    o.weapon_at(gunner_slot.max(0) as usize)
                        .or_else(|| crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16))
                        .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
                } else if bsub_torpedo_mode {
                    o.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY)
                        .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
                } else if use_deployed_secondary {
                    crate::sim::combat::combat_weapon::secondary_for_tier(o, vet_u16)
                        .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
                        .or_else(|| crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16))
                        .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
                } else {
                    crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16)
                        .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
                        .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
                }
            })
            .and_then(|wname| rules.weapon(wname));

        // Stream A: feed the native `What_Weapon_Should_I_Use` ladder the
        // aimed target so the Brute selects `Smash` against armor/buildings
        // instead of its anti-infantry punch; unarmed miners were rejected
        // above by the admission gate.
        if fps_admission == fps_specials_a::FpsFireAdmission::Allowed
            && let Some(choice) =
                fps_specials_a::fps_select_weapon(self, shooter_id, target_id, rules)
            && let Some(selected) = rules.weapon(&choice.weapon)
        {
            weapon = Some(selected);
        }

        let is_repair = weapon.is_some_and(|w| w.damage < 0);
        let melee_kind = obj.and_then(|o| fps_specials_a::fps_melee_kind(o, &raw_type));
        let is_dog_bite = melee_kind == Some(fps_specials_a::FpsMeleeKind::DogBite);
        let is_melee = melee_kind.is_some();
        if is_dog_bite {
            // A dog's bark rings the nearby spy detector before it bites.
            let _ = fps_specials_a::fps_dog_detect_spies_around(self, shooter_id, 3.2);
        }
        let is_prism = raw_type_upper == "SREF";
        let is_mirage = raw_type_upper == "MGTK";
        let is_sniper = matches!(raw_type_upper.as_str(), "SNIPE" | "VIRUS")
            || (is_gunner_unit && weapon.is_some_and(|w| w.damage >= 100 && !w.is_laser && !w.is_electric_bolt && !w.is_rad_beam));
        let is_electric = matches!(raw_type_upper.as_str(), "SHK" | "TTNK" | "TESLA")
            || weapon.is_some_and(|w| w.is_electric_bolt);
        let is_kirov = raw_type_upper == "ZEP";
        let is_ballistic_missile =
            !is_torpedo && matches!(raw_type_upper.as_str(), "DRED" | "DREAD" | "BSUB" | "V3");
        let is_missile_ship = !is_torpedo
            && !is_repair
            && !(is_gunner_unit && gunner_slot > 0)
            && matches!(raw_type_upper.as_str(), "AEGIS" | "FV");

        let is_open_topped = obj.is_some_and(|object| object.open_topped);
        let bullet_origin_preview = origin_xyz;
        if is_open_topped && weapon.is_none() {
            // An unarmed `OpenTopped=` hull (such as retail `[BFRT]`) only
            // fires through its embarked passengers on their independent ROFs;
            // never invent a phantom 28-damage `SA` hull round.
            self.fps_open_topped_last_aim =
                Some((shooter_id, bullet_origin_preview, dir, aim_world_hint));
            let fired = self.spawn_open_topped_ready_passengers(
                shooter_id,
                bullet_origin_preview,
                dir,
                aim_world_hint,
                force_fire,
                rules,
            );
            return (fired > 0).then(String::new);
        }

        let base_dmg = weapon.map_or(28, |w| {
            if w.damage < 0 {
                w.damage.abs()
            } else if w.damage > 0 {
                w.damage
            } else {
                30
            }
        });
        let raw_dmg = match vet_rank {
            crate::sim::combat::veterancy::VeterancyRank::Elite => (base_dmg * 145) / 100,
            crate::sim::combat::veterancy::VeterancyRank::Veteran => (base_dmg * 120) / 100,
            crate::sim::combat::veterancy::VeterancyRank::Rookie => base_dmg,
        };
        // Native RA2 Gattling plays its stage-looping sound via `GattlingLoop` (no per-shot report).
        let report_sound = if is_gattling_unit {
            String::new()
        } else {
            weapon
                .and_then(|w| w.report.first())
                .cloned()
                .unwrap_or_default()
        };
        let warhead_name = weapon
            .and_then(|w| w.warhead.as_deref())
            .filter(|wn| rules.warhead(wn).is_some())
            .unwrap_or("SA")
            .to_string();
        let cell_spread = rules
            .warhead(&warhead_name)
            .map_or(0.0_f32, |wh| wh.cell_spread_f64 as f32);
        let rof = weapon.map_or(12, |w| w.rof);
        let rof_mult = self.fps_rof_mult();
        let base_cooldown = ((rof.max(1) as f32) / rof_mult).round().clamp(1.0, 240.0);
        let cooldown = match vet_rank {
            crate::sim::combat::veterancy::VeterancyRank::Elite => {
                (base_cooldown * 0.65).round().clamp(1.0, 240.0) as u16
            }
            crate::sim::combat::veterancy::VeterancyRank::Veteran => {
                (base_cooldown * 0.80).round().clamp(1.0, 240.0) as u16
            }
            crate::sim::combat::veterancy::VeterancyRank::Rookie => base_cooldown as u16,
        };
        self.fps_fire_cooldown_ticks = cooldown;
        let fire_frame = self.session.binary_frame();
        if let Some(shooter) = self.substrate.entities.get_mut(shooter_id)
            && shooter.disguise.is_some()
            && let Some(disguise) = shooter.disguise.as_mut()
        {
            disguise.clear_unit();
            disguise.block_reacquisition(fire_frame, 45);
        }

        // Attack dogs perform a snappy forward lunge toward the aim direction on bite!
        if is_dog_bite {
            let horiz_len = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt();
            if horiz_len > 0.05 {
                let step_x = ((dir[0] / horiz_len) * 0.65 * 256.0).round() as i32;
                let step_y = ((dir[2] / horiz_len) * 0.65 * 256.0).round() as i32;
                let (old_rx, old_ry, on_bridge, cur_xy) = {
                    let e = self.substrate.entities.get(shooter_id).expect("checked above");
                    (
                        e.position.rx(),
                        e.position.ry(),
                        e.on_bridge(),
                        crate::sim::movement::ground_pose::position_world_xy(&e.position),
                    )
                };
                let nx = cur_xy[0].saturating_add(step_x);
                let ny = cur_xy[1].saturating_add(step_y);
                let nrx = crate::util::lepton::lepton_to_cell(nx);
                let nry = crate::util::lepton::lepton_to_cell(ny);
                let can_lunge = self.resolved_terrain.as_ref().is_some_and(|t| {
                    nrx >= 0
                        && nry >= 0
                        && nrx < i32::from(t.width())
                        && nry < i32::from(t.height())
                        && t.cell(nrx as u16, nry as u16).is_some_and(|c| {
                            let l = c.land_type;
                            l != crate::rules::terrain_rules::LandType::Water as u8
                                && l != crate::rules::terrain_rules::LandType::Rock as u8
                                && l != crate::rules::terrain_rules::LandType::Wall as u8
                        })
                });
                if can_lunge {
                    let nrx_u = nrx as u16;
                    let nry_u = nry as u16;
                    let terrain_ref = self.resolved_terrain.as_ref();
                    if let Some(e) = self.substrate.entities.get_mut(shooter_id) {
                        e.position.put_world_xy([nx, ny]);
                        e.position.set_height(on_bridge, 0, terrain_ref, None);
                    }
                    self.sync_fps_entity_occupancy(shooter_id, old_rx, old_ry);
                    if nrx_u != old_rx || nry_u != old_ry {
                        self.reveal_fps_surroundings();
                    }
                }
            }
        }

        let warhead_id = self.interner.intern(&warhead_name);
        let projectile_name = if is_torpedo {
            "TORP".to_string()
        } else if raw_type_upper == "V3" {
            "V3ROCKET".to_string()
        } else if matches!(raw_type_upper.as_str(), "DRED" | "DREAD") {
            "DMISL".to_string()
        } else if raw_type_upper == "BSUB" {
            "CMISL".to_string()
        } else {
            weapon
                .and_then(|w| w.projectile.clone())
                .unwrap_or_default()
        };
        let has_turret = obj.is_some_and(|o| o.has_turret);
        let binary_frame = self.session.binary_frame();
        if cat == EntityCategory::Infantry {
            self.fps_pending_infantry_fire = Some(shooter_id);
        } else if let Some(ent) = self.substrate.entities.get_mut(shooter_id) {
            if cat != EntityCategory::Aircraft && dir[0].hypot(dir[2]) > 0.05 {
                let shot_facing = Self::world_dir_to_ra2_facing(dir[0], dir[2]);
                // Keep the shot aligned with the same gradual ROT/turret
                // progression the direct-control step uses; aiming the muzzle
                // no longer teleports the hull or turret.
                if let Some(barrel) = ent.barrel_facing.as_mut() {
                    barrel.set_rot(fps_turret_rot_from(obj));
                    barrel.set(shot_facing, binary_frame);
                } else {
                    ent.body_facing.set_rot(fps_body_rot_from(obj));
                    ent.body_facing.set(shot_facing, binary_frame);
                }
            }
            ent.fire_voxel_recoil(has_turret);
            ent.last_fire_frame.record(binary_frame);
        }
        let effective_beam = is_beam
            || is_prism
            || is_mirage
            || is_electric
            || is_repair
            || weapon.is_some_and(|w| {
                w.is_laser || w.is_big_laser || w.is_rad_beam || w.is_sonic || w.is_railgun
            });
        // Guided flak/missile family. `HTK` fires a high-velocity AA flak
        // shell with an airburst fuse; `BEAG` drops unguided gravity bombs;
        // Orca/IFV/Aegis/Destroyer and `RedEye2`-class rounds climb off the
        // rail and then home on the aimed target.
        let is_flak = raw_type_upper == "HTK";
        let is_beag_bomb = raw_type_upper == "BEAG";
        let homing_shot = !is_melee
            && !is_torpedo
            && !effective_beam
            && !is_ballistic_missile
            && !is_beag_bomb
            && (is_missile_ship
                || raw_type_upper == "ORCA"
                || fps_is_homing_projectile(
                    &projectile_name,
                    weapon.map_or("", |w| w.id.as_str()),
                ));
        let is_explosive = !is_repair
            && (is_kirov
                || is_ballistic_missile
                || is_torpedo
                || is_missile_ship
                || is_flak
                || homing_shot
                || is_beag_bomb
                || cell_spread > 0.2
                || (!is_sniper && raw_dmg >= 65));
        let range_mult = self.fps_range_mult();
        let vanilla_range_cells = weapon.map_or(5.0_f32, |w| {
            ((w.range_leptons.max(256) as f32) / 256.0).max(1.5)
        });
        let effective_range_cells = (vanilla_range_cells * range_mult).clamp(2.0, 160.0);
        let (vel, gravity, ticks_left, max_range_sq, final_dmg, final_spread) = if is_melee {
            // Brute / Dog / Terror Drone: strictly close-quarters melee swipe.
            // The reach comes from the shared stream-A table so `BRUTE` and
            // `BRUT` both stay in melee; the hit applies the retail dog bite
            // (220 vs infantry, 0 otherwise) in `step_fps_bullets`.
            let kind = melee_kind.expect("is_melee implies a melee kind");
            // Point-blank bites/pounces must not fall short: the shot starts
            // at the body center and reaches the melee reach plus a body width.
            let melee_reach =
                fps_specials_a::fps_melee_reach_cells(kind, range_mult) + 0.80;
            (
                [dir[0] * melee_reach, dir[1] * melee_reach, dir[2] * melee_reach],
                0.0_f32,
                1_u16,
                melee_reach * melee_reach,
                if is_dog_bite { raw_dmg } else { raw_dmg.max(65) },
                if is_dog_bite { 0.0 } else { cell_spread },
            )
        } else if is_kirov {
            // Kirov Airship: drops heavy gravity bombs straight down underneath the airship belly.
            (
                [0.0_f32, -0.24_f32, 0.0_f32],
                0.068_f32,
                55_u16,
                f32::INFINITY,
                raw_dmg.max(180),
                cell_spread.max(2.2),
            )
        } else if is_torpedo {
            // Submarines / Boomer naval attack: fast water-skimming torpedo.
            let h_len = dir[0].hypot(dir[2]).max(1e-4);
            let t_speed = 1.15_f32;
            let ticks = (effective_range_cells / t_speed).ceil().clamp(1.0, 240.0) as u16;
            (
                [(dir[0] / h_len) * t_speed, 0.0_f32, (dir[2] / h_len) * t_speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg.max(95),
                cell_spread.max(0.75),
            )
        } else if raw_type_upper == "SCHP" && use_deployed_secondary {
            // Deployed Siege Chopper (`SCHD`) fires 160mm ballistic artillery shells.
            let ballistic_reach = effective_range_cells.max(16.0) * 1.35;
            (
                [dir[0] * 1.95, dir[1] * 1.95 + 0.14, dir[2] * 1.95],
                0.022_f32,
                ((ballistic_reach / 1.95).ceil()).clamp(8.0, 240.0) as u16,
                ballistic_reach * ballistic_reach,
                raw_dmg.max(90),
                cell_spread.max(1.0),
            )
        } else if is_ballistic_missile {
            // Dreadnought / Boomer / V3: high-arcing ballistic rocket using velocity vector from caller
            let ballistic_reach = effective_range_cells.max(20.0) * 1.35;
            (
                dir_xyz,
                0.048_f32,
                120_u16,
                ballistic_reach * ballistic_reach,
                raw_dmg.max(125),
                cell_spread.max(1.65),
            )
        } else if is_flak {
            // Flak Track: high-velocity unguided AA/ground flak shell flying strictly along aim ray.
            let speed = 4.4_f32;
            let ticks = (effective_range_cells / speed).ceil().clamp(1.0, 240.0) as u16;
            (
                [dir[0] * speed, dir[1] * speed, dir[2] * speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg,
                cell_spread.max(0.5),
            )
        } else if is_missile_ship {
            let speed = 2.45_f32;
            let ticks = (effective_range_cells / speed).ceil().clamp(1.0, 240.0) as u16;
            // Rise off the launch pod only when locked onto a target; free-aimed shots fly direct.
            let flare = if target_id.is_some() { 0.55 } else { 0.0 };
            (
                [dir[0] * speed, dir[1] * speed + flare, dir[2] * speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg,
                cell_spread.max(0.75),
            )
        } else if homing_shot {
            // Orca / IFV missile / deployed GGI `RedEye2`: pod flare when locked, then a
            // curving homing arc. The Orca drops slightly forward first.
            let speed = if raw_type_upper == "ORCA" { 3.2 } else { 3.1 };
            let ticks = (effective_range_cells / speed).ceil().clamp(1.0, 240.0) as u16;
            let flare = if target_id.is_none() || cat == EntityCategory::Infantry {
                0.0
            } else if raw_type_upper == "ORCA" {
                -0.10
            } else {
                0.60
            };
            (
                [dir[0] * speed, dir[1] * speed + flare, dir[2] * speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg,
                cell_spread.max(0.75),
            )
        } else if is_beag_bomb {
            // Black Eagle: unguided gravity bombs carried forward by the
            // aircraft, then falling in a parabolic arc.
            let carry = 2.6_f32;
            (
                [dir[0] * carry, dir[1].min(0.0) * carry, dir[2] * carry],
                0.075_f32,
                120_u16,
                f32::INFINITY,
                raw_dmg.max(180),
                cell_spread.max(1.5),
            )
        } else if is_electric {
            // Tesla Trooper / Tesla Tank: snappy jagged lightning arc
            (
                [dir[0] * effective_range_cells, dir[1] * effective_range_cells, dir[2] * effective_range_cells],
                0.0_f32,
                1_u16,
                effective_range_cells * effective_range_cells,
                raw_dmg.max(60),
                cell_spread,
            )
        } else if is_mirage {
            // Mirage Tank thermal heat-ray: instant hitscan beam, high anti-tank/infantry burn
            (
                [dir[0] * effective_range_cells, dir[1] * effective_range_cells, dir[2] * effective_range_cells],
                0.0_f32,
                1_u16,
                effective_range_cells * effective_range_cells,
                raw_dmg.max(100),
                cell_spread,
            )
        } else if is_sniper {
            // Sniper / Virus: ultra-fast pinpoint rifle shot with zero drop
            let speed = 9.5_f32;
            let ticks = (effective_range_cells / speed).ceil().clamp(1.0, 240.0) as u16;
            (
                [dir[0] * speed, dir[1] * speed, dir[2] * speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg.max(125),
                0.0,
            )
        } else if effective_beam {
            (
                [dir[0] * effective_range_cells, dir[1] * effective_range_cells, dir[2] * effective_range_cells],
                0.0_f32,
                1_u16,
                effective_range_cells * effective_range_cells,
                raw_dmg,
                cell_spread,
            )
        } else if cat != EntityCategory::Infantry && is_explosive {
            let speed = 3.0_f32;
            let ticks = (effective_range_cells / speed).ceil().clamp(1.0, 240.0) as u16;
            (
                [dir[0] * speed, dir[1] * speed, dir[2] * speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg,
                cell_spread,
            )
        } else {
            let spd = if is_gattling_unit {
                4.6_f32 + (gat_stage as f32) * 0.75
            } else {
                4.4_f32
            };
            let ticks = (effective_range_cells / spd).ceil().clamp(1.0, 240.0) as u16;
            (
                [dir[0] * spd, dir[1] * spd, dir[2] * spd],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                raw_dmg,
                cell_spread,
            )
        };
        // Guidance profile: unguided flak keeps an airburst fuse when aimed at a live target;
        // homing missiles climb off the rail then curve onto their locked target.
        let homing_spec = if is_flak {
            (target_id.is_some()).then(|| FpsHomingSpec {
                turn_rad: 0.0,
                climb_ticks: 0,
                cruise_speed: (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2])
                    .sqrt()
                    .max(0.5),
                proximity_fuse: 1.35,
            })
        } else if homing_shot && target_id.is_some() {
            Some(FpsHomingSpec {
                turn_rad: 0.28,
                climb_ticks: if raw_type_upper == "ORCA" || cat == EntityCategory::Infantry {
                    0
                } else {
                    3
                },
                cruise_speed: (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2])
                    .sqrt()
                    .max(0.5),
                proximity_fuse: 0.0,
            })
        } else {
            None
        };
        let logical_shooter_owner = if self.fps_controlled_entity == Some(shooter_id) {
            self.session.current_house().unwrap_or(shooter_owner)
        } else {
            shooter_owner
        };
        // Melee starts at the shooter's body center, not the muzzle, so a
        // point-blank target under the crosshair is never overshot.
        let bullet_origin = if is_melee {
            self.substrate.entities.get(shooter_id).map_or(origin_xyz, |entity| {
                let xy =
                    crate::sim::movement::ground_pose::position_world_xy(&entity.position);
                let z_lep = entity.position.exact_z_leptons().unwrap_or_else(|| {
                    i32::from(entity.position.z() as i8)
                        * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                });
                let base_y = (z_lep as f32
                    / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    * crate::map::terrain::ELEVATION_TO_WORLD;
                [xy[0] as f32 / 256.0, base_y + 0.45, xy[1] as f32 / 256.0]
            })
        } else {
            origin_xyz
        };
        self.fps_bullets.push(FpsBullet {
            shooter_id,
            shooter_house: Some(shooter_owner),
            shooter_owner,
            logical_shooter_owner,
            start_pos: bullet_origin,
            pos: bullet_origin,
            vel,
            projectile_name,
            damage: final_dmg,
            warhead_name,
            warhead_id,
            color,
            is_beam: effective_beam,
            is_electric,
            is_prism,
            is_dog_bite,
            melee_kind,
            is_repair,
            is_explosive,
            force_fire,
            cell_spread: final_spread,
            gravity,
            ticks_left,
            max_range_sq,
            target_id,
            target_pos: Some(resolved_aim.1),
            homing_turn_rad: homing_spec.map_or(0.0, |spec| spec.turn_rad),
            climb_ticks: homing_spec.map_or(0, |spec| spec.climb_ticks),
            cruise_speed: homing_spec.map_or(0.0, |spec| spec.cruise_speed),
            age_ticks: 0,
            proximity_fuse: homing_spec.map_or(0.0, |spec| spec.proximity_fuse),
        });
        // `OpenTopped=yes` transports with a hull weapon also fire any ready
        // passengers on each passenger's own independent ROF cooldown.
        if obj.is_some_and(|object| object.open_topped) {
            self.fps_open_topped_last_aim =
                Some((shooter_id, bullet_origin, dir, aim_world_hint));
            let _ = self.spawn_open_topped_ready_passengers(
                shooter_id,
                bullet_origin,
                dir,
                aim_world_hint,
                force_fire,
                rules,
            );
        }
        Some(report_sound)
    }

    /// Spawn FPS bullets for all currently off-cooldown passengers riding inside
    /// an `OpenTopped=yes` transport (`BFRT`), converging all passenger lines
    /// onto `aim_world_hint` (the reticle point) at each passenger's own
    /// independent ROF cooldown scaled by `fps_rof_mult` and veterancy.
    pub(crate) fn spawn_open_topped_ready_passengers(
        &mut self,
        shooter_id: u64,
        origin_xyz: [f32; 3],
        dir: [f32; 3],
        aim_world_hint: Option<[f32; 3]>,
        force_fire: bool,
        rules: &RuleSet,
    ) -> usize {
        let Some(transport) = self.substrate.entities.get(shooter_id) else {
            return 0;
        };
        let shooter_owner = transport.owner();
        let logical_shooter_owner = if self.fps_controlled_entity == Some(shooter_id) {
            self.session.current_house().unwrap_or(shooter_owner)
        } else {
            shooter_owner
        };
        let shots = fps_specials_b::fps_open_topped_passenger_shots(
            self,
            shooter_id,
            dir[1] > 0.25,
            rules,
        );
        let count = shots.len();
        if count == 0 {
            return 0;
        }
        let converge_pt = aim_world_hint.unwrap_or([
            origin_xyz[0] + dir[0] * 24.0,
            origin_xyz[1] + dir[1] * 24.0,
            origin_xyz[2] + dir[2] * 24.0,
        ]);
        let rof_mult = self.fps_rof_mult();
        let range_mult = self.fps_range_mult();
        let range_bonus = f32::from(rules.garrison_rules.open_topped_range_bonus.max(0) as i16);
        let right = [-dir[2], 0.0, dir[0]];
        let right_len = right[0].hypot(right[2]).max(1e-4);
        let mut fired = 0_usize;
        for (index, shot) in shots.into_iter().enumerate() {
            if self
                .fps_passenger_cooldowns
                .get(&shot.passenger_id)
                .copied()
                .unwrap_or(0)
                > 0
            {
                continue;
            }
            let pax_vet = self
                .substrate
                .entities
                .get(shot.passenger_id)
                .map_or(crate::sim::combat::veterancy::VeterancyRank::Rookie, |p| {
                    p.veterancy.rank_kind()
                });
            let base_cd = ((f32::from(shot.rof_ticks.max(1))) / rof_mult)
                .round()
                .clamp(1.0, 240.0);
            let pax_cd = match pax_vet {
                crate::sim::combat::veterancy::VeterancyRank::Elite => {
                    (base_cd * 0.65).round().clamp(1.0, 240.0) as u16
                }
                crate::sim::combat::veterancy::VeterancyRank::Veteran => {
                    (base_cd * 0.80).round().clamp(1.0, 240.0) as u16
                }
                crate::sim::combat::veterancy::VeterancyRank::Rookie => base_cd as u16,
            };
            self.fps_passenger_cooldowns
                .insert(shot.passenger_id, pax_cd.max(1));

            let lateral = (index as f32 - (count as f32 - 1.0) * 0.5) * 0.35;
            let origin = [
                origin_xyz[0] + right[0] / right_len * lateral,
                origin_xyz[1] + 0.55,
                origin_xyz[2] + right[2] / right_len * lateral,
            ];
            let dx = converge_pt[0] - origin[0];
            let dy = converge_pt[1] - origin[1];
            let dz = converge_pt[2] - origin[2];
            let c_len = (dx * dx + dy * dy + dz * dz).sqrt();
            let shot_dir = if c_len > 0.25 {
                [dx / c_len, dy / c_len, dz / c_len]
            } else {
                dir
            };
            let effective_range = ((shot.range_cells.max(2.0) + range_bonus) * range_mult).clamp(2.0, 160.0);
            // Deployed GGI (`RedEye2`) and other passenger missiles curve in
            // from a launch flare just like the hull-fired versions.
            let pax_homing = !shot.is_beam
                && !shot.is_electric
                && fps_is_homing_projectile(&shot.projectile_name, &shot.weapon_name);
            let speed = if shot.is_beam || shot.is_electric {
                effective_range
            } else if pax_homing {
                3.6_f32
            } else {
                3.4_f32
            };
            let ticks = if shot.is_beam || shot.is_electric {
                1_u16
            } else {
                (effective_range / speed).ceil().clamp(1.0, 240.0) as u16
            };
            let pax_dmg = match pax_vet {
                crate::sim::combat::veterancy::VeterancyRank::Elite => (shot.damage * 145) / 100,
                crate::sim::combat::veterancy::VeterancyRank::Veteran => (shot.damage * 120) / 100,
                crate::sim::combat::veterancy::VeterancyRank::Rookie => shot.damage,
            };
            let is_missile_shot = shot.cell_spread > 0.2
                || pax_dmg >= 65
                || shot.projectile_name.contains("Seeker")
                || shot.projectile_name.contains("Missile")
                || pax_homing;
            let launch_flare = if pax_homing { 0.60 } else { 0.0 };
            let warhead_id = self.interner.intern(&shot.warhead_name);
            self.fps_bullets.push(FpsBullet {
                shooter_id,
                shooter_house: Some(shooter_owner),
                shooter_owner,
                logical_shooter_owner,
                start_pos: origin,
                pos: origin,
                vel: [
                    shot_dir[0] * speed,
                    shot_dir[1] * speed + launch_flare,
                    shot_dir[2] * speed,
                ],
                projectile_name: shot.projectile_name,
                damage: pax_dmg,
                warhead_name: shot.warhead_name,
                warhead_id,
                color: shot.color,
                is_beam: shot.is_beam,
                is_electric: shot.is_electric,
                is_prism: false,
                is_dog_bite: false,
                melee_kind: None,
                is_repair: false,
                is_explosive: is_missile_shot,
                force_fire,
                cell_spread: shot.cell_spread,
                gravity: 0.0,
                ticks_left: ticks,
                max_range_sq: effective_range * effective_range,
                target_id: None,
                target_pos: Some(converge_pt),
                homing_turn_rad: if pax_homing { 0.30 } else { 0.0 },
                climb_ticks: if pax_homing { 3 } else { 0 },
                cruise_speed: if pax_homing {
                    ((shot_dir[0] * speed).powi(2)
                        + (shot_dir[1] * speed + launch_flare).powi(2)
                        + (shot_dir[2] * speed).powi(2))
                    .sqrt()
                } else {
                    0.0
                },
                age_ticks: 0,
                proximity_fuse: 0.0,
            });
            fired += 1;
        }
        fired
    }

    /// Autonomous guard fire for passengers embarked inside an `OpenTopped=yes`
    /// FPS transport (`BFRT`) when the driver is NOT actively holding fire: each
    /// ready rider acquires the nearest hostile in range (ground or air) and
    /// fires from its deck port toward that enemy.
    fn step_fps_open_topped_auto_fire(&mut self, transport_id: u64, rules: &RuleSet) {
        let Some(transport) = self.substrate.entities.get(transport_id) else {
            return;
        };
        if !self
            .object_type(transport.type_ref(), rules)
            .is_some_and(|o| o.open_topped)
        {
            return;
        }
        if transport
            .passenger_role()
            .cargo()
            .is_none_or(|c| c.is_empty())
        {
            return;
        }
        let shooter_owner = transport.owner();
        let logical_shooter_owner = self.session.current_house().unwrap_or(shooter_owner);
        let t_loc = crate::sim::movement::ground_pose::object_location(
            transport,
            self.resolved_terrain.as_ref(),
        );
        let t_world = [
            t_loc.x as f32 / 256.0,
            (t_loc.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                * crate::map::terrain::ELEVATION_TO_WORLD
                + 0.65,
            t_loc.y as f32 / 256.0,
        ];
        let ground_shots =
            fps_specials_b::fps_open_topped_passenger_shots(self, transport_id, false, rules);
        let air_shots =
            fps_specials_b::fps_open_topped_passenger_shots(self, transport_id, true, rules);
        let range_mult = self.fps_range_mult();
        let rof_mult = self.fps_rof_mult();
        let range_bonus = f32::from(rules.garrison_rules.open_topped_range_bonus.max(0) as i16);
        let count = ground_shots.len().max(air_shots.len()).max(1);

        let mut queued_bullets = Vec::new();
        let mut new_cooldowns = Vec::new();
        for (index, g_shot) in ground_shots.into_iter().enumerate() {
            let pid = g_shot.passenger_id;
            if self.fps_passenger_cooldowns.get(&pid).copied().unwrap_or(0) > 0 {
                continue;
            }
            let a_shot = air_shots.iter().find(|s| s.passenger_id == pid).cloned();
            let g_range = (g_shot.range_cells.max(2.0) + range_bonus) * range_mult;
            let a_range = a_shot
                .as_ref()
                .map_or(0.0, |s| (s.range_cells.max(2.0) + range_bonus) * range_mult);
            let max_scan = g_range.max(a_range);

            let mut best: Option<(f32, [f32; 3], bool, u64)> = None;
            for target in self.substrate.entities.values() {
                let tid = target.stable_id();
                if tid == transport_id
                    || !target.lifecycle.object_alive()
                    || target.lifecycle.in_limbo()
                    || target.health.current() <= 0
                    || target.death.is_dying()
                {
                    continue;
                }
                if crate::sim::combat::combat_weapon::is_ally_by_object(
                    Some(&self.house_alliances),
                    &self.interner,
                    shooter_owner,
                    target.owner(),
                ) {
                    continue;
                }
                if target.cloak.as_deref().is_some_and(|c| c.state() == 2) {
                    continue;
                }
                let tgt_obj = self.object_type(target.type_ref(), rules);
                if tgt_obj.is_some_and(|o| o.invisible_in_game || o.insignificant || o.underwater) {
                    continue;
                }
                let tgt_loc = crate::sim::movement::ground_pose::object_location(
                    target,
                    self.resolved_terrain.as_ref(),
                );
                let tx = tgt_loc.x as f32 / 256.0;
                let ty = (tgt_loc.z as f32
                    / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    * crate::map::terrain::ELEVATION_TO_WORLD
                    + 0.45;
                let tz = tgt_loc.y as f32 / 256.0;
                let ground_y = self
                    .resolved_terrain
                    .as_ref()
                    .and_then(|t| t.cell(target.position.rx(), target.position.ry()))
                    .map_or(0.0, |c| {
                        f32::from(c.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD
                    });
                let is_airborne =
                    target.category() == EntityCategory::Aircraft || ty > ground_y + 0.55;
                let dist = (tx - t_world[0]).hypot(tz - t_world[2]);
                if dist > max_scan {
                    continue;
                }
                let chosen = if is_airborne {
                    let Some(ref ash) = a_shot else {
                        continue;
                    };
                    if dist > a_range {
                        continue;
                    }
                    ash
                } else if dist <= g_range {
                    &g_shot
                } else {
                    continue;
                };
                if let Some(armor) = tgt_obj.map(|o| o.armor_id())
                    && let Some(wh) = rules.warhead(&chosen.warhead_name)
                    && !wh.interaction(armor).can_fire()
                {
                    continue;
                }
                if best.is_none_or(|(bd, _, _, _)| dist < bd) {
                    best = Some((dist, [tx, ty, tz], is_airborne, tid));
                }
            }
            let Some((_, target_pt, is_airborne, target_uid)) = best else {
                continue;
            };
            let shot = if is_airborne {
                a_shot.unwrap_or(g_shot)
            } else {
                g_shot
            };
            let pax_vet = self
                .substrate
                .entities
                .get(pid)
                .map_or(crate::sim::combat::veterancy::VeterancyRank::Rookie, |p| {
                    p.veterancy.rank_kind()
                });
            let base_cd = ((f32::from(shot.rof_ticks.max(1))) / rof_mult)
                .round()
                .clamp(1.0, 240.0);
            let pax_cd = match pax_vet {
                crate::sim::combat::veterancy::VeterancyRank::Elite => {
                    (base_cd * 0.65).round().clamp(1.0, 240.0) as u16
                }
                crate::sim::combat::veterancy::VeterancyRank::Veteran => {
                    (base_cd * 0.80).round().clamp(1.0, 240.0) as u16
                }
                crate::sim::combat::veterancy::VeterancyRank::Rookie => base_cd as u16,
            };
            new_cooldowns.push((pid, pax_cd.max(1)));
            let angle = (index as f32 / count as f32) * std::f32::consts::TAU;
            let origin = [
                t_world[0] + angle.cos() * 0.28,
                t_world[1] + 0.15,
                t_world[2] + angle.sin() * 0.28,
            ];
            let dx = target_pt[0] - origin[0];
            let dy = target_pt[1] - origin[1];
            let dz = target_pt[2] - origin[2];
            let dlen = (dx * dx + dy * dy + dz * dz).sqrt().max(0.05);
            let s_dir = [dx / dlen, dy / dlen, dz / dlen];
            let effective_range = ((shot.range_cells.max(2.0) + range_bonus) * range_mult).clamp(2.0, 160.0);
            let pax_homing = !shot.is_beam
                && !shot.is_electric
                && fps_is_homing_projectile(&shot.projectile_name, &shot.weapon_name);
            let speed = if shot.is_beam || shot.is_electric {
                effective_range
            } else if pax_homing {
                3.6_f32
            } else {
                3.4_f32
            };
            let ticks = if shot.is_beam || shot.is_electric {
                1_u16
            } else {
                (effective_range / speed).ceil().clamp(1.0, 240.0) as u16
            };
            let pax_dmg = match pax_vet {
                crate::sim::combat::veterancy::VeterancyRank::Elite => (shot.damage * 145) / 100,
                crate::sim::combat::veterancy::VeterancyRank::Veteran => (shot.damage * 120) / 100,
                crate::sim::combat::veterancy::VeterancyRank::Rookie => shot.damage,
            };
            let is_missile_shot = shot.cell_spread > 0.2
                || pax_dmg >= 65
                || shot.projectile_name.contains("Seeker")
                || shot.projectile_name.contains("Missile")
                || pax_homing;
            let launch_flare = if pax_homing { 0.60 } else { 0.0 };
            let warhead_id = self.interner.intern(&shot.warhead_name);
            queued_bullets.push(FpsBullet {
                shooter_id: transport_id,
                shooter_house: Some(shooter_owner),
                shooter_owner,
                logical_shooter_owner,
                start_pos: origin,
                pos: origin,
                vel: [
                    s_dir[0] * speed,
                    s_dir[1] * speed + launch_flare,
                    s_dir[2] * speed,
                ],
                projectile_name: shot.projectile_name,
                damage: pax_dmg,
                warhead_name: shot.warhead_name,
                warhead_id,
                color: shot.color,
                is_beam: shot.is_beam,
                is_electric: shot.is_electric,
                is_prism: false,
                is_dog_bite: false,
                melee_kind: None,
                is_repair: false,
                is_explosive: is_missile_shot,
                force_fire: false,
                cell_spread: shot.cell_spread,
                gravity: 0.0,
                ticks_left: ticks,
                max_range_sq: effective_range * effective_range,
                target_id: Some(target_uid),
                target_pos: Some(target_pt),
                homing_turn_rad: if pax_homing { 0.30 } else { 0.0 },
                climb_ticks: if pax_homing { 3 } else { 0 },
                cruise_speed: if pax_homing {
                    ((s_dir[0] * speed).powi(2)
                        + (s_dir[1] * speed + launch_flare).powi(2)
                        + (s_dir[2] * speed).powi(2))
                    .sqrt()
                } else {
                    0.0
                },
                age_ticks: 0,
                proximity_fuse: 0.0,
            });
        }
        for (pid, cd) in new_cooldowns {
            self.fps_passenger_cooldowns.insert(pid, cd);
        }
        self.fps_bullets.extend(queued_bullets);
    }

    /// Live 3D FPS projectiles currently in flight (read-only for presentation).
    pub fn fps_bullets(&self) -> &[FpsBullet] {
        &self.fps_bullets
    }

    /// Cell coordinates of live Virus toxic clouds (read-only for HUD/minimap).
    pub fn fps_virus_cloud_cells(&self) -> Vec<(u16, u16)> {
        self.fps_sov_yuri_state
            .virus_clouds
            .iter()
            .map(|c| (c.rx, c.ry))
            .collect()
    }

    /// Target airfield pad cell for an active FPS aircraft RTB flight (read-only).
    pub fn fps_aircraft_rtb_target(&self) -> Option<(u16, u16)> {
        self.fps_aircraft_rtb.map(|rtb| rtb.target_cell)
    }

    /// Target refinery entity id for an active FPS war-miner auto-return (read-only).
    pub fn fps_miner_auto_return_bay(&self) -> Option<u64> {
        self.fps_miner_auto_return.map(|(_, bay)| bay)
    }

    /// Extract docked count, total slots, slot bitmask (slots `0..8`), and max
    /// active `Reloading`/`Regenerating` progress from a spawn manager.
    pub fn spawner_telemetry_parts(
        sm: &crate::sim::spawn_manager::SpawnManagerState,
        frame: i32,
    ) -> (i32, i32, u8, Option<f32>) {
        let total = sm.slots().len() as i32;
        let mut ready = 0_i32;
        let mut ready_mask = 0_u8;
        for (idx, s) in sm.slots().iter().enumerate() {
            if s.state() == crate::sim::spawn_manager::SpawnSlotState::ReadyDocked {
                ready += 1;
                if idx < 8 {
                    ready_mask |= 1_u8 << idx;
                }
            }
        }
        let regen_progress = if ready < total {
            // Only slots that are actually rebuilding show a RELOAD bar;
            // `InFlight`/`KamikazeWait`/`Attacking` slots have no timer
            // left (`remaining == 0`) and made the bar flicker at 100%.
            sm.slots()
                .iter()
                .filter(|s| {
                    matches!(
                        s.state(),
                        crate::sim::spawn_manager::SpawnSlotState::Reloading
                            | crate::sim::spawn_manager::SpawnSlotState::Regenerating
                    )
                })
                .map(|s| {
                    let total_ticks = sm.regen_rate().max(1) as f32;
                    let rem = s.timer().remaining(frame).max(0) as f32;
                    (1.0 - rem / total_ticks).clamp(0.0, 1.0)
                })
                .max_by(|a, b| a.total_cmp(b))
        } else {
            None
        };
        (ready, total, ready_mask, regen_progress)
    }

    /// Build [`FpsHudTelemetry`] from pre-captured entity state so both live
    /// queries and detached presentation frames share identical HUD readouts.
    #[allow(clippy::too_many_arguments)]
    pub fn fps_hud_telemetry_from_parts(
        &self,
        unit_id: u64,
        owner: InternedId,
        category: EntityCategory,
        type_ref: InternedId,
        rules: &RuleSet,
        spawner: Option<(i32, i32, Option<f32>)>,
        entity_ammo: Option<(i32, i32)>,
        miner_cargo: Option<(i32, i32, i32)>,
        refinery_count: usize,
    ) -> FpsHudTelemetry {
        let obj = self.object_type(type_ref, rules);
        let (ammo, spawner_regen) = if let Some((ready, total, regen_progress)) = spawner {
            (
                (total > 0).then_some((ready, total, true)),
                regen_progress.map(|p| (ready, total, p, true)),
            )
        } else if let Some((cur, max)) = entity_ammo {
            ((max > 0).then_some((cur, max, false)), None)
        } else {
            (None, None)
        };

        let rtb_reload = self
            .fps_aircraft_rtb
            .filter(|rtb| rtb.aircraft_id == unit_id)
            .and_then(|rtb| {
                let (cur, max) = entity_ammo.unwrap_or((0, 0));
                if max > 0 && cur >= max {
                    return None;
                }
                let interval = rtb.reload_interval_ticks.max(1) as f32;
                let rem = rtb.reload_cooldown_ticks.clamp(0, rtb.reload_interval_ticks) as f32;
                let progress = if self.fps_air_landed {
                    (1.0 - rem / interval).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                Some((cur, max, progress, self.fps_air_landed))
            })
            .or(spawner_regen);

        let is_refinery =
            category == EntityCategory::Structure && obj.is_some_and(|o| o.refinery || o.ore_purifier);
        let treasury = if miner_cargo.is_some() || is_refinery {
            let credits = crate::sim::credit_income::available_money(&self.houses, owner);
            Some((credits, refinery_count))
        } else {
            None
        };

        FpsHudTelemetry {
            ammo,
            rtb_reload,
            miner_cargo,
            treasury,
        }
    }

    /// Read-only ammo, reload progress, harvester cargo, and refinery credit
    /// telemetry for the bottom-left FPS HUD status card.
    pub fn fps_hud_telemetry(&self, unit_id: u64, rules: &RuleSet) -> FpsHudTelemetry {
        let Some(ent) = self.substrate.entities.get(unit_id) else {
            return FpsHudTelemetry::default();
        };
        let obj = self.object_type(ent.type_ref(), rules);
        let owner = ent.owner();
        let frame = self.session.binary_frame() as i32;
        let spawner = ent.spawn_manager.as_ref().map(|sm| {
            let (ready, total, _, regen) = Self::spawner_telemetry_parts(sm, frame);
            (ready, total, regen)
        });
        let entity_ammo = ent.ammo().map(|a| (a.current(), a.max()));
        let miner_cargo = ent.miner.as_ref().map(|miner| {
            let stored: i32 = miner.cargo().iter().map(|b| i32::from(b.value)).sum();
            let bales = miner.cargo().len() as i32;
            let max_bales = obj.map_or(20, |o| o.storage.max(1)).max(bales);
            (stored, bales, max_bales)
        });
        let is_refinery = ent.category() == EntityCategory::Structure
            && obj.is_some_and(|o| o.refinery || o.ore_purifier);
        let refinery_count = if miner_cargo.is_some() || is_refinery {
            self.substrate
                .entities
                .values()
                .filter(|b| {
                    b.category() == EntityCategory::Structure
                        && b.owner() == owner
                        && b.lifecycle.object_alive()
                        && !b.lifecycle.in_limbo()
                        && b.health.current() > 0
                        && self
                            .object_type(b.type_ref(), rules)
                            .is_some_and(|o| o.refinery)
                })
                .count()
        } else {
            0
        };
        self.fps_hud_telemetry_from_parts(
            unit_id,
            owner,
            ent.category(),
            ent.type_ref(),
            rules,
            spawner,
            entity_ammo,
            miner_cargo,
            refinery_count,
        )
    }

    /// Recent resolved 3D FPS bullet impacts for HUD hitmarkers, VFX bursts, and target hit flash.
    pub fn fps_impact_events(&self) -> &[FpsImpactEvent] {
        &self.fps_impact_events
    }

    /// Monotonic sequence counter for resolved 3D FPS bullet impacts.
    pub fn fps_impact_seq(&self) -> u64 {
        self.fps_impact_seq
    }

    /// Monotonic sequence counter for directional FPS damage-taken events.
    pub fn fps_damage_taken_seq(&self) -> u64 {
        self.fps_damage_taken_seq
    }

    fn fps_target_meta(&self, tid: u64, rules: &RuleSet) -> (i32, u8) {
        let Some(ent) = self.substrate.entities.get(tid) else {
            return (0, 0);
        };
        let raw = self.interner.resolve(ent.type_ref());
        let cost = rules.object(raw).map_or(0, |o| o.cost);
        let kind = match ent.category() {
            EntityCategory::Infantry => 1,
            EntityCategory::Structure => 2,
            EntityCategory::Unit | EntityCategory::Aircraft => 3,
        };
        (cost, kind)
    }

    /// Record one resolved FPS special action (Boris laser, Carrier launch,
    /// spawner missile volley) as a presentation impact event so the HUD
    /// hitmarker/tracer feedback fires even though no `FpsBullet` was spawned.
    fn emit_fps_special_feedback(
        &mut self,
        tracer: Option<([f32; 3], [f32; 3], [f32; 3], bool)>,
        target_id: Option<u64>,
        rules: &RuleSet,
    ) {
        let Some((start_pos, hit_pos, color, hostile)) = tracer else {
            return;
        };
        let (target_value, target_kind) =
            target_id.map_or((0, 0), |id| self.fps_target_meta(id, rules));
        self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
        self.fps_impact_events.push(FpsImpactEvent {
            seq: self.fps_impact_seq,
            start_pos,
            hit_pos,
            target_id,
            target_value,
            target_kind,
            hit_enemy: hostile,
            killed: false,
            damage_dealt: 0,
            color,
            is_beam: true,
            is_electric: false,
            is_explosive: false,
        });
        if self.fps_impact_events.len() > 256 {
            let excess = self.fps_impact_events.len() - 256;
            self.fps_impact_events.drain(0..excess);
        }
    }

    /// Recent directional damage hits suffered by the FPS-piloted unit.
    pub fn fps_damage_taken_events(&self) -> &[FpsDamageTakenEvent] {
        &self.fps_damage_taken_events
    }

    pub fn fps_air_landed(&self) -> bool {
        self.fps_air_landed
    }

    pub fn set_fps_air_landed(&mut self, landed: bool) {
        self.fps_air_landed = landed;
    }

    pub(crate) fn record_fps_damage_taken(&mut self, attacker_id: Option<u64>, damage: i32) {
        let attacker_pos = attacker_id.and_then(|aid| {
            let ent = self.substrate.entities.get(aid)?;
            let wx = f32::from(ent.position.rx()) + ent.position.sub_x().to_num::<f32>() / 256.0;
            let wz = f32::from(ent.position.ry()) + ent.position.sub_y().to_num::<f32>() / 256.0;
            let z_lep = ent.position.exact_z_leptons().unwrap_or_else(|| {
                i32::from(ent.position.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
            });
            let wy = (z_lep as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                * crate::map::terrain::ELEVATION_TO_WORLD;
            Some([wx, wy, wz])
        });
        self.fps_damage_taken_seq = self.fps_damage_taken_seq.wrapping_add(1);
        self.fps_damage_taken_events.push(FpsDamageTakenEvent {
            seq: self.fps_damage_taken_seq,
            attacker_pos,
            damage,
        });
        if self.fps_damage_taken_events.len() > 16 {
            let excess = self.fps_damage_taken_events.len() - 16;
            self.fps_damage_taken_events.drain(0..excess);
        }
    }

    fn step_fps_magnetron(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        let Some((caster_id, hint_tid, aim_world)) = self.fps_magnet_beam else {
            if let Some(held) = self.fps_magnet_held.take()
                && !self.fps_magnet_falling.contains(&held)
            {
                self.fps_magnet_falling.push(held);
            }
            return;
        };
        let Some((caster_xy, caster_loc, caster_flh, caster_owner, caster_house, caster_ok)) = self
            .substrate
            .entities
            .get(caster_id)
            .map(|e| {
                let raw = self.interner.resolve(e.type_ref());
                let loc = crate::sim::movement::ground_pose::object_location(
                    e,
                    self.resolved_terrain.as_ref(),
                );
                let flh = rules
                    .object(raw)
                    .map(|object| {
                        crate::sim::combat::fire_coord::fire_coordinate(
                            self,
                            rules,
                            &crate::sim::combat::fire_coord::FireSource::of_entity(e),
                            object,
                            0,
                            (e.weapon_burst.index() & 1) as u8,
                            crate::rules::flh::Flh::default(),
                        )
                        .coord
                    })
                    .unwrap_or(crate::sim::projectile::ProjectileCoord {
                        x: loc.x,
                        y: loc.y,
                        z: loc.z + 120,
                    });
                (
                    crate::sim::movement::ground_pose::position_world_xy(&e.position),
                    loc,
                    flh,
                    e.owner(),
                    Some(e.owner()),
                    e.lifecycle.object_alive()
                        && !e.lifecycle.in_limbo()
                        && e.health.current() > 0
                        && raw.eq_ignore_ascii_case("TELE"),
                )
            })
        else {
            self.clear_fps_magnet_wave_for(caster_id);
            self.fps_magnet_beam = None;
            return;
        };
        if !caster_ok {
            self.clear_fps_magnet_wave_for(caster_id);
            self.fps_magnet_beam = None;
            if let Some(held) = self.fps_magnet_held.take()
                && !self.fps_magnet_falling.contains(&held)
            {
                self.fps_magnet_falling.push(held);
            }
            return;
        }

        // Maintain a live Wave(wave_type = 3, Magnetic) anchored to the Magnetron's real FLH
        // and the live held/aimed target coordinate on both 2D overview and 3D tactical views.
        let src_coord = crate::sim::projectile::ProjectileCoord {
            x: caster_flh.x,
            y: caster_flh.y,
            z: caster_flh.z.max(caster_loc.z + 90),
        };
        let active_target_entity = self
            .fps_magnet_held
            .or(hint_tid)
            .filter(|&t| t != caster_id)
            .and_then(|t| {
                self.substrate
                    .entities
                    .get(t)
                    .filter(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo() && e.health.current() > 0)
                    .map(|e| (t, e))
            });
        let (tgt_kind, dst_xy_z) = if let Some((tid, ent)) = active_target_entity {
            let loc = crate::sim::movement::ground_pose::object_location(
                ent,
                self.resolved_terrain.as_ref(),
            );
            (
                crate::sim::combat::TargetKind::Entity(tid),
                crate::sim::projectile::ProjectileCoord {
                    x: loc.x,
                    y: loc.y,
                    z: loc.z + 60,
                },
            )
        } else {
            let dst = crate::sim::projectile::ProjectileCoord {
                x: (aim_world[0] * 256.0).round() as i32,
                y: (aim_world[2] * 256.0).round() as i32,
                z: ((aim_world[1] / crate::map::terrain::ELEVATION_TO_WORLD)
                    * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    .round() as i32,
            };
            let aim_rx = crate::util::lepton::lepton_to_cell(dst.x).max(0) as u16;
            let aim_ry = crate::util::lepton::lepton_to_cell(dst.y).max(0) as u16;
            (crate::sim::combat::TargetKind::Cell(aim_rx, aim_ry), dst)
        };
        let target_is_unit = active_target_entity
            .is_some_and(|(_, e)| e.category() == EntityCategory::Unit);
        let (first, second) = if rules.ares() || !target_is_unit {
            (src_coord, dst_xy_z)
        } else {
            (dst_xy_z, src_coord)
        };
        let needs_replace = self
            .active_wave_links
            .get(&caster_id)
            .copied()
            .and_then(|wid| self.waves.get(wid))
            .is_some_and(|w| w.wave_type() != 3 || w.target_ref() != Some(tgt_kind));
        if needs_replace {
            self.clear_fps_magnet_wave_for(caster_id);
        }
        let updated_existing = self
            .active_wave_links
            .get(&caster_id)
            .copied()
            .and_then(|wid| self.waves.get_mut(wid))
            .filter(|w| w.wave_type() == 3)
            .is_some_and(|w| {
                w.refresh_fps_wave(first, second);
                true
            });
        if !updated_existing {
            let mut wave =
                crate::sim::wave::Wave::new_owned(3, caster_id, tgt_kind, first, second);
            wave.refresh_fps_wave(first, second);
            self.admit_fired_wave(caster_id, wave, rules, overlay_registry);
            if let Some(wid) = self.active_wave_links.get(&caster_id).copied()
                && let Some(w) = self.waves.get_mut(wid)
            {
                w.refresh_fps_wave(first, second);
            }
        }

        let candidate_id = self.fps_magnet_held.or(hint_tid).filter(|&t| t != caster_id);
        let Some(tid) = candidate_id else {
            return;
        };
        let Some((t_cat, t_xy, t_rx, t_ry, t_alive, t_air_unit, t_before_hp)) = self
            .substrate
            .entities
            .get(tid)
            .map(|e| {
                let raw = self.interner.resolve(e.type_ref());
                let air = e.category() == EntityCategory::Aircraft
                    || rules.object(raw).is_some_and(|o| {
                        matches!(
                            o.locomotor,
                            crate::rules::locomotor_type::LocomotorKind::Fly
                                | crate::rules::locomotor_type::LocomotorKind::Jumpjet
                        )
                    });
                (
                    e.category(),
                    crate::sim::movement::ground_pose::position_world_xy(&e.position),
                    e.position.rx(),
                    e.position.ry(),
                    e.lifecycle.object_alive() && !e.lifecycle.in_limbo() && e.health.current() > 0,
                    air,
                    e.health.current(),
                )
            })
        else {
            if self.fps_magnet_held == Some(tid) {
                self.fps_magnet_held = None;
            }
            return;
        };
        if !t_alive {
            if self.fps_magnet_held == Some(tid) {
                self.fps_magnet_held = None;
            }
            return;
        }
        // Default: the magnet beam never targets the caster's own side unless
        // Ctrl force-fires. An already-held ally is released instead.
        let effective_caster_owner = if self.fps_controlled_entity == Some(caster_id) {
            self.session.current_house().unwrap_or(caster_owner)
        } else {
            caster_owner
        };
        let target_owner = self
            .substrate
            .entities
            .get(tid)
            .map(|entity| entity.owner())
            .unwrap_or_default();
        let target_is_ally = target_owner == effective_caster_owner
            || self
                .house_alliances
                .is_allied(&self.interner, effective_caster_owner, target_owner);
        if target_is_ally && !self.fps_force_fire_held {
            if self.fps_magnet_held == Some(tid) {
                self.fps_magnet_held = None;
                if !self.fps_magnet_falling.contains(&tid) {
                    self.fps_magnet_falling.push(tid);
                }
            }
            return;
        }
        let magnet_range_cells = self
            .substrate
            .entities
            .get(caster_id)
            .and_then(|e| rules.object(self.interner.resolve(e.type_ref())))
            .and_then(|o| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
            .and_then(|wn| rules.weapon(wn))
            .map_or(10.0_f32, |w| {
                ((w.range_leptons.max(256) as f32) / 256.0).max(2.0)
            });
        let max_range_lep = magnet_range_cells * self.fps_range_mult() * 256.0;
        let dx_c = (t_xy[0] - caster_xy[0]) as f32;
        let dy_c = (t_xy[1] - caster_xy[1]) as f32;
        if dx_c * dx_c + dy_c * dy_c > max_range_lep * max_range_lep {
            if let Some(held) = self.fps_magnet_held.take()
                && !self.fps_magnet_falling.contains(&held)
            {
                self.fps_magnet_falling.push(held);
            }
            return;
        }

        if t_cat == EntityCategory::Structure {
            if let Some(held) = self.fps_magnet_held.take()
                && !self.fps_magnet_falling.contains(&held)
            {
                self.fps_magnet_falling.push(held);
            }
            if self.fps_magnet_cooldown == 0 {
                self.fps_magnet_cooldown = 4;
                let wh_id = self.interner.intern(if rules.warhead("MagneWH").is_some() {
                    "MagneWH"
                } else {
                    "SA"
                });
                let event = crate::sim::combat::EntityDamageEvent::area(
                    tid,
                    26,
                    0,
                    caster_id,
                    caster_house,
                    wh_id,
                );
                let mut run = crate::sim::combat::world_receiver::ReceiverRun::default()
                    .with_effects(effects);
                let (death, pings, _dmg) =
                    crate::sim::combat::world_receiver::commit_receiver(
                        self,
                        &mut run,
                        crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
                        rules,
                        overlay_registry,
                    );
                let navigation = run.finish();
                let _ = self.absorb_noncombat_damage_effects(
                    rules,
                    overlay_registry,
                    death,
                    pings,
                    navigation,
                    effects,
                );
                let (after_hp, after_alive) = self
                    .substrate
                    .entities
                    .get(tid)
                    .map_or((0, false), |e| {
                        (e.health.current(), e.lifecycle.object_alive() && e.health.current() > 0)
                    });
                let dmg_dealt = (t_before_hp - after_hp).max(0);
                let killed = t_before_hp > 0 && !after_alive;
                let effective_caster_owner = if self.fps_controlled_entity == Some(caster_id) {
                    self.session.current_house().unwrap_or(caster_owner)
                } else {
                    caster_owner
                };
                let is_enemy = self.substrate.entities.get(tid).is_some_and(|e| {
                    e.owner() != effective_caster_owner
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, effective_caster_owner, e.owner())
                });
                let (t_val, t_kind) = self.fps_target_meta(tid, rules);
                self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                self.fps_impact_events.push(FpsImpactEvent {
                    seq: self.fps_impact_seq,
                    start_pos: [
                        caster_xy[0] as f32 / 256.0,
                        1.0,
                        caster_xy[1] as f32 / 256.0,
                    ],
                    hit_pos: [
                        t_xy[0] as f32 / 256.0,
                        1.0,
                        t_xy[1] as f32 / 256.0,
                    ],
                    target_id: Some(tid),
                    target_value: t_val,
                    target_kind: t_kind,
                    hit_enemy: is_enemy,
                    killed,
                    damage_dealt: if killed {
                        dmg_dealt.max(t_before_hp.max(1))
                    } else {
                        dmg_dealt
                    },
                    color: [0.78, 0.24, 1.0],
                    is_beam: true,
                    is_electric: false,
                    is_explosive: killed,
                });
            }
        } else if t_cat == EntityCategory::Unit && !t_air_unit {
            self.fps_magnet_held = Some(tid);
            self.fps_magnet_casters.insert(tid, caster_id);
            self.fps_magnet_falling.retain(|&id| id != tid);
            let ground_z_lep = self
                .resolved_terrain
                .as_ref()
                .and_then(|t| t.cell(t_rx, t_ry))
                .map_or(0, |c| {
                    i32::from(c.level as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                });
            let goal_x = (aim_world[0] * 256.0).round() as i32;
            let goal_y = (aim_world[2] * 256.0).round() as i32;
            let gx_off = goal_x - caster_xy[0];
            let gy_off = goal_y - caster_xy[1];
            let g_len = ((gx_off as f32).hypot(gy_off as f32)).max(1.0);
            let max_carry_lep = 12.5_f32 * 256.0;
            let (clamped_gx, clamped_gy) = if g_len > max_carry_lep {
                let s = max_carry_lep / g_len;
                (
                    caster_xy[0] + (gx_off as f32 * s).round() as i32,
                    caster_xy[1] + (gy_off as f32 * s).round() as i32,
                )
            } else {
                (goal_x, goal_y)
            };
            let pdx = clamped_gx - t_xy[0];
            let pdy = clamped_gy - t_xy[1];
            let p_len = (pdx as f32).hypot(pdy as f32);
            let step_xy = if p_len > 28.0 {
                let s = 14.0 / p_len;
                ((pdx as f32 * s).round() as i32, (pdy as f32 * s).round() as i32)
            } else {
                (0, 0)
            };
            let next_x = t_xy[0].saturating_add(step_xy.0);
            let next_y = t_xy[1].saturating_add(step_xy.1);
            let next_rx = crate::util::lepton::lepton_to_cell(next_x).max(0) as u16;
            let next_ry = crate::util::lepton::lepton_to_cell(next_y).max(0) as u16;
            let in_bounds = self.resolved_terrain.as_ref().is_some_and(|t| {
                next_rx < t.width()
                    && next_ry < t.height()
                    && crate::sim::cell_rect::cell_is_in_playfield_height_aware(
                        (i32::from(next_rx), i32::from(next_ry)),
                        self.playfield_bounds,
                        Some(t),
                    )
            });
            let (final_x, final_y) = if in_bounds {
                (next_x, next_y)
            } else {
                (t_xy[0], t_xy[1])
            };

            if let Some(ent) = self.substrate.entities.get_mut(tid) {
                ent.attack_target.set(None);
                ent.navigation.stop_moving();
                ent.navigation.store_nav_com(None);
                ent.position.put_world_xy([final_x, final_y]);
                let cur_z = ent.position.exact_z_leptons().unwrap_or(ground_z_lep);
                let target_z = ground_z_lep + 480;
                let next_z = if cur_z < target_z {
                    (cur_z + 24).min(target_z)
                } else {
                    cur_z
                };
                ent.position.put_z(next_z);
                ent.on_bridge.store(false);
                if let Some(loco) = ent.locomotor.as_mut() {
                    loco.store_ground_layer(false);
                }
            }
            Self::submit_object_display(
                &mut self.substrate,
                tid,
                crate::sim::world::display_layers::DisplayLayer::TOP,
            );
            self.sync_fps_entity_occupancy(tid, t_rx, t_ry);
        }
    }

    fn step_fps_magnet_falling(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        if self.fps_magnet_falling.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.fps_magnet_falling);
        let mut still_falling = Vec::new();
        for fid in ids {
            let Some((fx, fz, rx, ry, cur_z, speed_type, is_alive, before_hp, on_bridge)) = self
                .substrate
                .entities
                .get(fid)
                .map(|e| {
                    let raw = self.interner.resolve(e.type_ref());
                    let st = rules.object(raw).map_or(SpeedType::Track, |o| o.speed_type);
                    let xy = crate::sim::movement::ground_pose::position_world_xy(&e.position);
                    (
                        xy[0] as f32 / 256.0,
                        xy[1] as f32 / 256.0,
                        e.position.rx(),
                        e.position.ry(),
                        e.position.exact_z_leptons().unwrap_or(0),
                        st,
                        e.lifecycle.object_alive() && !e.lifecycle.in_limbo() && e.health.current() > 0,
                        e.health.current(),
                        e.on_bridge(),
                    )
                })
            else {
                continue;
            };
            if !is_alive {
                continue;
            }
            let (ground_z_lep, is_water, is_rock_or_wall) = self
                .resolved_terrain
                .as_ref()
                .and_then(|t| t.cell(rx, ry))
                .map_or((0, false, false), |c| {
                    (
                        i32::from(c.level as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS,
                        c.land_type == crate::rules::terrain_rules::LandType::Water as u8,
                        matches!(
                            c.land_type,
                            x if x == crate::rules::terrain_rules::LandType::Rock as u8
                                || x == crate::rules::terrain_rules::LandType::Wall as u8
                        ),
                    )
                });
            // Detect live Structure beneath or along building edges (0.30-cell margin)
            let hit_struct = self
                .substrate
                .entities
                .values()
                .filter(|e| {
                    e.stable_id() != fid
                        && e.category() == EntityCategory::Structure
                        && e.lifecycle.object_alive()
                        && !e.lifecycle.in_limbo()
                        && e.health.current() > 0
                })
                .find_map(|e| {
                    let raw = self.interner.resolve(e.type_ref());
                    let (fw, fh) = rules
                        .object(raw)
                        .map_or((1, 1), |o| o.foundation.dimensions());
                    let x0 = f32::from(e.position.rx()) - 0.30;
                    let z0 = f32::from(e.position.ry()) - 0.30;
                    let x1 = f32::from(e.position.rx()) + f32::from(fw.max(1)) + 0.30;
                    let z1 = f32::from(e.position.ry()) + f32::from(fh.max(1)) + 0.30;
                    if fx >= x0 && fx <= x1 && fz >= z0 && fz <= z1 {
                        let bz = e.position.exact_z_leptons().unwrap_or(ground_z_lep);
                        Some((e.stable_id(), e.owner(), e.health.current(), bz))
                    } else {
                        None
                    }
                });
            // Any live ground unit/infantry directly under the falling hull is
            // crushed on touchdown, even over flat, clear terrain.
            let hit_under_units: Vec<(u64, InternedId, i32)> = self
                .substrate
                .entities
                .values()
                .filter(|entity| {
                    entity.stable_id() != fid
                        && matches!(
                            entity.category(),
                            EntityCategory::Unit | EntityCategory::Infantry
                        )
                        && entity.lifecycle.object_alive()
                        && !entity.lifecycle.in_limbo()
                        && entity.health.current() > 0
                })
                .filter_map(|entity| {
                    let xy = crate::sim::movement::ground_pose::position_world_xy(
                        &entity.position,
                    );
                    let dx = xy[0] as f32 / 256.0 - fx;
                    let dz = xy[1] as f32 / 256.0 - fz;
                    (dx * dx + dz * dz <= 0.90 * 0.90).then_some((
                        entity.stable_id(),
                        entity.owner(),
                        entity.health.current(),
                    ))
                })
                .collect();
            let near_cliff_or_rock = self.resolved_terrain.as_ref().is_some_and(|t| {
                let c_lvl = t.cell(rx, ry).map_or(0, |c| c.level as i8);
                (-1_i16..=1).any(|dy| {
                    (-1_i16..=1).any(|dx| {
                        let nx = i32::from(rx) + i32::from(dx);
                        let ny = i32::from(ry) + i32::from(dy);
                        if nx < 0 || ny < 0 || nx >= i32::from(t.width()) || ny >= i32::from(t.height()) {
                            return false;
                        }
                        let ux = nx as u16;
                        let uy = ny as u16;
                        let Some(nc) = t.cell(ux, uy) else {
                            return false;
                        };
                        let dist_sq = (fx - (f32::from(ux) + 0.5)).powi(2)
                            + (fz - (f32::from(uy) + 0.5)).powi(2);
                        dist_sq <= 0.72 * 0.72
                            && (nc.land_type == crate::rules::terrain_rules::LandType::Rock as u8
                                || (nc.level as i8 - c_lvl).abs() >= 2)
                    })
                })
            });
            let has_wall_overlay = self
                .overlay_grid
                .as_ref()
                .zip(overlay_registry)
                .is_some_and(|(g, reg)| {
                    g.cell(rx, ry)
                        .overlay_id
                        .and_then(|oid| reg.flags(oid))
                        .is_some_and(|f| f.wall)
                });
            let has_terrain_prop = self.terrain_objects.id_at((rx, ry)).is_some_and(|tid| {
                self.terrain_objects.get(tid).is_some_and(|o| o.is_live())
            });
            let impact_z_lep = hit_struct
                .map_or(ground_z_lep, |(_, _, _, bz)| ground_z_lep.max(bz + 180));

            let next_z = cur_z - 46;
            if next_z > impact_z_lep {
                if let Some(ent) = self.substrate.entities.get_mut(fid) {
                    ent.position.put_z(next_z);
                }
                still_falling.push(fid);
            } else {
                if let Some(ent) = self.substrate.entities.get_mut(fid) {
                    ent.position.put_z(ground_z_lep);
                }
                Self::submit_object_display(
                    &mut self.substrate,
                    fid,
                    crate::sim::world::display_layers::DisplayLayer::GROUND,
                );
                let drown = is_water
                    && !on_bridge
                    && !matches!(
                        speed_type,
                        SpeedType::Float | SpeedType::Hover | SpeedType::Amphibious
                    );
                let fatal_terrain_crash =
                    is_rock_or_wall || near_cliff_or_rock || has_wall_overlay || has_terrain_prop;
                let crash_dmg = if hit_struct.is_some()
                    || !hit_under_units.is_empty()
                    || drown
                    || fatal_terrain_crash
                {
                    before_hp.max(1).saturating_add(10_000)
                } else {
                    55
                };
                let caster_id = self
                    .fps_magnet_casters
                    .remove(&fid)
                    .or(self.fps_controlled_entity)
                    .unwrap_or(fid);
                let shooter_house = self
                    .substrate
                    .entities
                    .get(caster_id)
                    .map(|e| e.owner());
                let effective_caster_owner = if self.fps_controlled_entity == Some(caster_id) {
                    self.session
                        .current_house()
                        .or(shooter_house)
                        .unwrap_or_default()
                } else {
                    shooter_house.unwrap_or_default()
                };
                let falling_target_owner = self
                    .substrate
                    .entities
                    .get(fid)
                    .map(|e| e.owner())
                    .unwrap_or_default();
                let is_enemy_victim = caster_id != fid
                    && falling_target_owner != effective_caster_owner
                    && !self.house_alliances.is_allied(
                        &self.interner,
                        effective_caster_owner,
                        falling_target_owner,
                    );
                let combat = &rules.combat_damage;
                let fall_base_hp = if combat.current_strength_damage {
                    before_hp.max(0)
                } else {
                    self.substrate
                        .entities
                        .get(fid)
                        .and_then(|e| self.object_type(e.type_ref(), rules))
                        .map_or(before_hp.max(1), |o| o.strength)
                };
                let fall_dmg = (f64::from(fall_base_hp)
                    * f64::from(combat.falling_damage_multiplier))
                .trunc()
                .max(0.0) as i32;
                let c4_wh_name = if rules.warhead(&rules.bridge_warheads.c4_name).is_some() {
                    rules.bridge_warheads.c4_name.as_str()
                } else if rules.warhead("Super").is_some() {
                    "Super"
                } else if rules.warhead("AP").is_some() {
                    "AP"
                } else {
                    "SA"
                };
                let crush_wh_name = if rules.warhead(&rules.bridge_warheads.crush_name).is_some() {
                    rules.bridge_warheads.crush_name.as_str()
                } else {
                    c4_wh_name
                };
                let wh_id = self.interner.intern(c4_wh_name);
                let crush_wh_id = self.interner.intern(crush_wh_name);
                self.apply_fps_crash_damage(
                    fid,
                    crash_dmg,
                    caster_id,
                    shooter_house,
                    wh_id,
                    rules,
                    overlay_registry,
                    effects,
                );
                let (after_hp, after_alive) = self
                    .substrate
                    .entities
                    .get(fid)
                    .map_or((0, false), |e| {
                        (e.health.current(), e.lifecycle.object_alive() && e.health.current() > 0)
                    });
                let dmg_dealt = (before_hp - after_hp).max(0);
                let killed = before_hp > 0 && !after_alive;
                let wy = (impact_z_lep as f32
                    / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    * crate::map::terrain::ELEVATION_TO_WORLD;
                let (fid_val, fid_kind) = self.fps_target_meta(fid, rules);
                self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                self.fps_impact_events.push(FpsImpactEvent {
                    seq: self.fps_impact_seq,
                    start_pos: [fx, wy + 1.5, fz],
                    hit_pos: [fx, wy + 0.1, fz],
                    target_id: Some(fid),
                    target_value: fid_val,
                    target_kind: fid_kind,
                    hit_enemy: is_enemy_victim,
                    killed,
                    damage_dealt: if killed {
                        dmg_dealt.max(before_hp.max(1))
                    } else {
                        dmg_dealt
                    },
                    color: [0.82, 0.35, 1.0],
                    is_beam: false,
                    is_electric: false,
                    is_explosive: true,
                });

                // Units under the hull are crushed outright: a dropped tank
                // that lands on another tank destroys it directly.
                for (under_id, under_owner, under_before_hp) in &hit_under_units {
                    let under_lethal = (*under_before_hp).max(1).saturating_add(10_000);
                    self.apply_fps_crash_damage(
                        *under_id,
                        under_lethal,
                        caster_id,
                        shooter_house,
                        crush_wh_id,
                        rules,
                        overlay_registry,
                        effects,
                    );
                    let (under_after_hp, under_alive) = self
                        .substrate
                        .entities
                        .get(*under_id)
                        .map_or((0, false), |e| {
                            (
                                e.health.current(),
                                e.lifecycle.object_alive() && e.health.current() > 0,
                            )
                        });
                    let under_dmg = (*under_before_hp - under_after_hp).max(0);
                    let under_killed = *under_before_hp > 0 && !under_alive;
                    let under_is_enemy = *under_owner != effective_caster_owner
                        && !self.house_alliances.is_allied(
                            &self.interner,
                            effective_caster_owner,
                            *under_owner,
                        );
                    let (under_val, under_kind) = self.fps_target_meta(*under_id, rules);
                    self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                    self.fps_impact_events.push(FpsImpactEvent {
                        seq: self.fps_impact_seq,
                        start_pos: [fx, wy + 1.5, fz],
                        hit_pos: [fx, wy + 0.2, fz],
                        target_id: Some(*under_id),
                        target_value: under_val,
                        target_kind: under_kind,
                        hit_enemy: under_is_enemy,
                        killed: under_killed,
                        damage_dealt: if under_killed {
                            under_dmg.max((*under_before_hp).max(1))
                        } else {
                            under_dmg
                        },
                        color: [1.0, 0.5, 0.2],
                        is_beam: false,
                        is_electric: false,
                        is_explosive: true,
                    });
                }

                // Dropping a tank onto a building deals original Crush/Super damage equal to falling tank strength * FallingDamageMultiplier (100% vs all building armors).
                if let Some((bld_id, bld_owner, bld_before_hp, _)) = hit_struct {
                    let bld_crash_dmg = fall_dmg.max(1);
                    self.apply_fps_crash_damage(
                        bld_id,
                        bld_crash_dmg,
                        caster_id,
                        shooter_house,
                        crush_wh_id,
                        rules,
                        overlay_registry,
                        effects,
                    );
                    let (bld_after_hp, bld_alive) = self
                        .substrate
                        .entities
                        .get(bld_id)
                        .map_or((0, false), |e| {
                            (e.health.current(), e.lifecycle.object_alive() && e.health.current() > 0)
                        });
                    let bld_dmg = (bld_before_hp - bld_after_hp).max(0);
                    let bld_killed = bld_before_hp > 0 && !bld_alive;
                    let (bld_val, bld_kind) = self.fps_target_meta(bld_id, rules);
                    self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                    self.fps_impact_events.push(FpsImpactEvent {
                        seq: self.fps_impact_seq,
                        start_pos: [fx, wy + 1.2, fz],
                        hit_pos: [fx, wy + 0.3, fz],
                        target_id: Some(bld_id),
                        target_value: bld_val,
                        target_kind: bld_kind,
                        hit_enemy: bld_owner != effective_caster_owner
                            && !self.house_alliances.is_allied(
                                &self.interner,
                                effective_caster_owner,
                                bld_owner,
                            ),
                        killed: bld_killed,
                        damage_dealt: bld_dmg,
                        color: [1.0, 0.55, 0.25],
                        is_beam: false,
                        is_electric: false,
                        is_explosive: true,
                    });
                }
            }
        }
        self.fps_magnet_falling = still_falling;
    }

    /// Per-tick FPS steps that belong to individual Allied/Soviet/Yuri units:
    /// Mirage camouflage, driven-vehicle crush, virus clouds, Mastermind
    /// overload and Flying Disc hover. All are no-ops for other pilots.
    fn step_fps_special_unit_steps(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        // Virus clouds persist in the world even while the player is not
        // piloting, so step them before the pilot guard.
        let mut state = std::mem::take(&mut self.fps_sov_yuri_state);
        let _ = fps_units_sov_yuri::fps_step_virus_clouds(
            self,
            &mut state,
            rules,
            overlay_registry,
            effects,
        );
        self.fps_sov_yuri_state = state;
        fps_units_sov_yuri::fps_step_all_boris_airstrike_ranges(self, rules, effects);
        let Some(pilot) = self.fps_controlled_entity else {
            return;
        };
        let Some((type_upper, category)) =
            self.substrate.entities.get(pilot).map(|entity| {
                (
                    self.interner.resolve(entity.type_ref()).to_ascii_uppercase(),
                    entity.category(),
                )
            })
        else {
            return;
        };
        let moving = self
            .fps_direct_move
            .is_some_and(|(vx, vz, _)| vx * vx + vz * vz > 1e-6);
        let firing = self.fps_firing_held;
        if type_upper == "MGTK" {
            fps_units_allied::fps_step_mirage_disguise(
                self, pilot, moving, firing, rules,
            );
        }
        if category == EntityCategory::Unit && moving {
            let _ = fps_units_allied::fps_step_vehicle_crush(
                self,
                pilot,
                rules,
                overlay_registry,
                effects,
            );
        }
        // Gattling decay only when the trigger is released and no shot is
        // pending; the existing spin-up stays in the fire path.
        if type_upper == "GATT" && !firing && self.fps_fire_cooldown_ticks == 0 {
            let _ = fps_units_sov_yuri::fps_gattling_spin_down(self, pilot, rules, effects);
        }
        let force_fire = self.fps_force_fire_held;
        // Take the mode state out so the borrow checker sees the world and its
        // Soviet/Yuri FPS state as disjoint owners.
        let mut state = std::mem::take(&mut self.fps_sov_yuri_state);
        let _ = fps_units_sov_yuri::fps_step_mastermind_overload(
            self,
            &mut state,
            pilot,
            rules,
            overlay_registry,
            effects,
        );
        if type_upper == "DISK" {
            let _ = fps_units_sov_yuri::fps_step_floating_disc_hover(
                self,
                &mut state,
                pilot,
                force_fire,
                rules,
                overlay_registry,
                effects,
            );
        }
        self.fps_sov_yuri_state = state;
        if !self.fps_firing_held {
            self.step_fps_open_topped_auto_fire(pilot, rules);
        }
        if category == EntityCategory::Unit
            && let Some((is_landing, is_deploying, is_deployed, fly_h)) = self
                .substrate
                .entities
                .get(pilot)
                .filter(|e| e.landing_for_deploy() || e.unit_deploying())
                .map(|e| {
                    (
                        e.landing_for_deploy(),
                        e.unit_deploying(),
                        e.is_fully_deployed(),
                        crate::sim::movement::air_movement::current_fly_height(
                            e,
                            self.resolved_terrain.as_ref(),
                        ),
                    )
                })
        {
            if is_landing && fly_h <= 16 {
                if let Some(e) = self.substrate.entities.get_mut(pilot) {
                    e.clear_landing_for_deploy();
                }
                let _ = self.update_unit_simple_deploy(pilot, true, rules, effects);
            } else if is_deploying {
                let _ = self.update_unit_simple_deploy(pilot, !is_deployed, rules, effects);
            }
        }
        if matches!(
            type_upper.as_str(),
            "V3" | "DRED" | "DREAD" | "BSUB" | "CARRIER" | "DEST"
        ) && self
            .substrate
            .entities
            .get(pilot)
            .is_some_and(|e| e.spawn_manager.is_some())
        {
            crate::sim::spawn_manager::spawn_manager_ai(
                self,
                rules,
                pilot,
                overlay_registry,
                effects,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_fps_crash_damage(
        &mut self,
        target_eid: u64,
        dmg_amount: i32,
        caster_id: u64,
        shooter_house: Option<InternedId>,
        wh_id: InternedId,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        let event = crate::sim::combat::EntityDamageEvent::area(
            target_eid,
            dmg_amount,
            0,
            caster_id,
            shooter_house,
            wh_id,
        );
        let mut run =
            crate::sim::combat::world_receiver::ReceiverRun::default().with_effects(effects);
        let (death, pings, _dmg) = crate::sim::combat::world_receiver::commit_receiver(
            self,
            &mut run,
            crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
            rules,
            overlay_registry,
        );
        let navigation = run.finish();
        let _ = self.absorb_noncombat_damage_effects(
            rules,
            overlay_registry,
            death,
            pings,
            navigation,
            effects,
        );
    }

    /// Advance active FPS 3D projectiles, resolve exact ray-segment collisions against units,
    /// structures, and terrain, and apply authentic warhead/armor damage on impact.
    pub(super) fn step_fps_bullets(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        if let Some(fire_uid) = self.fps_pending_infantry_fire.take()
            && let Some(ent) = self.substrate.entities.get(fire_uid)
            && ent.category() == EntityCategory::Infantry
            && ent.lifecycle.object_alive()
            && !ent.lifecycle.in_limbo()
        {
            let cur_d = ent.mission_leaf.as_infantry().map_or(0, |s| s.doing());
            let is_airborne = (ent
                .locomotor
                .as_ref()
                .is_some_and(|l| l.jumpjet_runtime().is_some())
                || rules
                    .object(self.interner.resolve(ent.type_ref()))
                    .is_some_and(|o| o.jumpjet))
                && !self.fps_air_landed;
            if is_airborne {
                let _ = self.infantry_do_action(
                    fire_uid,
                    crate::sim::movement::infantry_action::DO_FIRE_FLY,
                    false,
                    rules,
                    effects,
                );
            } else if ent.is_fully_deployed() || matches!(cur_d, 28 | 30) {
                let _ = self.infantry_do_action(fire_uid, 29, false, rules, effects);
            } else if !matches!(cur_d, 27 | 29 | 31) {
                let _ = self.infantry_do_action(fire_uid, 4, false, rules, effects);
            }
        }
        if let Some(fps_id) = self.fps_controlled_entity
            && let Some(ent) = self.substrate.entities.get(fps_id)
            && ent.category() == EntityCategory::Infantry
        {
            let cur_doing = ent.mission_leaf.as_infantry().map_or(0, |s| s.doing());
            let fire_fly = crate::sim::movement::infantry_action::DO_FIRE_FLY;
            let is_jumpjet = ent
                .locomotor
                .as_ref()
                .is_some_and(|l| l.jumpjet_runtime().is_some())
                || rules
                    .object(self.interner.resolve(ent.type_ref()))
                    .is_some_and(|o| o.jumpjet);
            let deployed_pose = ent.is_fully_deployed() || matches!(cur_doing, 27..=31);
            if !deployed_pose {
                let moving = self
                    .fps_direct_move
                    .is_some_and(|(vx, vz, _)| vx * vx + vz * vz > 1e-6);
                if is_jumpjet && !self.fps_air_landed {
                    if moving && cur_doing != 24 && cur_doing != fire_fly {
                        let _ = self.infantry_do_action(fps_id, 24, false, rules, effects);
                    } else if !moving && cur_doing != 23 && cur_doing != fire_fly {
                        let _ = self.infantry_do_action(fps_id, 23, false, rules, effects);
                    }
                } else if moving && cur_doing != 3 && cur_doing != 4 {
                    let _ = self.infantry_do_action(fps_id, 3, false, rules, effects);
                } else if !moving && cur_doing == 3 {
                    let _ = self.infantry_do_action(fps_id, 0, false, rules, effects);
                }
            }
        }
        self.fps_fire_cooldown_ticks = self.fps_fire_cooldown_ticks.saturating_sub(1);
        self.fps_passenger_cooldowns.retain(|_, cd| {
            *cd = cd.saturating_sub(1);
            *cd > 0
        });
        if self.fps_firing_held
            && let Some((tid, orig, d, aim_hint)) = self.fps_open_topped_last_aim
            && self.fps_controlled_entity == Some(tid)
        {
            let _ = self.spawn_open_topped_ready_passengers(
                tid,
                orig,
                d,
                aim_hint,
                self.fps_force_fire_held,
                rules,
            );
        }
        self.fps_magnet_cooldown = self.fps_magnet_cooldown.saturating_sub(1);
        self.step_fps_deployed_infantry(rules, overlay_registry, effects);
        self.step_fps_magnetron(rules, overlay_registry, effects);
        self.step_fps_magnet_falling(rules, overlay_registry, effects);
        self.step_fps_special_unit_steps(rules, overlay_registry, effects);
        if self.fps_bullets.is_empty() {
            return;
        }

        fn ray_seg_aabb_t(orig: [f32; 3], delta: [f32; 3], bmin: [f32; 3], bmax: [f32; 3]) -> Option<f32> {
            let mut tmin = 0.0_f32;
            let mut tmax = 1.0_f32;
            for i in 0..3 {
                if delta[i].abs() < 1e-6 {
                    if orig[i] < bmin[i] || orig[i] > bmax[i] {
                        return None;
                    }
                } else {
                    let inv = 1.0 / delta[i];
                    let mut t1 = (bmin[i] - orig[i]) * inv;
                    let mut t2 = (bmax[i] - orig[i]) * inv;
                    if t1 > t2 {
                        std::mem::swap(&mut t1, &mut t2);
                    }
                    tmin = tmin.max(t1);
                    tmax = tmax.min(t2);
                    if tmin > tmax {
                        return None;
                    }
                }
            }
            Some(tmin)
        }

        /// Rotate `vel` toward `target` by at most `turn_rad` this tick,
        /// holding `speed` constant. Missiles keep their cruise speed while
        /// their heading chases the target.
        fn steer_toward(
            vel: &mut [f32; 3],
            pos: [f32; 3],
            target: [f32; 3],
            turn_rad: f32,
            speed: f32,
        ) {
            let (dx, dy, dz) = (
                target[0] - pos[0],
                target[1] - pos[1],
                target[2] - pos[2],
            );
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            if dist < 1e-4 {
                return;
            }
            let desired = [dx / dist, dy / dist, dz / dist];
            let cur_len = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
            if cur_len < 1e-4 {
                *vel = [desired[0] * speed, desired[1] * speed, desired[2] * speed];
                return;
            }
            let current = [vel[0] / cur_len, vel[1] / cur_len, vel[2] / cur_len];
            let dot =
                (current[0] * desired[0] + current[1] * desired[1] + current[2] * desired[2])
                    .clamp(-1.0, 1.0);
            let angle = dot.acos();
            let dir = if angle <= 1e-4 {
                desired
            } else {
                let t = (turn_rad / angle).clamp(0.0, 1.0);
                let mix = [
                    current[0] * (1.0 - t) + desired[0] * t,
                    current[1] * (1.0 - t) + desired[1] * t,
                    current[2] * (1.0 - t) + desired[2] * t,
                ];
                let mix_len = (mix[0] * mix[0] + mix[1] * mix[1] + mix[2] * mix[2]).sqrt();
                if mix_len < 1e-4 {
                    desired
                } else {
                    [mix[0] / mix_len, mix[1] / mix_len, mix[2] / mix_len]
                }
            };
            *vel = [dir[0] * speed, dir[1] * speed, dir[2] * speed];
        }

        let bullets = std::mem::take(&mut self.fps_bullets);
        let mut surviving = Vec::with_capacity(bullets.len());

        for mut b in bullets {
            // Guided flight: resolve the live target, fly the launch flare
            // for `climb_ticks`, then steer the velocity toward it. The
            // proximity fuse (flak) detonates when the step ends near it.
            b.age_ticks = b.age_ticks.saturating_add(1);
            let mut tracked_target: Option<[f32; 3]> = None;
            let mut airburst = false;
            if b.homing_turn_rad > 0.0 || b.proximity_fuse > 0.0 {
                let live_target = b.target_id.and_then(|tid| {
                    self.substrate.entities.get(tid).and_then(|ent| {
                        if !ent.lifecycle.object_alive()
                            || ent.lifecycle.in_limbo()
                            || ent.health.current() <= 0
                        {
                            return None;
                        }
                        let xy = crate::sim::movement::ground_pose::position_world_xy(
                            &ent.position,
                        );
                        let z_lep = ent.position.exact_z_leptons().unwrap_or_else(|| {
                            i32::from(ent.position.z() as i8)
                                * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                        });
                        let y = (z_lep as f32
                            / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                            * crate::map::terrain::ELEVATION_TO_WORLD
                            + 0.45;
                        Some([xy[0] as f32 / 256.0, y, xy[1] as f32 / 256.0])
                    })
                });
                if b.target_id.is_some() && live_target.is_none() {
                    // Keep steering at the last known point after a kill.
                    b.target_id = None;
                }
                tracked_target = live_target.or(b.target_pos);
                if b.homing_turn_rad > 0.0
                    && let Some(target) = tracked_target
                    && b.age_ticks > b.climb_ticks
                {
                    let to_t = [
                        target[0] - b.pos[0],
                        target[1] - b.pos[1],
                        target[2] - b.pos[2],
                    ];
                    let ahead = to_t[0] * b.vel[0] + to_t[1] * b.vel[1] + to_t[2] * b.vel[2];
                    if b.target_id.is_some() || ahead > 0.0 {
                        let speed = if b.cruise_speed > 0.0 {
                            b.cruise_speed
                        } else {
                            (b.vel[0] * b.vel[0]
                                + b.vel[1] * b.vel[1]
                                + b.vel[2] * b.vel[2])
                            .sqrt()
                            .max(0.5)
                        };
                        steer_toward(&mut b.vel, b.pos, target, b.homing_turn_rad, speed);
                        b.cruise_speed = speed;
                    }
                }
            }
            let p0 = b.pos;
            let mut delta = b.vel;
            let mut p1 = [p0[0] + delta[0], p0[1] + delta[1], p0[2] + delta[2]];
            let mut reached_max_range = false;
            if b.max_range_sq.is_finite() {
                let q = [
                    p0[0] - b.start_pos[0],
                    p0[1] - b.start_pos[1],
                    p0[2] - b.start_pos[2],
                ];
                let q_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2];
                if q_sq >= b.max_range_sq {
                    continue;
                }
                let p1_q = [
                    p1[0] - b.start_pos[0],
                    p1[1] - b.start_pos[1],
                    p1[2] - b.start_pos[2],
                ];
                let p1_sq = p1_q[0] * p1_q[0] + p1_q[1] * p1_q[1] + p1_q[2] * p1_q[2];
                if p1_sq >= b.max_range_sq {
                    let a = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
                    if a > 1e-8 {
                        let half_b = q[0] * delta[0] + q[1] * delta[1] + q[2] * delta[2];
                        let c = q_sq - b.max_range_sq;
                        let disc = (half_b * half_b - a * c).max(0.0);
                        let t_edge = ((-half_b + disc.sqrt()) / a).clamp(0.0, 1.0);
                        delta = [delta[0] * t_edge, delta[1] * t_edge, delta[2] * t_edge];
                        p1 = [p0[0] + delta[0], p0[1] + delta[1], p0[2] + delta[2]];
                    }
                    reached_max_range = true;
                }
            }

            // Flak proximity fuse: burst when this tick's step ends near the
            // tracked target, even if the shell only grazes past its AABB.
            if b.proximity_fuse > 0.0
                && let Some(target) = tracked_target
            {
                let dx = p1[0] - target[0];
                let dy = p1[1] - target[1];
                let dz = p1[2] - target[2];
                airburst = dx * dx + dy * dy + dz * dz
                    <= b.proximity_fuse * b.proximity_fuse;
            }

            // 1. Earliest terrain or wall-overlay intersection along p0 -> p1 using exact world elevation scale.
            let mut best_t = 1.0001_f32;
            let mut hit_terrain = false;
            let mut hit_wall_cell: Option<(u16, u16)> = None;
            let mut hit_tree_cell: Option<(u16, u16)> = None;
            let delta_len =
                (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
            if let Some(terrain) = self.resolved_terrain.as_ref() {
                let elev_scale = crate::map::terrain::ELEVATION_TO_WORLD;
                let steps = (delta_len * 3.0).ceil().clamp(16.0, 96.0) as usize;
                for s in 1..=steps {
                    let t = s as f32 / steps as f32;
                    let dist = delta_len * t;
                    let px = p0[0] + delta[0] * t;
                    let py = p0[1] + delta[1] * t;
                    let pz = p0[2] + delta[2] * t;
                    if px < 0.0 || pz < 0.0 {
                        continue;
                    }
                    let dist_from_start_sq = (px - b.start_pos[0]).powi(2)
                        + (py - b.start_pos[1]).powi(2)
                        + (pz - b.start_pos[2]).powi(2);
                    // Rockets & explosive shells clear the launcher/muzzle before colliding with terrain/walls.
                    if (b.is_explosive || b.vel[1] > 0.05) && dist_from_start_sq < 0.90 * 0.90 {
                        continue;
                    }
                    let rx = px.floor() as u16;
                    let ry = pz.floor() as u16;
                    if let Some(cell) = terrain.cell(rx, ry) {
                        let ground_y = f32::from(cell.level as i8) * elev_scale;
                        let has_wall = self
                            .overlay_grid
                            .as_ref()
                            .zip(overlay_registry)
                            .is_some_and(|(g, reg)| {
                                g.cell(rx, ry)
                                    .overlay_id
                                    .and_then(|oid| reg.flags(oid))
                                    .is_some_and(|f| f.wall)
                            });
                        if has_wall && dist >= 0.08 && py <= ground_y + 0.95 {
                            best_t = t;
                            hit_terrain = true;
                            hit_wall_cell = Some((rx, ry));
                            break;
                        }
                        // Tree foliage canopies let shots pass cleanly; only the narrow solid
                        // central trunk (or Ore Drill column) blocks gunfire and tank shells.
                        let has_terrain_obj = self.terrain_objects.id_at((rx, ry)).is_some_and(|tid| {
                            self.terrain_objects.get(tid).is_some_and(|o| o.is_live())
                        });
                        if has_terrain_obj && dist >= 0.08 {
                            let is_ore_drill =
                                self.terrain_objects.spawning_cells().contains(&(rx, ry));
                            let cx = f32::from(rx) + 0.5;
                            let cz = f32::from(ry) + 0.5;
                            let dx = px - cx;
                            let dz = pz - cz;
                            let (trunk_r, trunk_h) = if is_ore_drill {
                                (0.24_f32, 1.05_f32)
                            } else {
                                (0.14_f32, 0.72_f32)
                            };
                            if dx * dx + dz * dz <= trunk_r * trunk_r && py <= ground_y + trunk_h {
                                best_t = t;
                                hit_terrain = true;
                                hit_wall_cell = None;
                                hit_tree_cell = (!is_ore_drill).then_some((rx, ry));
                                break;
                            }
                        }
                        if b.projectile_name == "TORP"
                            && dist >= 0.35
                            && cell.land_type != crate::rules::terrain_rules::LandType::Water as u8
                        {
                            best_t = t;
                            hit_terrain = true;
                            hit_wall_cell = None;
                            break;
                        }
                        // Melee bites/pounces start at the body and must reach a
                        // soldier/dog under the crosshair, so the terrain floor
                        // never intercepts them first.
                        if b.melee_kind.is_none()
                            && dist >= 0.35
                            && py <= ground_y + 0.04
                        {
                            best_t = t;
                            hit_terrain = true;
                            hit_wall_cell = None;
                            break;
                        }
                    }
                }
            }

            let effective_shooter_owner = b.logical_shooter_owner;

            // 2. Earliest entity intersection (structures of any house, or non-friendly mobile entities)
            let mut hit_entity_id: Option<u64> = None;
            let terrain_ref = self.resolved_terrain.as_ref();
            let shooter_host_id = self.fps_embarked_host(b.shooter_id).map(|(h, _)| h);
            for ent in self.substrate.entities.values() {
                let eid = ent.stable_id();
                if eid == b.shooter_id || shooter_host_id == Some(eid) {
                    continue;
                }
                if !ent.lifecycle.object_alive() || ent.lifecycle.in_limbo() || ent.health.current() <= 0 {
                    continue;
                }
                let cat = ent.category();
                let is_ally = ent.owner() == effective_shooter_owner
                    || self
                        .house_alliances
                        .is_allied(&self.interner, effective_shooter_owner, ent.owner());
                if b.is_repair {
                    if !is_ally {
                        continue;
                    }
                } else if is_ally && !b.force_fire {
                    // Default: no friendly damage. A bullet passes safely past
                    // teammates and their structures unless Ctrl force-fires.
                    continue;
                }
                let raw_name = self.interner.resolve(ent.type_ref());
                let obj = rules.object(raw_name);
                let (fw, fh) = if cat == EntityCategory::Structure {
                    obj.map_or((1, 1), |o| o.foundation.dimensions())
                } else {
                    (0, 0)
                };
                let cx = if fw > 0 {
                    f32::from(ent.position.rx()) + f32::from(fw) * 0.5
                } else {
                    f32::from(ent.position.rx()) + ent.position.sub_x().to_num::<f32>() / 256.0
                };
                let cz = if fh > 0 {
                    f32::from(ent.position.ry()) + f32::from(fh) * 0.5
                } else {
                    f32::from(ent.position.ry()) + ent.position.sub_y().to_num::<f32>() / 256.0
                };
                let elev_scale = crate::map::terrain::ELEVATION_TO_WORLD;
                let ground_y = terrain_ref
                    .and_then(|t| t.cell(cx.max(0.0) as u16, cz.max(0.0) as u16))
                    .map_or(0.0_f32, |c| f32::from(c.level as i8) * elev_scale);
                let z_lep = ent.position.exact_z_leptons().unwrap_or_else(|| {
                    i32::from(ent.position.z() as i8) * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS
                });
                let base_y = ((z_lep as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                    * elev_scale)
                    .max(ground_y);
                let (bmin, bmax) = if let Some(&(off_min, off_max)) =
                    self.fps_entity_local_bounds.get(&eid)
                {
                    (
                        [cx + off_min[0], base_y + off_min[1], cz + off_min[2]],
                        [cx + off_max[0], base_y + off_max[1], cz + off_max[2]],
                    )
                } else {
                    let (hx, h, hz) = match cat {
                        EntityCategory::Structure => {
                            let art_h = rules
                                .art()
                                .get(raw_name)
                                .map_or(0.0_f32, |a| a.height as f32 * 0.42);
                            (
                                (f32::from(fw.max(1)) * 0.48).max(0.45),
                                art_h.max((f32::from(fw.max(fh).max(1)) * 0.62).clamp(0.85, 3.2)),
                                (f32::from(fh.max(1)) * 0.48).max(0.45),
                            )
                        }
                        EntityCategory::Infantry => (0.34, 0.92, 0.34),
                        EntityCategory::Aircraft => (0.72, 0.78, 0.72),
                        EntityCategory::Unit => (0.64, 0.95, 0.64),
                    };
                    // An airborne Jumpjet trooper (ROCK/JJET/JUMPJET) without
                    // cached 3D render bounds hovers at `base_y`, where a tall
                    // ground-standing infantry box sits above its head. Center
                    // the fallback hitbox vertically on `base_y` instead.
                    let is_flying_infantry = cat == EntityCategory::Infantry
                        && base_y > ground_y + 0.08
                        && (ent.locomotor.as_ref().is_some_and(|l| {
                            l.jumpjet_runtime().is_some()
                                || matches!(
                                    l.active_kind(),
                                    crate::rules::locomotor_type::LocomotorKind::Jumpjet
                                )
                        }) || obj.is_some_and(|o| o.jumpjet)
                            || matches!(
                                raw_name.to_ascii_uppercase().as_str(),
                                "ROCK" | "JJET" | "JUMPJET"
                            ));
                    if is_flying_infantry {
                        (
                            [cx - hx, base_y - 0.44, cz - hz],
                            [cx + hx, base_y + 0.44, cz + hz],
                        )
                    } else {
                        ([cx - hx, base_y - 0.06, cz - hz], [cx + hx, base_y + h, cz + hz])
                    }
                };
                if let Some(t) = ray_seg_aabb_t(p0, delta, bmin, bmax)
                    && t < best_t
                {
                    best_t = t;
                    hit_entity_id = Some(eid);
                    hit_terrain = false;
                    hit_wall_cell = None;
                    hit_tree_cell = None;
                }
            }

            // The flak fuse wins only when nothing solid was struck first:
            // detonate at the shell's current point against the locked entity
            // (or the air target point).
            if airburst && best_t > 1.0 {
                best_t = 0.0;
                hit_terrain = false;
                hit_wall_cell = None;
                hit_tree_cell = None;
                hit_entity_id = b.target_id.filter(|&tid| tid != b.shooter_id);
                if hit_entity_id.is_none() {
                    hit_terrain = true;
                }
            }

            if hit_entity_id.is_some() || hit_terrain {
                let t_clamped = best_t.clamp(0.0, 1.0);
                let hit_pos = [
                    p0[0] + delta[0] * t_clamped,
                    p0[1] + delta[1] * t_clamped,
                    p0[2] + delta[2] * t_clamped,
                ];
                let mut damage_dealt = 0_i32;
                let mut killed = false;
                let mut hit_enemy = false;

                let mut hit_target_value = 0_i32;
                let mut hit_target_kind = 0_u8;

                if let Some(tid) = hit_entity_id {
                    (hit_target_value, hit_target_kind) = self.fps_target_meta(tid, rules);
                    let (before_hp, target_owner, target_cat) = self
                        .substrate
                        .entities
                        .get(tid)
                        .map_or((0, InternedId::default(), EntityCategory::Unit), |e| {
                            (e.health.current(), e.owner(), e.category())
                        });
                    let is_ally = target_owner == effective_shooter_owner
                        || self
                            .house_alliances
                            .is_allied(&self.interner, effective_shooter_owner, target_owner);
                    hit_enemy = !is_ally;
                    let wh = rules.warhead(&b.warhead_name);
                    let is_temporal = wh.is_some_and(|w| w.temporal);
                    let is_ivan_bomb = wh.is_some_and(|w| w.ivan_bomb);
                    if b.is_repair && is_ally {
                        let event = crate::sim::combat::EntityDamageEvent::area(
                            tid,
                            -b.damage.abs(),
                            0,
                            b.shooter_id,
                            b.shooter_house,
                            b.warhead_id,
                        );
                        let mut run = crate::sim::combat::world_receiver::ReceiverRun::default()
                            .with_effects(effects);
                        let (death, pings, _dmg) =
                            crate::sim::combat::world_receiver::commit_receiver(
                                self,
                                &mut run,
                                crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
                                rules,
                                overlay_registry,
                            );
                        let navigation = run.finish();
                        let _ = self.absorb_noncombat_damage_effects(
                            rules,
                            overlay_registry,
                            death,
                            pings,
                            navigation,
                            effects,
                        );
                        let after_hp = self
                            .substrate
                            .entities
                            .get(tid)
                            .map_or(before_hp, |e| e.health.current());
                        damage_dealt = (after_hp - before_hp).max(0);
                    } else if hit_enemy || b.force_fire || is_ivan_bomb {
                        // Stream B: MindControl / IvanBomb / Parasite / Temporal
                        // warheads are inert on the ordinary damage arm. The
                        // shared detonation adapter claims those impacts; the
                        // already-warping Temporal case keeps advancing the
                        // existing link instead of restarting the warp.
                        let already_warping = hit_enemy
                            && is_temporal
                            && self
                                .substrate
                                .entities
                                .get(b.shooter_id)
                                .is_some_and(|e| e.temporal.warp_target() == Some(tid));
                        if already_warping {
                            if let Some(link) = self.substrate.temporal_link_mut(b.shooter_id) {
                                link.warp_remaining =
                                    link.warp_remaining.saturating_sub(b.damage.max(30));
                            }
                            damage_dealt = b.damage.max(30);
                            killed = self
                                .substrate
                                .entities
                                .get(tid)
                                .is_none_or(|e| !e.lifecycle.object_alive());
                        } else if !b.is_dog_bite
                            && self.fps_apply_special_hit(
                                b.shooter_id,
                                Some(tid),
                                &b.warhead_name,
                                b.damage,
                                None,
                                hit_pos,
                                b.force_fire,
                                rules,
                                overlay_registry,
                                effects,
                            )
                        {
                            damage_dealt = b.damage.max(1);
                            killed = self
                                .substrate
                                .entities
                                .get(tid)
                                .is_none_or(|e| !e.lifecycle.object_alive());
                        } else if hit_enemy || b.force_fire {
                            // Stream A melee shapes: a dog's retail bite is
                            // lethal only to infantry (0 otherwise), replacing
                            // the old unconditional 4; the Brute and Terror
                            // Drone keep their weapon damage with the FPS floor.
                            let applied_dmg = b.melee_kind.map_or(b.damage, |kind| {
                                fps_specials_a::fps_melee_hit_damage(kind, target_cat, b.damage)
                            });
                            let event = crate::sim::combat::EntityDamageEvent::area(
                                tid,
                                applied_dmg,
                                0,
                                b.shooter_id,
                                b.shooter_house,
                                b.warhead_id,
                            );
                            let mut run =
                                crate::sim::combat::world_receiver::ReceiverRun::default()
                                    .with_effects(effects);
                            let (death, pings, _dmg) =
                                crate::sim::combat::world_receiver::commit_receiver(
                                    self,
                                    &mut run,
                                    crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(
                                        event,
                                    ),
                                    rules,
                                    overlay_registry,
                                );
                            let navigation = run.finish();
                            let _ = self.absorb_noncombat_damage_effects(
                                rules,
                                overlay_registry,
                                death,
                                pings,
                                navigation,
                                effects,
                            );
                            let (after_hp, after_alive) = self
                                .substrate
                                .entities
                                .get(tid)
                                .map_or((0, false), |e| {
                                    (
                                        e.health.current(),
                                        e.lifecycle.object_alive() && e.health.current() > 0,
                                    )
                                });
                            killed = before_hp > 0 && !after_alive;
                            damage_dealt = if killed {
                                (before_hp - after_hp).max(before_hp).max(1)
                            } else {
                                (before_hp - after_hp).max(0)
                            };
                        }
                    }
                    // A VIRUS kill leaves a timed poison cloud at the corpse.
                    if killed
                        && target_cat == EntityCategory::Infantry
                        && b.shooter_id != 0
                    {
                        let mut sov_state =
                            std::mem::take(&mut self.fps_sov_yuri_state);
                        let _ = fps_units_sov_yuri::fps_virus_on_kill_spawn_cloud(
                            self,
                            &mut sov_state,
                            b.shooter_id,
                            tid,
                            b.force_fire,
                            rules,
                        );
                        self.fps_sov_yuri_state = sov_state;
                    }
                }

                // Trigger authentic area/splash damage for explosive shells, rockets, or ground hits
                let near_self_ground = hit_entity_id.is_none()
                    && self.fps_controlled_entity == Some(b.shooter_id)
                    && self.substrate.entities.get(b.shooter_id).is_some_and(|e| {
                        let xy = crate::sim::movement::ground_pose::position_world_xy(&e.position);
                        let dx = (xy[0] as f32 / 256.0) - hit_pos[0];
                        let dz = (xy[1] as f32 / 256.0) - hit_pos[2];
                        let r = b.cell_spread + 1.15;
                        dx * dx + dz * dz <= r * r
                    });
                if !b.is_dog_bite
                    && !b.is_repair
                    && !near_self_ground
                    && (b.cell_spread > 0.0 || hit_entity_id.is_none())
                    && let Some(warhead) = rules.warhead(&b.warhead_name)
                    && (b.cell_spread > 0.0 || warhead.cell_spread_f64 > 0.0)
                {
                    let splash_r = (b.cell_spread.max(warhead.cell_spread_f64 as f32) + 2.5).max(2.5);
                    let splash_r_sq = splash_r * splash_r;
                    let pre_splash: Vec<(u64, i32, [f32; 3])> = self
                        .substrate
                        .entities
                        .values()
                        .filter_map(|e| {
                            let eid = e.stable_id();
                            if eid == b.shooter_id || Some(eid) == hit_entity_id {
                                return None;
                            }
                            if !e.lifecycle.object_alive() || e.lifecycle.in_limbo() || e.health.current() <= 0 {
                                return None;
                            }
                            let is_ally = e.owner() == effective_shooter_owner
                                || self.house_alliances.is_allied(&self.interner, effective_shooter_owner, e.owner());
                            if is_ally && !b.force_fire {
                                return None;
                            }
                            let (ex, ez) = if e.category() == EntityCategory::Structure {
                                let raw_name = self.interner.resolve(e.type_ref());
                                let (fw, fh) = rules
                                    .object(raw_name)
                                    .map_or((1, 1), |o| o.foundation.dimensions());
                                (
                                    f32::from(e.position.rx()) + f32::from(fw.max(1)) * 0.5,
                                    f32::from(e.position.ry()) + f32::from(fh.max(1)) * 0.5,
                                )
                            } else {
                                let xy = crate::sim::movement::ground_pose::position_world_xy(&e.position);
                                (xy[0] as f32 / 256.0, xy[1] as f32 / 256.0)
                            };
                            let dx = ex - hit_pos[0];
                            let dz = ez - hit_pos[2];
                            if dx * dx + dz * dz <= splash_r_sq {
                                let ey = self
                                    .resolved_terrain
                                    .as_ref()
                                    .and_then(|t| t.cell(e.position.rx(), e.position.ry()))
                                    .map_or(hit_pos[1], |c| {
                                        f32::from(c.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD
                                    })
                                    + 0.45;
                                Some((eid, e.health.current(), [ex, ey, ez]))
                            } else {
                                None
                            }
                        })
                        .collect();
                    let z_lep = ((hit_pos[1] / crate::map::terrain::ELEVATION_TO_WORLD)
                        * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                        .round() as i32;
                    let impact = ProjectileCoord::new(
                        (hit_pos[0] * 256.0).round() as i32,
                        (hit_pos[2] * 256.0).round() as i32,
                        z_lep,
                    );
                    let exclude_owner = (!b.force_fire).then_some(effective_shooter_owner);
                    let _ = crate::sim::combat::world_receiver::apply_area_damage_excluding_allies_of(
                        self,
                        rules,
                        overlay_registry,
                        impact,
                        b.damage,
                        warhead,
                        true,
                        (b.shooter_id, b.shooter_house, b.warhead_id),
                        exclude_owner,
                        effects,
                    );
                    for (eid, before_hp, epos) in pre_splash {
                        let (after_hp, after_alive) = self
                            .substrate
                            .entities
                            .get(eid)
                            .map_or((0, false), |e| {
                                (e.health.current(), e.lifecycle.object_alive() && e.health.current() > 0)
                            });
                        let sdmg = (before_hp - after_hp).max(0);
                        let skilled = before_hp > 0 && !after_alive;
                        if sdmg > 0 || skilled {
                            let (s_val, s_kind) = self.fps_target_meta(eid, rules);
                            self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                            self.fps_impact_events.push(FpsImpactEvent {
                                seq: self.fps_impact_seq,
                                start_pos: b.start_pos,
                                hit_pos: epos,
                                target_id: Some(eid),
                                target_value: s_val,
                                target_kind: s_kind,
                                hit_enemy: true,
                                killed: skilled,
                                damage_dealt: sdmg.max(1),
                                color: b.color,
                                is_beam: false,
                                is_electric: false,
                                is_explosive: true,
                            });
                        }
                    }
                }

                // Authentic RA2 tree trunk damage: strictly governed by `Warhead.Wood=yes`
                // (`TerrainClass::ReceiveDamage @ 0x0071B920`). Rockets/shells with `Wood=yes`
                // (e.g. deployed GGI missiles, tank cannons) damage trees; `Wood=no` warheads
                // (e.g. Prism Tank, Mirage Tank, rifles) cannot damage trees.
                if let Some((tx, ty)) = hit_tree_cell
                    && let Some(tree_id) = self.terrain_objects.id_at((tx, ty))
                    && rules.warhead(&b.warhead_name).is_some_and(|wh| wh.wood)
                {
                    let event = crate::sim::combat::TerrainDamageEvent {
                        stable_id: tree_id,
                        rx: tx,
                        ry: ty,
                        damage: b.damage,
                        distance_leptons: 0,
                        warhead_ref: b.warhead_id,
                        near_center_ic_isolation_eligible: true,
                        damage_writeback: None,
                    };
                    let mut run = crate::sim::combat::world_receiver::ReceiverRun::default()
                        .with_effects(effects);
                    let (death, pings, _dmg) = crate::sim::combat::world_receiver::commit_receiver(
                        self,
                        &mut run,
                        crate::sim::combat::combat_aoe::AreaDamageReceiver::Terrain(event),
                        rules,
                        overlay_registry,
                    );
                    let navigation = run.finish();
                    let _ = self.absorb_noncombat_damage_effects(
                        rules,
                        overlay_registry,
                        death,
                        pings,
                        navigation,
                        effects,
                    );
                }

                // Authentic RA2 wall overlay damage: strictly governed by warhead flags
                // (`Wall=yes`, `WallAbsoluteDestroyer=yes`, or `Wood=yes` vs wooden walls).
                if let (Some(grid), Some(registry)) = (self.overlay_grid.as_mut(), overlay_registry)
                    && let Some((wx, wy)) = hit_wall_cell
                    && let Some(overlay_id) = grid.cell(wx, wy).overlay_id
                    && let Some(wall_flags) = registry.flags(overlay_id)
                    && wall_flags.wall
                    && let Some(wh) = rules.warhead(&b.warhead_name)
                    && (wh.wall
                        || wh.wall_absolute_destroyer
                        || (wh.wood && wall_flags.armor_is_wood))
                {
                    let mut host = SimulationWallRuntimeHost {
                        dirty_cells: &mut self.dirty_cells,
                        zone_grid: &mut self.zone_grid,
                        path_grid: &mut self.path_grid,
                        bridge_state: self.bridge_state.as_ref(),
                        playfield_bounds: self.playfield_bounds,
                    };
                    let wall_dmg = if wh.wall_absolute_destroyer { -1 } else { b.damage };
                    let _wall_res = crate::sim::overlay_grid::damage_wall_overlay_with_runtime_host(
                        grid,
                        registry,
                        self.resolved_terrain.as_mut(),
                        crate::sim::overlay_grid::WallPointerTarget::Real(wx, wy),
                        wall_dmg,
                        &mut self.scenario_rng,
                        Some(&mut host),
                    );
                }

                // Emit authentic RA2 2D combat visuals (Lasers, Electric Bolts, & Warhead Detonation Anims)
                let bf = self.session.binary_frame() as i32;
                let from_c = Self::world_xyz_to_proj_coord(b.start_pos);
                let to_c = Self::world_xyz_to_proj_coord(hit_pos);
                let explicit_laser = |rgb: [u8; 3]| crate::sim::combat::laser::LaserColor::Explicit {
                    inner: rgb,
                    outer: [rgb[0] / 2, rgb[1] / 2, rgb[2] / 2],
                    spread: [0, 0, 0],
                };
                if b.is_electric {
                    self.lifecycle_outputs.emit(LifecycleOutput::ElectricBoltCreated(
                        crate::sim::combat::electric_bolt::ElectricBoltBirth {
                            frame: bf,
                            from: from_c,
                            to: to_c,
                            z_adjust: 0,
                            phase: 0,
                            alternate_color: false,
                            colors: [None; 3],
                            owner: Some(crate::sim::combat::electric_bolt::ElectricBoltOwner {
                                unit: b.shooter_id,
                                weapon_index: 0,
                            }),
                        },
                    ));
                } else if b.is_beam {
                    let col_u8 = if b.is_prism {
                        [150_u8, 232, 255]
                    } else {
                        [
                            (b.color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        ]
                    };
                    self.lifecycle_outputs.emit(LifecycleOutput::LaserCreated(
                        crate::sim::combat::laser::LaserBirth {
                            frame: bf,
                            from: from_c,
                            to: to_c,
                            z_adjust: 0,
                            duration: if b.is_prism { 15 } else { 11 },
                            width: if b.is_prism { 4 } else { 3 },
                            supported: b.is_prism,
                            color: explicit_laser(col_u8),
                            fade_start: crate::util::native_x87::NativeF32Bits::ONE,
                            fade_end: crate::util::native_x87::NativeF32Bits::POSITIVE_ZERO,
                        },
                    ));
                } else if !b.is_dog_bite
                    && rules.projectile(&b.projectile_name).is_some_and(|p| p.inviso)
                {
                    self.lifecycle_outputs.emit(LifecycleOutput::LaserCreated(
                        crate::sim::combat::laser::LaserBirth {
                            frame: bf,
                            from: from_c,
                            to: to_c,
                            z_adjust: 0,
                            duration: 2,
                            width: 1,
                            supported: false,
                            color: explicit_laser([255, 225, 130]),
                            fade_start: crate::util::native_x87::NativeF32Bits::ONE,
                            fade_end: crate::util::native_x87::NativeF32Bits::POSITIVE_ZERO,
                        },
                    ));
                }
                if (!b.is_dog_bite || hit_enemy)
                    && let Some(warhead) = rules.warhead(&b.warhead_name)
                {
                    let land = self
                        .resolved_terrain
                        .as_ref()
                        .and_then(|t| {
                            t.cell((hit_pos[0].max(0.0)) as u16, (hit_pos[2].max(0.0)) as u16)
                        })
                        .map_or(0, |c| i32::from(c.land_type));
                    if let Some(fx) = crate::sim::combat::detonation_anim::effect(
                        self,
                        rules,
                        warhead,
                        b.damage,
                        land,
                        to_c,
                        to_c,
                        false,
                    ) {
                        crate::sim::world::damage_consequences::admit_explosion_effect(
                            self,
                            rules,
                            fx,
                        );
                    }
                }

                self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                self.fps_impact_events.push(FpsImpactEvent {
                    seq: self.fps_impact_seq,
                    start_pos: b.start_pos,
                    hit_pos,
                    target_id: hit_entity_id,
                    target_value: hit_target_value,
                    target_kind: hit_target_kind,
                    hit_enemy,
                    killed,
                    damage_dealt,
                    color: b.color,
                    is_beam: b.is_beam,
                    is_electric: b.is_electric,
                    is_explosive: b.is_explosive,
                });

                // Prism Tank (`SREF`) refraction split: branch up to 5 secondary prism beams from impact!
                if b.is_prism && (hit_enemy || hit_entity_id.is_none()) {
                    let mut candidates: Vec<(f32, u64, [f32; 3], i32)> = Vec::new();
                    let terrain_ref = self.resolved_terrain.as_ref();
                    for ent in self.substrate.entities.values() {
                        let eid = ent.stable_id();
                        if eid == b.shooter_id || Some(eid) == hit_entity_id {
                            continue;
                        }
                        if !ent.lifecycle.object_alive() || ent.lifecycle.in_limbo() || ent.health.current() <= 0 {
                            continue;
                        }
                        let owner = ent.owner();
                        if owner == effective_shooter_owner
                            || self.house_alliances.is_allied(&self.interner, effective_shooter_owner, owner)
                        {
                            continue;
                        }
                        if self.houses.get(&owner).is_some_and(|h| h.multiplay_passive()) {
                            continue;
                        }
                        let cx = f32::from(ent.position.rx()) + ent.position.sub_x().to_num::<f32>() / 256.0;
                        let cz = f32::from(ent.position.ry()) + ent.position.sub_y().to_num::<f32>() / 256.0;
                        let gy = terrain_ref
                            .and_then(|t| t.cell(ent.position.rx(), ent.position.ry()))
                            .map_or(0.0_f32, |c| f32::from(c.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD);
                        let cy = gy + 0.55;
                        let dx = cx - hit_pos[0];
                        let dy = cy - hit_pos[1];
                        let dz = cz - hit_pos[2];
                        let d2 = dx * dx + dy * dy + dz * dz;
                        if d2 <= 28.0 {
                            candidates.push((d2, eid, [cx, cy, cz], ent.health.current()));
                        }
                    }
                    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let split_dmg = ((b.damage * 45) / 100).max(20);
                    for (_, tid, tpos, before_hp) in candidates.into_iter().take(5) {
                        let (split_val, split_kind) = self.fps_target_meta(tid, rules);
                        let event = crate::sim::combat::EntityDamageEvent::area(
                            tid,
                            split_dmg,
                            0,
                            b.shooter_id,
                            b.shooter_house,
                            b.warhead_id,
                        );
                        let mut run = crate::sim::combat::world_receiver::ReceiverRun::default()
                            .with_effects(effects);
                        let (death, pings, _dmg) = crate::sim::combat::world_receiver::commit_receiver(
                            self,
                            &mut run,
                            crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
                            rules,
                            overlay_registry,
                        );
                        let navigation = run.finish();
                        let _ = self.absorb_noncombat_damage_effects(
                            rules,
                            overlay_registry,
                            death,
                            pings,
                            navigation,
                            effects,
                        );
                        let (after_hp, after_alive) = self
                            .substrate
                            .entities
                            .get(tid)
                            .map_or((0, false), |e| (e.health.current(), e.lifecycle.object_alive() && e.health.current() > 0));
                        self.lifecycle_outputs.emit(LifecycleOutput::LaserCreated(
                            crate::sim::combat::laser::LaserBirth {
                                frame: bf,
                                from: to_c,
                                to: Self::world_xyz_to_proj_coord(tpos),
                                z_adjust: 0,
                                duration: 13,
                                width: 3,
                                supported: false,
                                color: explicit_laser([175, 235, 255]),
                                fade_start: crate::util::native_x87::NativeF32Bits::ONE,
                                fade_end: crate::util::native_x87::NativeF32Bits::POSITIVE_ZERO,
                            },
                        ));
                        self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                        self.fps_impact_events.push(FpsImpactEvent {
                            seq: self.fps_impact_seq,
                            start_pos: hit_pos,
                            hit_pos: tpos,
                            target_id: Some(tid),
                            target_value: split_val,
                            target_kind: split_kind,
                            hit_enemy: true,
                            killed: before_hp > 0 && !after_alive,
                            damage_dealt: (before_hp - after_hp).max(0),
                            color: [0.42, 0.94, 1.0],
                            is_beam: true,
                            is_electric: false,
                            is_explosive: false,
                        });
                    }
                }
            } else {
                let mut next_pos = p1;
                if b.projectile_name == "TORP"
                    && let Some(terrain) = self.resolved_terrain.as_ref()
                    && let Some(cell) = terrain.cell(
                        next_pos[0].max(0.0) as u16,
                        next_pos[2].max(0.0) as u16,
                    )
                {
                    let wy = f32::from(cell.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD;
                    next_pos[1] = wy + 0.08;
                }
                b.pos = next_pos;
                b.vel[1] -= b.gravity;
                b.ticks_left = b.ticks_left.saturating_sub(1);
                if !reached_max_range && b.ticks_left > 0 {
                    surviving.push(b);
                } else if b.is_beam {
                    let bf = self.session.binary_frame() as i32;
                    let from_c = Self::world_xyz_to_proj_coord(b.start_pos);
                    let to_c = Self::world_xyz_to_proj_coord(p1);
                    if b.is_electric {
                        self.lifecycle_outputs.emit(LifecycleOutput::ElectricBoltCreated(
                            crate::sim::combat::electric_bolt::ElectricBoltBirth {
                                frame: bf,
                                from: from_c,
                                to: to_c,
                                z_adjust: 0,
                                phase: 0,
                                alternate_color: false,
                                colors: [None; 3],
                                owner: Some(crate::sim::combat::electric_bolt::ElectricBoltOwner {
                                    unit: b.shooter_id,
                                    weapon_index: 0,
                                }),
                            },
                        ));
                    } else {
                        let col_u8 = [
                            (b.color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        ];
                        self.lifecycle_outputs.emit(LifecycleOutput::LaserCreated(
                            crate::sim::combat::laser::LaserBirth {
                                frame: bf,
                                from: from_c,
                                to: to_c,
                                z_adjust: 0,
                                duration: if b.is_prism { 15 } else { 11 },
                                width: if b.is_prism { 4 } else { 3 },
                                supported: b.is_prism,
                                color: crate::sim::combat::laser::LaserColor::Explicit {
                                    inner: col_u8,
                                    outer: [col_u8[0] / 2, col_u8[1] / 2, col_u8[2] / 2],
                                    spread: [0, 0, 0],
                                },
                                fade_start: crate::util::native_x87::NativeF32Bits::ONE,
                                fade_end: crate::util::native_x87::NativeF32Bits::POSITIVE_ZERO,
                            },
                        ));
                    }
                    self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                    self.fps_impact_events.push(FpsImpactEvent {
                        seq: self.fps_impact_seq,
                        start_pos: b.start_pos,
                        hit_pos: p1,
                        target_id: None,
                        target_value: 0,
                        target_kind: 0,
                        hit_enemy: false,
                        killed: false,
                        damage_dealt: 0,
                        color: b.color,
                        is_beam: true,
                        is_electric: b.is_electric,
                        is_explosive: b.is_explosive,
                    });
                }
            }
        }
        if self.fps_impact_events.len() > 96 {
            let excess = self.fps_impact_events.len() - 96;
            self.fps_impact_events.drain(0..excess);
        }
        self.fps_bullets = surviving;
    }

    /// Resolve an entity's type to its `ObjectType` through the interner's
    /// bound handles (`StringInterner::object_type`): two array indexes, no
    /// hashing, and the name path wherever the handles do not apply.
    #[inline]
    pub fn object_type<'r>(
        &self,
        type_ref: InternedId,
        rules: &'r RuleSet,
    ) -> Option<&'r ObjectType> {
        self.interner.object_type(type_ref, rules)
    }

    /// Create a new empty simulation with an explicit deterministic seed.
    /// Test/dev entry — u64 seeds wider than 32 bits keep their full value in
    /// `session.seed` (pinned harness baselines depend on it) even though the
    /// stream seeder consumes only 32 bits. Its frames hash their state for
    /// the TickResult only once [`Self::hash_state_every`] asks, or when they
    /// end the match: hashing the whole world after every frame is most of an
    /// unoptimized frame's time.
    pub fn with_seed(seed: u64) -> Self {
        Self::synthetic(
            seed,
            &crate::sim::scenario_session::ScenarioDescriptor::default(),
        )
    }

    /// [`Self::with_seed`] over a supplied descriptor, for dev tooling that
    /// needs launch fields such as the map extent without loading a map.
    pub fn synthetic(seed: u64, desc: &crate::sim::scenario_session::ScenarioDescriptor) -> Self {
        let mut session = ScenarioSession::from_descriptor(desc);
        session.record_random_seed(seed);
        let mut simulation = Self::construct(session);
        simulation.native_unique_ids =
            Some(crate::sim::native_identity::NativeUniqueIdCursor::for_synthetic_simulation());
        simulation.state_hash_interval = None;
        simulation
    }

    /// Construct a session simulation from an app-layer launch descriptor.
    /// The only entry real launches use; `new()`/`with_seed()` remain for
    /// tests and dev tooling.
    pub fn from_descriptor(desc: &crate::sim::scenario_session::ScenarioDescriptor) -> Self {
        Self::construct(ScenarioSession::from_descriptor(desc))
    }

    /// Shared constructor body: seed both gameplay streams identically from
    /// the session seed and construct fresh MapGen with native Seed(0) state.
    fn construct(session: ScenarioSession) -> Self {
        let seed = session.seed();
        let mut out = Self {
            movement_pass_cache: Default::default(),
            reveal_viewers: Default::default(),
            civilian_house_memo: Default::default(),
            expiry_listeners: Default::default(),
            path_batch: None,
            idle_sleep: Default::default(),
            scan_batch: None,
            effect_anims: Default::default(),
            interner: crate::sim::intern::StringInterner::new(),
            type_tech_levels: TypeTechLevels::default(),
            rule_handles: None,
            player_rts: None,
            fps_controlled_entity: None,
            fps_recent_target: None,
            fps_viewer_house: None,
            fps_direct_move: None,
            fps_firing_held: false,
            fps_force_fire_held: false,
            fps_bullets: Vec::new(),
            fps_impact_events: Vec::new(),
            fps_impact_seq: 0,
            fps_damage_taken_events: Vec::new(),
            fps_damage_taken_seq: 0,
            fps_fire_cooldown_ticks: 0,
            fps_rof_percent: 300,
            fps_range_percent: 300,
            fps_pending_infantry_fire: None,
            fps_air_landed: false,
            fps_aircraft_rtb: None,
            fps_aim_world_hint: None,
            fps_fire_feedback: None,
            fps_miner_auto_return: None,
            fps_magnet_beam: None,
            fps_magnet_held: None,
            fps_magnet_falling: Vec::new(),
            fps_magnet_casters: BTreeMap::new(),
            fps_magnet_cooldown: 0,
            fps_entity_local_bounds: std::collections::HashMap::new(),
            fps_sov_yuri_state: fps_units_sov_yuri::FpsSovYuriModeState::default(),
            fps_passenger_cooldowns: BTreeMap::new(),
            fps_open_topped_last_aim: None,
            production: ProductionState::default(),
            terrain_objects: Default::default(),
            ore_growth_config: crate::sim::ore_growth::OreGrowthConfig::disabled(),
            ore_growth_state: crate::sim::ore_growth::OreGrowthState::new(0, 0),
            session,
            #[cfg(feature = "debug-tools")]
            debug_tools: Default::default(),
            frame_profiling: false,
            frame_profile: Default::default(),
            object_placement_scope_depth: 0,
            buildup_bypass: false,
            #[cfg(feature = "phobos")]
            reflected_warhead: None,
            ares_made_up_rules: None,
            scenario_rng: SimRng::new(seed),
            main_rng: MainRng::new(seed),
            mapgen_rng: SimRng::new(0),
            native_unique_ids: None,
            authored_tiberium_value_total: None,
            post_load_particle_system_constructed: Default::default(),
            native_map_tubes: crate::map::tubes::NativeMapTubes::default(),
            load_objects: LoadObjectLifecycle::default(),
            fog: FogState::default(),
            house_alliances: Default::default(),
            substrate: ObjectSubstrate::new(),
            lifecycle_outputs: FrameChannel::default(),
            unit_voice_visit_interest: Default::default(),
            mission_spawned_entities: false,
            ownership_changed_since_output: false,
            frame_overlay_updates: Vec::new(),
            frame_overlay_removals: Vec::new(),
            terminal_score_snapshot: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            lifecycle_test_events: Vec::new(),
            #[cfg(test)]
            receiver_fixture: None,
            trigger_effects: Vec::new(),
            revision: 0,
            #[cfg(any(test, feature = "test-support"))]
            frame_step_trace: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            house_ai_activation_order_test_trace: Vec::new(),
            sound_events: FrameChannel::default(),
            lighting_sources: crate::sim::light_sources::LightingSources::default(),
            fire_events: FrameChannel::default(),
            combat_light_requests: FrameChannel::default(),
            screen_shake_updates: FrameChannel::default(),
            projectiles: crate::sim::projectile::ProjectileStore::new(),
            #[cfg(feature = "phobos")]
            warhead_anim_runtime: Default::default(),
            waves: crate::sim::wave::WaveStore::new(),
            active_wave_links: BTreeMap::new(),
            object_custom_sounds: BTreeMap::new(),
            #[cfg(any(test, feature = "test-support"))]
            bale_events: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            bunker_wall_events: Vec::new(),
            team_script_vm: TeamScriptVm::default(),
            houses: crate::sim::houses::Houses::default(),
            zone_grid: None,
            path_grid: None,
            structure_navigation_cells: BTreeSet::new(),
            resolved_terrain: None,
            shared_cell_dummy: SharedCellDummy::fresh(),
            native_local_cell_cursor: None,
            native_allocated_cell_cursor: None,
            real_cell_bridge_flags_0x1180: RealCellBridgeFlags0x1180::default(),
            dynamic_terrain_cells: Default::default(),
            bridge_state: None,
            pending_bridge_collapses: Default::default(),
            overlay_grid: None,
            crate_authority: crate::sim::crates::CrateAuthority::default(),
            smudge_grid: None,
            radiation: crate::sim::radiation::RadiationState::default(),
            bombs: crate::sim::bomb::BombList::default(),
            kamikaze: crate::sim::kamikaze::KamikazeTracker::default(),
            disk_lasers: disk_laser::DiskLasers::default(),
            playfield_bounds: None,
            playfield_size_height: None,
            playfield_revision: 0,
            bridge_explosions: Vec::new(),
            metallic_debris: Vec::new(),
            dirty_cells: Default::default(),
            power_states: Default::default(),
            building_upgrade_art_names: Default::default(),
            voxel_type_damage: Default::default(),
            super_weapons: Default::default(),
            lightning_storm: Default::default(),
            psychic_dominator: Default::default(),
            unit_deliveries: Default::default(),
            ares_chrono_warps: Default::default(),
            ares_firestorm: Default::default(),
            ares_tunnels: Default::default(),
            ion_blasts: Vec::new(),
            alpha_shapes: Default::default(),
            terrain_speed_config: terrain_speed::TerrainSpeedConfig::default(),
            input_delay_ticks: u64::from(crate::util::config::default_input_delay_ticks()),
            quit_requested: false,
            executed_exit_owner: None,
            departed_senders: Vec::new(),
            executing_record_sender: None,
            connection_lost: false,
            frame_sync_checksum: None,
            state_hash_interval: every_frame(),
            pending_commands: Default::default(),
            local_commands: Default::default(),
            dispatch_reserved_slots: Default::default(),
            frame_command_admissions: Vec::new(),
            frame_continuation: None,
            planning: planning::PlanningState::default(),
            replaying_recorded_commands: false,
            trigger_runtime: TriggerRuntime::default(),
        };
        debug_assert_eq!(out.scenario_rng.state(), out.main_rng.state());
        // Authoritative map bounds are session state, known at construction —
        // vision must never run against a zero-dim first-tick window. Fixture
        // sims built without a descriptor (zero bounds) keep the lazy
        // derivation as a fallback inside the vision recompute.
        out.fog = FogState::new(out.session.map_width(), out.session.map_height());
        out
    }

    // --- Scenario stream (gamemd Scenario->Random @ Scen+0x218) ---
    // Keep accessors distinct even though several return the same stream today:
    // the intent name is the per-consumer routing record and the grep/audit anchor.
    // Consumers that borrow `scenario_rng` directly beside other fields: infantry
    // sub-cell rotation and paradrop sub-cell; destruction smudge, survivor and
    // debris and the smudge type pick; the overlay/wall damage roll; ore growth
    // and spread (queue, direction, variant, TIBTRE); the building damage-fire
    // type and start frame.
    pub(crate) fn bridge_rng(&mut self) -> &mut SimRng {
        &mut self.scenario_rng
    } // bridge collapse/debris/explosion
    pub(crate) fn particle_rng(&mut self) -> &mut SimRng {
        &mut self.scenario_rng
    } // particle/smoke/gas/fire lifetime/offset/dir/insert
    pub(crate) fn superweapon_rng(&mut self) -> &mut SimRng {
        &mut self.scenario_rng
    } // lightning-storm scatter/bolt
    /// Capture the process-continuity Scenario cursor when gameplay returns to
    /// the frontend. The app stores this clone until the next successful Start
    /// reseeds the gameplay pair.
    pub fn clone_scenario_rng(&self) -> SimRng {
        self.scenario_rng.clone()
    }

    // --- Main/global process stream (`main_rng`) ---
    // Its owning modules consume the same cursor: terrain-load variants
    // (`terrain_load_draws`), selection_voice, Gattling Report, death sounds
    // and MoveSound. Local selection calls the domain operation; it must not
    // create a seeded copy that loses loading or live-consumer continuation.

    /// This simulation's Main886B88 cell, which the sounds the tick plays
    /// draw from (the app draws its own: `install_fresh_process_main`).
    /// Draws remain outside Scenario/hash/save state.
    #[cfg(any(test, feature = "test-support"))]
    pub fn presentation_main_draws(&self) -> crate::sim::rng::MainRngDraws {
        self.main_rng.draws()
    }

    /// The occupancy grid (per-cell object lists). Read access for systems above sim/.
    pub fn occupancy(&self) -> &OccupancyGrid {
        &self.substrate.occupancy
    }

    /// Mutable occupancy access for the few above-sim callers that unmark cells.
    #[cfg(any(test, feature = "test-support"))]
    pub fn occupancy_mut(&mut self) -> &mut OccupancyGrid {
        &mut self.substrate.occupancy
    }

    /// The entity store. Read access for systems above sim/.
    pub fn entities(&self) -> &EntityStore {
        &self.substrate.entities
    }

    /// The objects that may draw differently since the last take, leaving
    /// none: for the presentation's atlas check, which then checks only
    /// those. The simulation never reads these logs.
    pub fn take_looks(&mut self) -> ChangedLooks {
        ChangedLooks {
            entities: self.substrate.entities.take_looks(),
            anims: self.substrate.anims.take_looks(),
        }
    }

    /// The copy of the world drawing reads while this one ticks elsewhere
    /// (docs/sim-thread.md). It shares no storage with this world:
    ///
    /// - it holds no objects (its entity store is [`EntityStore::detached`];
    ///   the presentation frame holds their draw records), and none of the
    ///   state only gameplay reads (the zone and path grids, the team script
    ///   VM, the movement pass's kept products, the reveal pass's answers,
    ///   the Houses' spatial threat grids, the AI's base reservations and the
    ///   structures' navigation cells);
    /// - its fog is only what `viewer`, the local player, sees
    ///   ([`FogState::presentation_copy`]);
    /// - its terrain, overlays, smudges, terrain objects, interner and
    ///   occupation grids are `reuse`'s, the last copy, brought up to this
    ///   world by copying only what changed since (`util::synced`); without
    ///   `reuse` they are copied whole;
    /// - its Dummy cell and its Main RNG are its own.
    pub fn presentation_copy(
        &mut self,
        viewer: Option<InternedId>,
        reuse: Option<Simulation>,
    ) -> Simulation {
        // What the copy leaves out.
        let mut fog = std::mem::take(&mut self.fog);
        let entities = std::mem::replace(&mut self.substrate.entities, EntityStore::detached());
        let zone_grid = self.zone_grid.take();
        let path_grid = self.path_grid.take();
        let team_script_vm = std::mem::take(&mut self.team_script_vm);
        let movement_pass_cache = std::mem::take(&mut self.movement_pass_cache);
        let reveal_viewers = std::mem::take(&mut self.reveal_viewers);
        // CellClass +0xDC, one word per reserved cell: a city map's thousands
        // of buildings reserve tens of thousands, which cloned took most of
        // the copy. Only the AI's base planning reads them.
        let base_reservations = std::mem::take(&mut self.substrate.base_reservations);
        let structure_navigation_cells = std::mem::take(&mut self.structure_navigation_cells);
        // Each House's spatial threat grid (a large map's is 66,564 dwords,
        // thirty Houses about 8 MB) is AI state only gameplay reads.
        let spatial_threats: Vec<_> = self
            .houses
            .values_mut()
            .map(HouseState::take_spatial_threat)
            .collect();
        #[cfg(any(test, feature = "test-support"))]
        let test_recorders = (
            std::mem::take(&mut self.lifecycle_test_events),
            std::mem::take(&mut self.frame_step_trace),
            std::mem::take(&mut self.house_ai_activation_order_test_trace),
        );
        // What it syncs. The previous copy's other parts are freed on the
        // pool, and the syncs run there beside the clone of the rest.
        let mut synced = SyncedWorld::take(self);
        let (mut theirs, old_fog) = reuse.map_or_else(Default::default, |mut old| {
            let theirs = SyncedWorld::take(&mut old);
            let old_fog = std::mem::take(&mut old.fog);
            crate::sim::parallel::drop_on_pool(old);
            (theirs, old_fog)
        });
        let mut copy = None;
        let mut fog_copy = None;
        let this = &*self;
        let fog_ref = &mut fog;
        // The three parts share only reads, so they run at once: the syncs
        // and the viewer's fog on the pool, the clone of the rest here.
        crate::sim::parallel::alongside(
            || synced.sync_into(&mut theirs),
            || {
                crate::sim::parallel::alongside(
                    || fog_copy = Some(fog_ref.presentation_copy(viewer, old_fog)),
                    || copy = Some(this.clone()),
                )
            },
        );
        for (house, grid) in self.houses.values_mut().zip(spatial_threats) {
            house.restore_spatial_threat(grid);
        }
        let mut copy = copy.expect("cloned beside the syncs");
        let fog_copy = fog_copy.expect("fog copied beside the clone");
        synced.put(self);
        theirs.put(&mut copy);
        copy.fog = fog_copy;
        copy.house_alliances = self.house_alliances.detached();
        copy.main_rng = self.main_rng.detached_copy();
        copy.shared_cell_dummy = copy.shared_cell_dummy.fork_query_identity();
        self.fog = fog;
        self.substrate.entities = entities;
        self.zone_grid = zone_grid;
        self.path_grid = path_grid;
        self.team_script_vm = team_script_vm;
        self.movement_pass_cache = movement_pass_cache;
        self.reveal_viewers = reveal_viewers;
        self.substrate.base_reservations = base_reservations;
        self.structure_navigation_cells = structure_navigation_cells;
        #[cfg(any(test, feature = "test-support"))]
        {
            (
                self.lifecycle_test_events,
                self.frame_step_trace,
                self.house_ai_activation_order_test_trace,
            ) = test_recorders;
        }
        copy
    }

    /// The live terrain objects and their indexes. Read access for systems
    /// above sim/.
    pub fn terrain_objects(&self) -> &crate::sim::terrain_object::TerrainObjectStore {
        &self.terrain_objects
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn terrain_objects_mut_for_test(
        &mut self,
    ) -> &mut crate::sim::terrain_object::TerrainObjectStore {
        &mut self.terrain_objects
    }

    /// Logic scheduling order, also consumed by the current radar pipeline.
    pub fn logic_order(&self) -> &[u64] {
        self.substrate.logic.as_slice()
    }

    /// Retained Display membership and order. Tactical6D8F19..6D95A9 walks
    /// these five vectors directly; it neither queries GetLayer nor re-sorts.
    pub fn display_layers(&self) -> &display_layers::DisplayLayers {
        &self.substrate.display
    }

    /// Client-crate fixtures; in-crate code uses the substrate's entity store.
    #[cfg(any(test, feature = "test-support"))]
    pub fn entities_mut_for_test(&mut self) -> &mut EntityStore {
        &mut self.substrate.entities
    }

    #[cfg(test)]
    pub(crate) fn ground_occupation_bits_for_test(&self, rx: u16, ry: u16) -> u8 {
        self.substrate.raw_cell_occupation.ground_bits(rx, ry)
    }

    /// Borrow one fixture actor, recording the same touch as a simulation writer.
    #[cfg(any(test, feature = "test-support"))]
    pub fn entity_mut_for_test(
        &mut self,
        stable_id: u64,
    ) -> Option<&mut crate::sim::game_entity::GameEntity> {
        self.substrate.entities.get_mut(stable_id)
    }

    /// Disjoint access to the entity store (mutable) and the interner (shared)
    /// for callers that need both at once.
    pub(in crate::sim) fn entities_mut_and_interner(
        &mut self,
    ) -> (&mut EntityStore, &crate::sim::intern::StringInterner) {
        (&mut self.substrate.entities, &self.interner)
    }

    /// Resolve an InternedId back to its display string.
    #[inline]
    pub fn resolve(&self, id: crate::sim::intern::InternedId) -> &str {
        self.interner.resolve(id)
    }

    /// Client-crate fixture for a pending radar batch.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_radar_terrain_dirty_for_test(
        &mut self,
        cells: impl IntoIterator<Item = (u16, u16)>,
    ) {
        self.dirty_cells.mark_radar(cells);
    }

    pub(crate) fn flush_smudge_dirty(
        smudge_grid: &mut Option<SmudgeGrid>,
        dirty_cells: &mut DirtyCells,
    ) {
        let dirty = smudge_grid
            .as_mut()
            .map(crate::sim::smudge_grid::SmudgeGrid::drain_dirty)
            .unwrap_or_default();
        for cell in dirty {
            dirty_cells.mark_cell(cell);
        }
    }

    /// Commit an AnimClass smudge at its producer boundary, using the live
    /// world map, resource, occupation and dirty-state authorities.
    pub(crate) fn commit_smudge_request_inline(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        request: crate::sim::combat::SmudgeSpawnRequest,
    ) {
        let binary_frame = self.session.binary_frame();
        let spread_enabled = self.ore_growth_config.spreads();
        let priority = self.object_placement_scope_active();
        let mut construction = crate::sim::smudge_grid::SmudgeConstruction::new(
            &mut self.substrate.next_stable_object_id,
            &self.substrate.entities,
            &mut self.native_unique_ids,
            priority,
        );
        let result = dispatch_smudge_inline(
            &request,
            rules,
            overlay_registry,
            &self.substrate.occupancy,
            &self.substrate.raw_cell_occupation,
            &mut self.scenario_rng,
            self.overlay_grid.as_mut(),
            self.resolved_terrain.as_mut(),
            self.smudge_grid.as_mut(),
            &mut self.ore_growth_state,
            self.terrain_objects.spawning_cells(),
            self.terrain_objects.cell_index(),
            binary_frame,
            spread_enabled,
            &mut self.dirty_cells,
            &mut construction,
        );
        if let Some(id) = construction.constructed_id() {
            // Full SmudgeCtor6B4A50 retires after its Mark/Place, before the
            // producer can make another RNG draw or construct the next object.
            self.uninit_with_context(id, lifecycle::UninitContext::new(rules, overlay_registry));
        }
        Self::flush_smudge_dirty(&mut self.smudge_grid, &mut self.dirty_cells);
        if let Err(error) = result {
            // Safe refusal of this optional mark on native-invalid input;
            // preserve its earlier constructor/scorch effects and stop it.
            log::error!("Smudge placement stopped: {error}");
        }
    }

    /// Execute59 at6DE313 uses +90 as a waypoint, not the +44 tail or an
    /// amount, and reduces around it ([`Self::reduce_tiberium_in_radius`]).
    pub(crate) fn trigger_reduce_tiberium_at_waypoint(
        terrain_objects: &TerrainObjectStore,
        ore_growth_config: &OreGrowthConfig,
        ore_growth_state: &mut OreGrowthState,
        session: &ScenarioSession,
        scenario_rng: &mut SimRng,
        substrate: &ObjectSubstrate,
        resolved_terrain: &mut Option<ResolvedTerrainGrid>,
        overlay_grid: &mut Option<OverlayGrid>,
        dirty_cells: &mut DirtyCells,
        waypoint: i32,
        rules: &RuleSet,
        overlay_registry: &crate::rules::overlay_types::OverlayTypeRegistry,
    ) -> bool {
        let Some(cell) = session.waypoint_cell(waypoint) else {
            return false;
        };
        if resolved_terrain.is_none() || overlay_grid.is_none() {
            return false;
        }
        if let Err(error) = Self::reduce_tiberium_in_radius(
            terrain_objects,
            ore_growth_config,
            ore_growth_state,
            session,
            scenario_rng,
            substrate,
            resolved_terrain,
            overlay_grid,
            dirty_cells,
            (cell.0 as u16, cell.1 as u16),
            rules,
            Some(overlay_registry),
        ) {
            log::error!("Tiberium trigger action failed: {error}");
            return false;
        }
        true
    }

    /// `MapClass::Reduce_Tiberium_In_Radius @ 0x0057B790`, called by trigger
    /// action 59 and team script action 28. Map57B790..57B860 tests121
    /// offsets with sqrtApprox/ftol and always reduces the unchanged centre
    /// pointer, never the candidate. Seven original executions (Steam
    /// gamemd, real and Dummy, signed extremes) each observed109 ordered
    /// calls480A80(receiver,1). Packed subtraction leaves offsets
    /// independent of the centre, so reuse that constant count without
    /// adding another floating distance kernel. Every call is kept, even
    /// after depletion; the shared owner performs each native lookup and
    /// owns RNG/queues/radar/cleanup. A malformed native Image stops the
    /// remaining calls: prior reductions stay, no later RNG is replayed.
    pub(crate) fn reduce_tiberium_in_radius(
        terrain_objects: &TerrainObjectStore,
        ore_growth_config: &OreGrowthConfig,
        ore_growth_state: &mut OreGrowthState,
        session: &ScenarioSession,
        scenario_rng: &mut SimRng,
        substrate: &ObjectSubstrate,
        resolved_terrain: &mut Option<ResolvedTerrainGrid>,
        overlay_grid: &mut Option<OverlayGrid>,
        dirty_cells: &mut DirtyCells,
        cell: (u16, u16),
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    ) -> Result<(), crate::rules::overlay_types::TiberiumImageError> {
        for _ in 0..109 {
            Self::reduce_tiberium_at_with_native_context(
                terrain_objects,
                ore_growth_config,
                ore_growth_state,
                session,
                scenario_rng,
                substrate,
                resolved_terrain,
                overlay_grid,
                dirty_cells,
                cell,
                1,
                rules,
                overlay_registry,
            )?;
        }
        Ok(())
    }

    pub(crate) fn reduce_tiberium_at_with_native_context<A: Into<i32>>(
        terrain_objects: &TerrainObjectStore,
        ore_growth_config: &OreGrowthConfig,
        world_ore_growth_state: &mut OreGrowthState,
        session: &ScenarioSession,
        scenario_rng: &mut SimRng,
        substrate: &ObjectSubstrate,
        world_resolved_terrain: &mut Option<ResolvedTerrainGrid>,
        world_overlay_grid: &mut Option<OverlayGrid>,
        world_dirty_cells: &mut DirtyCells,
        cell: (u16, u16),
        amount: A,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    ) -> Result<
        crate::sim::tiberium::ReduceTiberiumOutcome,
        crate::rules::overlay_types::TiberiumImageError,
    > {
        let mut ctx = crate::sim::tiberium::ReduceTiberiumContext {
            overlay_grid: world_overlay_grid.as_mut(),
            ore_growth_state: &mut *world_ore_growth_state,
            overlay_registry,
            tiberium_types: Some(&rules.tiberium_types),
            resolved_terrain: world_resolved_terrain.as_mut(),
            source_object_cells: Some(terrain_objects.spawning_cells()),
            live_objects: Some(crate::sim::tiberium::NativeCellObjectView::new(
                &substrate.occupancy,
                terrain_objects.cell_index(),
            )),
            // ore growth/spread — scenario stream. Direct field: this literal
            // co-borrows other &mut self fields, so an all-self accessor conflicts.
            rng: Some(scenario_rng),
            binary_frame: session.binary_frame(),
            spread_enabled: ore_growth_config.spreads(),
            dirty_cells: Some(world_dirty_cells),
        };
        crate::sim::tiberium::reduce_tiberium(&mut ctx, cell, amount.into())
    }

    /// Intern a name for an app command payload or harness, returning its
    /// InternedId; a known name keeps its id.
    #[inline]
    pub fn intern(&mut self, s: &str) -> crate::sim::intern::InternedId {
        self.interner.intern(s)
    }

    /// Current world coordinate of whatever object holds one app-side loop
    /// handle, whether that is an anim or a `MoveSound`-carrying entity.
    ///
    /// Read-only, and audio-agnostic: `sim/` never learns that a sound exists.
    /// It exists because gamemd's owner re-drives its handle every update with
    /// its own coordinate (`AnimClass::UpdateLoopingSound @ 0x00750D40`, whose
    /// first argument is the owner's coords), and the app-side owner needs the
    /// same value. Anim ids and entity stable ids come from one
    /// `allocate_stable_id` counter — `spawn_anim_at_world` rejects a
    /// collision against both maps — so one id names at most one object.
    pub fn looping_sound_owner_coord(
        &self,
        id: crate::sim::anim_class::AnimId,
    ) -> Option<crate::sim::anim_class::AnimWorldCoord> {
        if let Some(carrier) = crate::sim::bomb::ticking_sound_carrier(id) {
            return self.bomb_ticking_coord(carrier);
        }
        // `TechnoClass::AI_Update` re-drives a gattling type's loop at its
        // Location every frame (`0x006F9E76..0x006F9EA8`).
        if let Some(techno) = crate::sim::combat::gattling::gattling_sound_techno(id) {
            return self
                .substrate
                .entities
                .get(techno)
                .map(Self::movement_sound_world);
        }
        // The same per-visit re-drive for a building's turret rotation loop on
        // its `+0x488` handle (`0x006FA04F`).
        if let Some(techno) = turret_rotate_sound::turret_rotate_sound_techno(id) {
            return self
                .substrate
                .entities
                .get(techno)
                .map(Self::movement_sound_world);
        }
        // `BuildingClass::Update` re-drives the `+0x6B4` working sound on an
        // unchanged visit (`building_working_sound`).
        if building_working_sound::working_sound_building(id).is_some() {
            return self.working_sound_owner_coord(id);
        }
        if let Some(coord) = self.anim_absolute_coord(id) {
            return Some(coord);
        }
        self.substrate
            .entities
            .get(id)
            .map(Self::movement_sound_world)
    }

    /// The object's coordinate for its sounds. Sound owners hold no terrain,
    /// so an object without an exact coordinate uses its stored level.
    /// The object's Location (`Object+0x9C`), where its sounds play.
    pub(crate) fn movement_sound_world(
        entity: &crate::sim::game_entity::GameEntity,
    ) -> crate::sim::anim_class::AnimWorldCoord {
        let [x, y] = crate::sim::movement::ground_pose::position_world_xy(&entity.position);
        crate::sim::anim_class::AnimWorldCoord {
            x,
            y,
            z: crate::sim::movement::ground_pose::object_world_z_leptons(entity, None),
        }
    }

    /// Accepted House result after its serialized SavourDelay has expired.
    /// Simulation termination and app outcome presentation share this query.
    pub fn ready_outcome_for_owner(
        &self,
        owner: InternedId,
    ) -> Option<crate::sim::house_state::HouseOutcomeState> {
        // Main_Tick @0x0055D360 completes Queue_AI/its network wait before
        // Main_Game @0x0048CE8A..0x0048CEA1 routes the result. A House may
        // publish its request earlier in that suspended frame; the remaining
        // command tail and terminal score/RNG commit must finish first.
        // Source: original gamemd.exe instructions.
        if self.frame_continuation.is_some()
            || self.session.current_house() != Some(owner)
            || !self.houses.contains_key(&owner)
        {
            return None;
        }
        self.session
            .outcome_request()
            .map(|kind| crate::sim::house_state::HouseOutcomeState { kind })
    }

    fn natural_outcome_exit_ready(&self) -> bool {
        self.session.outcome_request().is_some()
    }

    fn termination_frame_requested(&self) -> bool {
        self.quit_requested || self.connection_lost || self.natural_outcome_exit_ready()
    }

    /// Advance the global ambient scalar before ore and active superweapons.
    /// A storm selecting Ion later in this frame can first move it next frame.
    /// `LogicClass::PerTickUpdate` (`0x0055B33D..0x0055B4D7`) restarts the
    /// fade timer with `NukeAmbientChangeRate=` while the nuke flash fades in
    /// or out (`0x0055B389`, `0x0055B392`), else with
    /// `DominatorAmbientChangeRate=` while the Psychic Dominator is active
    /// (`PsyDom::Active`, `0x0055B3A4`), else with `AmbientChangeRate=`. The
    /// chrono screen's test (`0x0055B39B`) shares the nuke arm. Original
    /// controls: superweapon_oracle.json/ambient_step, chrono=1.
    pub(crate) fn tick_scenario_lighting_transition(&mut self, rules: &RuleSet) {
        let (rate_nonzero, normal_interval, ambient_step) =
            self.session.lighting().ambient_change_terms(rules);
        let interval_frames = if self.session.lighting().nuke_flash_running()
            || self.session.chrono_screen().active()
        {
            self.session.lighting().nuke_change_rate()
        } else if crate::sim::superweapon::psychic_dominator::active(self) {
            self.session.lighting().dominator_change_rate()
        } else {
            normal_interval
        };
        let frame = self.session.binary_frame();
        if self.session.lighting_mut().advance_transition_if_due(
            frame,
            rate_nonzero,
            interval_frames,
            ambient_step,
        ) {
            self.trigger_runtime.mark_ambient_light_changed();
            //55B4C6 refreshes Cell scalars without calling palette53AD00.
            self.publish_global_lighting(crate::sim::light_sources::PaletteUpdate::Preserve);
        }
    }

    fn tick_ore_growth_rungs(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> Result<(), FrameAdvanceError> {
        let native_growth_ready = !rules.tiberium_types.is_empty()
            && self.ore_growth_state.native_tiberium_state().classes.len()
                == rules.tiberium_types.len()
            && self.overlay_grid.is_some();
        if native_growth_ready && let Some(registry) = overlay_registry {
            let dirty_start = self
                .overlay_grid
                .as_ref()
                .unwrap()
                .pending_dirty_cells()
                .len();
            self.tick_native_growth_driver(rules, registry, effects)
                .map_err(|error| {
                    FrameAdvanceError::new(
                        self.session.tick(),
                        self.session.binary_frame(),
                        0,
                        error.to_string(),
                    )
                })?;
            self.tick_native_spread_driver(rules, registry, effects)
                .map_err(|error| {
                    FrameAdvanceError::new(
                        self.session.tick(),
                        self.session.binary_frame(),
                        0,
                        error.to_string(),
                    )
                })?;
            // Preserve the existing ordinary-ore Recalc batch. Structural and
            // CellAnim Mark paths have already completed synchronously.
            let marked =
                self.overlay_grid.as_ref().unwrap().pending_dirty_cells()[dirty_start..].to_vec();
            self.publish_tiberium_cells(rules, registry, &marked);
        }
        Ok(())
    }

    /// Overlay Mark5FC570 ->Recalc47D2B0 completes before its Logic caller
    /// returns. Both the global ore rung and a Terrain AI slot must publish
    /// the path view before the next object; retain render dirty receipts.
    /// The Recalc's neighbour reads stayed inside each Mark
    /// (`OverlayRecalc::DeferOrdinary`), so the batch makes none.
    pub(crate) fn publish_tiberium_cells(
        &mut self,
        rules: &RuleSet,
        registry: &crate::rules::overlay_types::OverlayTypeRegistry,
        cells: &[(u16, u16)],
    ) {
        if let (Some(grid), Some(terrain)) =
            (self.overlay_grid.as_mut(), self.resolved_terrain.as_mut())
        {
            for &cell in cells {
                if grid.cell(cell.0, cell.1).overlay_id.is_some() {
                    grid.recalculate_deferred_cell(terrain, registry, cell);
                }
            }
        }
        self.finish_terrain_navigation_changes(rules, &[]);
    }

    /// `MapClass::In_Bounds @ 0x00568300` — the active diamond test against
    /// `MapClass+0xF4` (size width) and `MapClass+0xF8` (size height). No map
    /// size (a headless fixture) admits nothing.
    pub fn map_cell_in_bounds(&self, cell: (i16, i16)) -> bool {
        self.map_size_diamond().is_some_and(|(width, height)| {
            crate::map::playfield::size_diamond_contains(width, height, cell)
        })
    }

    /// The cell addressing of this map. The loaded terrain owns it; before
    /// Fill the scenario's Size selects it.
    pub(crate) fn cell_grid(&self) -> crate::map::cell_index::CellGrid {
        self.resolved_terrain
            .as_ref()
            .map(|terrain| terrain.cell_grid())
            .or_else(|| {
                self.map_size_diamond()
                    .map(|(w, h)| crate::map::cell_index::CellGrid::for_map_size(w, h))
            })
            .unwrap_or_default()
    }

    /// `MapClass+0xF4/+0xF8`, the `In_Bounds` diamond's width and height.
    pub fn map_size_diamond(&self) -> Option<(i32, i32)> {
        self.playfield_bounds
            .zip(self.playfield_size_height)
            .map(|(bounds, height)| (bounds.base, height))
    }

    /// MapRect, `MapClass+0x124..+0x130` as `[left, top, width, height]`:
    /// `MapClass::Resize @ 0x00565C10` writes `(1, 1, SizeW + SizeH - 1,
    /// SizeW + SizeH - 1)`. Random cell draws read it
    /// (`MapClass::PlaceCrateAtRandomCell @ 0x0056BD8B`,
    /// `LightningStorm::Start @ 0x00539EE6`).
    pub(crate) fn map_rect(&self) -> Option<[i32; 4]> {
        let (width, height) = self.map_size_diamond()?;
        let extent = width.wrapping_add(height).wrapping_sub(1);
        Some([1, 1, extent, extent])
    }

    /// Install the initial normalized MapClass playfield authority.
    ///
    /// `MapClass::Set_Clipped_LocalSize @ 0x00567230` establishes the five
    /// predicate fields. Size height is retained separately because later
    /// action-40 writers normalize another raw LocalSize against the same Size.
    pub fn install_playfield_from_map_header(&mut self, header: &crate::map::map_file::MapHeader) {
        self.playfield_size_height = Some(header.height as i32);
        self.playfield_bounds = Some(crate::sim::cell_rect::PlayfieldBounds::from_map_header(
            header,
        ));
        self.playfield_revision = 0;
    }

    /// Apply YR trigger action 0x28's mutable visible-map-area authority.
    ///
    /// `FUN_006E21E0` writes LocalSize, normalizes it, recalculates all cells,
    /// rebuilds zone connectivity/all levels, and refreshes radar before it
    /// returns to `TriggerAction__Execute @ 0x006DD8B0`. Rust performs every
    /// corresponding owned update synchronously here, so later actions and
    /// the same master frame observe one coherent authority. `context`
    /// carries the trigger's rules, overlay table and frame effects into the
    /// See callbacks, whose discoveries may Grand_Open a building.
    pub fn change_visible_map_area(
        &mut self,
        raw_local_size: [i32; 4],
        context: UninitContext<'_>,
    ) -> bool {
        let (Some(current), Some(size_height)) =
            (self.playfield_bounds, self.playfield_size_height)
        else {
            // A live scenario always has MapClass Size authority. Headless
            // fixtures without a map must not invent a rectangular fallback.
            return false;
        };
        let bounds = crate::sim::cell_rect::PlayfieldBounds::from_raw_local_size(
            current.base,
            size_height,
            raw_local_size,
        );
        self.playfield_bounds = Some(bounds);
        // FUN_006E21E0 runs the complete radar-surface rebuild on every
        // execution. Do not deduplicate equal normalized writers.
        self.playfield_revision = self.playfield_revision.wrapping_add(1);

        // `MapClass::Set_Clipped_LocalSize @ 0x00567230` exact-recomputes the
        // canonical TechnoClass+0x3D5 byte for every represented Techno. This
        // must precede later action consumers and may both demote and promote;
        // ordinary per-cell movement's writer is deliberately only 0 -> 1.
        // RESIDUAL: native stores, gates and Sees one object at a time
        // (0x0056730E..0x00567351); VERA gates every object and stores every
        // byte before the first See. They differ only if a See's discovery
        // springs a Tag that changes a later object's owner, IsAlive or Limbo
        // within the same action.
        let membership_updates = self
            .substrate
            .entities
            .keys_sorted()
            .into_iter()
            .filter_map(|stable_id| {
                let entity = self.substrate.entities.get(stable_id)?;
                let member = crate::sim::cell_rect::cell_is_in_playfield_height_aware(
                    (
                        i32::from(entity.position.rx()),
                        i32::from(entity.position.ry()),
                    ),
                    Some(bounds),
                    self.resolved_terrain.as_ref(),
                );
                // 0x00567314..0x00567347: a 0 -> 1 flip, an owner passing
                // IsHumanPlayer 0x0050B6F0, not a Building, IsAlive (+0x90)
                // and not InLimbo (+0x81). No Health test, so an infantry
                // corpse still Sees; a dying SHP wreck does not, since its
                // native UnInit already cleared IsAlive (`is_active`). The
                // clients are those on which 0x0050B6F0 passes.
                let see = !entity.in_playfield()
                    && member
                    && entity.category() != EntityCategory::Structure
                    && entity.is_active()
                    && !entity.lifecycle.in_limbo();
                let clients = if see {
                    self.human_player_clients(entity.owner())
                } else {
                    Vec::new()
                };
                Some((stable_id, member, clients))
            })
            .collect::<Vec<_>>();
        // Set_Clipped_LocalSize's exact store (`0x0056730E`).
        for &(stable_id, member, _) in &membership_updates {
            if let Some(entity) = self.substrate.entities.get_mut(stable_id) {
                entity.in_playfield.store(member);
            }
        }
        // The false->true callback is Object See(0, 0) (vt+0x120 at
        // 0x00567351): Aircraft 0x0041ADF0 or Techno 0x0070ADC0. A network
        // game's 0x0050B6F0 passes only on the owner's own client
        // (0x0050B716), so See writes only that map, as Display See's
        // projection does (`refresh_techno_shroud`); other modes keep one
        // shared reveal. It commits before this action returns.
        let network = self.session.game_mode().is_network();
        for (stable_id, _, clients) in membership_updates {
            if network {
                for client in clients {
                    self.reveal_uncached_object_sight(
                        stable_id,
                        false,
                        false,
                        Some(client),
                        context,
                    );
                }
            } else if !clients.is_empty() {
                self.reveal_uncached_object_sight(stable_id, false, false, None, context);
            }
        }

        if let Some(terrain) = self.resolved_terrain.as_mut() {
            terrain.recalc_playfield_attributes(bounds);
        }

        // Rebuild from the retained structure-blocked PathGrid. PathGrid does
        // not cache the outside flag; ZoneGrid does, so a full rebuild covers
        // native connectivity plus every retained hierarchy level without
        // discarding dynamic building blockers.
        if let Some(path_grid) = self.path_grid.clone() {
            self.rebuild_zone_grid_full(path_grid.as_ref());
        }

        // Native calls RefreshRadar after the cell/zone rebuild. The distinct
        // playfield revision is the global geometry invalidation seam; the
        // presentation-acknowledged dirty-cell batch remains cell-local.
        // Action40's final reverse BuildingClass array walk
        // (6E225C..6E227C) calls virtual+4A0(1) synchronously. The radar
        // geometry follows the revision; its simulation discovery prelude
        // must finish here even when no object AI follows this action.
        for index in (0..self.substrate.entities.building_registry_len()).rev() {
            if let Some(id) = self.substrate.entities.building_registry_at(index) {
                self.update_techno_discovery_from_shroud(id);
            }
        }
        true
    }

    fn poll_triggers_for_master_frame(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        frame_effects: FrameEffects<'_>,
    ) {
        // YR LogicClass::Update polls scenario triggers before the live-object walk.
        let effects = self.advance_triggers(rules, overlay_registry, frame_effects);
        self.publish_trigger_effects(effects);
    }

    /// Commit synchronous Tag outcomes to the existing frame-output boundary.
    /// Object callbacks and the master-frame poll share this single queue.
    pub(crate) fn publish_trigger_effects(&mut self, effects: Vec<TriggerEffect>) {
        self.trigger_effects.extend(effects);
    }

    /// Drain app-owned outcomes after their authoritative trigger actions ran.
    /// Production consumes trigger effects through `SimFrameOutput`; only
    /// fixture replay and trigger tests drain them directly.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn drain_trigger_effects(&mut self) -> Vec<TriggerEffect> {
        std::mem::take(&mut self.trigger_effects)
    }

    /// Tell the fog that presentation prepared a view for the named owner
    /// (F10 boundary method: the app requests, sim owns the write). Bumps the
    /// view generation render dirty-gates on. Returns false, and bumps
    /// nothing, when the owner name is not interned yet.
    pub fn prepare_fog_view_for(&mut self, owner: &str) -> bool {
        if self.interner.get(owner).is_none() {
            return false;
        }
        self.fog.bump_view_generation();
        true
    }

    /// Configure the command input delay (F10 boundary method; the app pushes
    /// its configured value once at match install).
    pub fn set_input_delay_ticks(&mut self, ticks: u64) {
        self.input_delay_ticks = ticks;
    }

    #[cfg(any(test, feature = "test-support"))]
    fn trace_house_ai_activation_order(&mut self, event: HouseAiActivationOrderTestEvent) {
        self.house_ai_activation_order_test_trace.push(event);
    }

    /// CreateBullet46B050 without Fire: consumes one native constructor ID,
    /// retains the independent construction fields and joins Object expiry
    /// listeners through the existing store, but not Logic or Display.
    pub(crate) fn construct_projectile(
        &mut self,
        source: u64,
        target: crate::sim::projectile::ProjectileTarget,
        payload: crate::sim::projectile::ProjectilePayload,
        rules: &RuleSet,
    ) -> u64 {
        let native_id = crate::sim::native_identity::NativeUniqueIdCursor::assign_runtime(
            &mut self.native_unique_ids,
        );
        let id = self.substrate.allocate_stable_id();
        self.projectiles.construct(
            id,
            native_id,
            self.session.binary_frame(),
            source,
            target,
            payload,
        );
        Self::construct_bullet_scheme(
            &self.interner,
            &self.substrate,
            &self.houses,
            &mut self.projectiles,
            id,
            rules,
        );
        #[cfg(any(test, feature = "test-support"))]
        self.trace_lifecycle_for_test(LifecycleTestEvent::UnfiredProjectileConstructed {
            stable_id: id,
            native_id,
            source_id: source,
            target,
            payload,
            position: self
                .projectiles
                .get(id)
                .expect("constructed Bullet")
                .position(),
            in_logic: self
                .projectiles
                .get(id)
                .expect("constructed Bullet")
                .in_logic_vector(),
            in_display: self.substrate.display.layer_of(id).is_some(),
        });
        id
    }

    pub fn admit_projectile(
        &mut self,
        stable_id: u64,
        spawn: crate::sim::projectile::ProjectileSpawn,
    ) -> u64 {
        let location = crate::sim::projectile::bullet_unlimbo_coord(
            self.resolved_terrain.as_ref(),
            &self.effective_shared_cell_dummy(),
            spawn.origin,
        );
        self.projectiles
            .spawn_at(stable_id, self.session.binary_frame(), spawn, location);
        let registered = self.register_projectile(stable_id, spawn.flat);
        debug_assert!(registered);
        if let Some(style) = spawn.line_trail {
            self.lifecycle_outputs
                .emit(LifecycleOutput::LineTrailConstructed { stable_id, style });
        }
        stable_id
    }

    /// `BulletClass::Construct @ 0x004664C0`, `0x00466519..0x0046653B`: a
    /// `FirersPalette=` BulletType (`+0x2A9`) whose Owner (`+0xB0`) exists
    /// keeps the Owner's House colour scheme at `+0x114`; every other bullet
    /// keeps -1. Runs after each admission and re-Construct.
    pub(crate) fn construct_bullet_scheme(
        interner: &StringInterner,
        substrate: &ObjectSubstrate,
        houses: &crate::sim::houses::Houses,
        projectiles: &mut ProjectileStore,
        bullet: u64,
        rules: &RuleSet,
    ) {
        let Some(projectile) = projectiles.get(bullet) else {
            return;
        };
        #[cfg(not(feature = "phobos"))]
        let _ = houses;
        let source_id = projectile.source_id();
        let firers_palette = projectile
            .payload()
            .projectile_type()
            .and_then(|id| interner.projectile_type(id, rules))
            .is_some_and(|kind| kind.firers_palette);
        let house = firers_palette
            .then(|| substrate.entities.get(source_id))
            .flatten()
            .map(|owner| owner.owner());
        projectiles.set_firer_house(bullet, house);
        #[cfg(feature = "phobos")]
        {
            // `BulletExt::InitializeState` retains the Owner's House for
            // every bullet, not only a `FirersPalette=` one. A re-Construct
            // with no live owner keeps the saved value (native only writes
            // inside `if (pThis->Owner)`).
            let retained = substrate.entities.get(source_id).map(|owner| owner.owner());
            if retained.is_some() {
                projectiles.set_phobos_firer_house(bullet, retained);
            }
            if let Some(multiplier) =
                crate::sim::combat::world_fire::bullet_init_firepower_multiplier(
                    interner, substrate, houses, rules, source_id,
                )
            {
                projectiles.set_phobos_firepower_multiplier_if_default(bullet, multiplier);
            }
        }
    }

    /// Admit the bullets a detonation spawned (`BulletClass::SpawnShrapnel
    /// @ 0x0046A310`), each [`Self::construct_bullet_scheme`]d as every
    /// constructed bullet is. SpawnShrapnel then Fires each one (vt+0x1F0,
    /// `0x0046A875`, `0x0046AD29`), whose Inviso arm (`0x004688B7..0x00468986`)
    /// stands an `Inviso=` child on its target's vt+0x58, the coordinate the
    /// spawn captured ([`ProjectileStore::fire_inviso`]); its OnBridge stays
    /// clear, as only FireAt copies one.
    ///
    /// RESIDUAL (without Ares; when Ares plays it gives the child its
    /// shrapnel weapon, [`Self::ares_shrapnel_flak_placement`]): a child has
    /// no WeaponType.
    /// The constructor zeroes `+0x130`
    /// (`0x00466401`) and only SetWeaponType (`0x0046B260`, called from
    /// `0x0044CAFF`, `0x006CDB7E`, `0x006E34E6`, `0x006FE573` and
    /// `0x0070D764`) writes it, so a `FlakScatter=` child would fault reading
    /// its `Range=` in Fire's flak placement (`0x004687E5`). VERA stands it on
    /// its target. Trigger: a shrapnel weapon whose projectile is `Inviso=`
    /// and `FlakScatter=`; the five retail shrapnel weapons' projectiles are
    /// `Inviso=` without it. Effect: native crashes.
    ///
    /// [`ProjectileStore::fire_inviso`]: crate::sim::projectile::ProjectileStore::fire_inviso
    pub(crate) fn admit_projectile_spawns(
        &mut self,
        spawns: impl IntoIterator<Item = crate::sim::projectile::ProjectileSpawn>,
        rules: &RuleSet,
    ) {
        for projectile in spawns {
            let stable_id = self.substrate.allocate_stable_id();
            let inviso = projectile
                .payload
                .projectile_type()
                .and_then(|id| self.interner.projectile_type(id, rules))
                .is_some_and(|kind| kind.inviso);
            let placement = projectile.initial_target_position;
            self.admit_projectile(stable_id, projectile);
            Self::construct_bullet_scheme(
                &self.interner,
                &self.substrate,
                &self.houses,
                &mut self.projectiles,
                stable_id,
                rules,
            );
            #[cfg(test)]
            if let Some(fixture) = self.receiver_fixture.as_mut() {
                fixture
                    .admitted_spawns
                    .push((stable_id, inviso, projectile));
            }
            if inviso {
                let placement = if rules.ares() {
                    let placement = self.ares_shrapnel_flak_placement(stable_id, placement, rules);
                    // Ares 1001A940 (hook 0x4688BD): a firestorm wall on the
                    // way burns the child before the obstacle walk.
                    if self.ares_inviso_firestorm(stable_id, placement, rules) {
                        continue;
                    }
                    let placement = self.ares_inviso_obstacle(stable_id, placement, rules);
                    placement
                } else {
                    placement
                };
                self.projectiles.fire_inviso(stable_id, placement, false);
            }
        }
    }

    pub fn admit_wave(&mut self, stable_id: u64, wave: crate::sim::wave::Wave) -> u64 {
        self.waves.spawn(stable_id, wave);
        let registered = self.register_wave(stable_id);
        debug_assert!(registered);
        stable_id
    }

    // Native Reveal's append: +0x98 guard → tail-append → set flag. Idempotent.
    // Reveal/Conceal and raw LogicVector transactions live in lifecycle.rs.

    /// Debug-only invariant: the active order and each stored object's
    /// membership flag are two views of one set and must never disagree. The
    /// order must be duplicate-free, and its length must equal the number of
    /// objects whose `in_logic_vector` is set. O(n); compiled out of release.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_assert_logic_membership_consistent(&self) {
        let order = self.substrate.logic.as_slice();
        let mut seen = std::collections::BTreeSet::new();
        for &id in order {
            let first_occurrence = seen.insert(id);
            debug_assert!(first_occurrence, "logic order has duplicate id {id}");
            debug_assert!(
                self.classify_object(id)
                    .is_some_and(|kind| self.logic_membership_flag(id, kind)),
                "logic order id {id} is missing or not membership-flagged",
            );
            debug_assert!(
                self.substrate
                    .logic
                    .kind_of(id)
                    .is_none_or(|kind| self.object_store_holds(kind, id)),
                "logic order id {id} notes a kind whose store does not hold it",
            );
        }
        let mut flagged = 0;
        for kind in ObjectKind::ALL {
            flagged += match kind {
                ObjectKind::Entity => self
                    .substrate
                    .entities
                    .values()
                    .filter(|entity| entity.in_logic_vector.is_member())
                    .count(),
                ObjectKind::Anim => self
                    .substrate
                    .anims
                    .iter()
                    .filter(|(_, anim)| anim.in_logic_vector())
                    .count(),
                ObjectKind::VoxelAnim => self
                    .substrate
                    .voxel_anims
                    .iter()
                    .filter(|(_, debris)| debris.in_logic_vector())
                    .count(),
                ObjectKind::Spotlight => self
                    .substrate
                    .spotlights
                    .iter()
                    .filter(|(_, light)| light.in_logic_vector())
                    .count(),
                ObjectKind::ParticleSystem => self
                    .substrate
                    .particle_systems
                    .iter()
                    .filter(|(_, system)| system.in_logic_vector())
                    .count(),
                ObjectKind::Terrain => self
                    .terrain_objects
                    .objects()
                    .values()
                    .filter(|terrain| terrain.in_logic_vector())
                    .count(),
                ObjectKind::Projectile => self
                    .projectiles
                    .iter()
                    .filter(|(_, projectile)| projectile.in_logic_vector())
                    .count(),
                ObjectKind::Wave => self
                    .waves
                    .iter()
                    .filter(|(_, wave)| wave.in_logic_vector())
                    .count(),
                ObjectKind::Smudge | ObjectKind::Particle => 0,
            };
        }
        debug_assert_eq!(
            order.len(),
            flagged,
            "logic order length ({}) != objects flagged in_logic_vector ({})",
            order.len(),
            flagged
        );
    }

    /// Release test builds have no debug assertions, so the check is a no-op
    /// there, like the `debug_assert!`s it holds. Tests call it without a cfg.
    #[cfg(all(test, not(debug_assertions)))]
    pub(crate) fn debug_assert_logic_membership_consistent(&self) {}

    /// Debug-only checks for relationships that remain true while the native
    /// lifecycle axes themselves are deliberately independent.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_assert_lifecycle_consistent(&self) {
        for entity in self.substrate.entities.values() {
            if !entity.lifecycle.object_alive() {
                debug_assert!(
                    entity.lifecycle.in_limbo(),
                    "dead entity {} must have completed Conceal before alive clear",
                    entity.stable_id()
                );
                debug_assert!(
                    !entity.lifecycle.cell_marked(),
                    "dead entity {} must be unmarked before alive clear",
                    entity.stable_id()
                );
                debug_assert!(
                    !entity.in_logic_vector.is_member(),
                    "dead entity {} must leave LogicVector before alive clear",
                    entity.stable_id()
                );
                debug_assert!(
                    entity.kill_record.is_recorded(),
                    "dead entity {} must close its kill record before alive clear",
                    entity.stable_id()
                );
                debug_assert!(
                    self.substrate
                        .pending_delete
                        .contains_object(&entity.stable_id()),
                    "dead entity {} must remain pending until finalization",
                    entity.stable_id()
                );
            }
            if !entity.lifecycle.cell_marked()
                || entity.passenger_role().is_inside_transport()
                // A Jumpjet's hold and cruise (states 2 and 3) move it with
                // no Mark pair (0x0054D0FF..0x0054D134), so one flown onto a
                // cliff answers Ground with no list entry, in gamemd too.
                || entity
                    .locomotor
                    .as_ref()
                    .and_then(|locomotor| locomotor.jumpjet_runtime())
                    .is_some_and(|jumpjet| matches!(jumpjet.phase(), 2 | 3))
            {
                continue;
            }
            // A marked Foot sits where its Mark put it: the Mark owner's own
            // list decision, which the Ground answer makes rules-independent.
            let listed = if entity.category() == EntityCategory::Structure {
                if crate::sim::occupancy::cell_list_layer_for_entity(
                    entity,
                    self.resolved_terrain.as_ref(),
                )
                .is_some()
                {
                    crate::sim::occupancy::entity_occupancy_cells(entity)
                } else {
                    Vec::new()
                }
            } else {
                self.foot_mark_cell(entity.stable_id())
                    .map(|(cell, _)| vec![cell])
                    .unwrap_or_default()
            };
            for (rx, ry) in listed {
                debug_assert!(
                    self.substrate
                        .occupancy
                        .contains_entity(rx, ry, entity.stable_id()),
                    "cell-marked entity {} missing occupancy at ({rx}, {ry})",
                    entity.stable_id()
                );
            }
        }
    }

    /// The active order, verbatim. No sorted-ID fallback (was DRIFT).
    ///
    /// This is a point-in-time copy: a consumer iterating it CANNOT observe an
    /// object registered or unregistered during its own pass. For native
    /// same-pass membership semantics use [`Self::for_each_live_object`].
    pub fn live_object_order_snapshot(&self) -> Vec<u64> {
        self.substrate.logic.snapshot()
    }

    /// Forward pass over the active-object order that RE-READS the live length
    /// after every body call.
    ///
    /// Consequences (the native scheduler contract):
    /// - An object the body tail-appends via `register_live_object` runs later
    ///   in the SAME pass (the length grows before the cursor reaches it).
    /// - A compacting `unregister_live_object` shifts successors left while the
    ///   cursor still advances by one, so the object pulled into the just-
    ///   processed slot is skipped this pass. There is no index repair.
    /// - Each member is visited at most once per pass; the index only advances.
    ///
    /// The body must tolerate an id whose entity is absent — there is no item
    /// guard here. `uninit` always conceals before freeing the store
    /// slot, so the order never references a removed entity in practice.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn for_each_live_object<F: FnMut(&mut Simulation, u64)>(&mut self, mut body: F) {
        let result: Result<(), std::convert::Infallible> =
            self.try_for_each_live_object(|sim, id| {
                body(sim, id);
                Ok(())
            });
        match result {
            Ok(()) => {}
            Err(never) => match never {},
        }
    }

    /// The same live cursor, with failure stopping before the next object.
    /// Prior callback writes remain in the world; this is not a rollback.
    pub(crate) fn try_for_each_live_object<E>(
        &mut self,
        mut body: impl FnMut(&mut Simulation, u64) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut i = 0;
        while i < self.substrate.logic.len() {
            let id = self.substrate.logic.as_slice()[i];
            #[cfg(any(test, feature = "test-support"))]
            let _draw_context = crate::sim::rng::observe_logic_object(id);
            body(self, id)?;
            i += 1;
        }
        Ok(())
    }

    /// Debug-only P5b invariants on the now-authoritative registry (repurposed from the
    /// P5a inversion-readiness assert — the legacy upfront charge it compared against is
    /// retired, so the comparison is gone). Read-only; SURFACES divergence with
    /// tick+owner+category; NEVER writes back.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_assert_factory_invariants(&self) {
        use crate::sim::production::PRODUCTION_STEPS;

        // (A) ORDER: the registry sweep order must be a TOTAL order — `iter_insertion_ordered`
        // yields strictly-increasing `insertion_seq` with NO ties (the strict-monotonic
        // `enqueue_order` property the hash fold + `step_all` charge order both depend on; a
        // tie would make the sweep order ambiguous and desync lockstep). Within each factory
        // the tail stamps strictly increase AND exceed the factory's `insertion_seq`, its
        // construction stamp (FIFO `push_back` of a monotonic mint: every queued build was
        // stamped after the factory was made, and a promotion keeps the factory's stamp).
        let ordered = self.production.factories().iter_insertion_ordered();
        let mut prev_seq: Option<u64> = None;
        for f in &ordered {
            if let Some(p) = prev_seq {
                debug_assert!(
                    f.insertion_seq() > p,
                    "P5d (A): tick {}: insertion_seq must be strictly increasing across the sweep ({} after {})",
                    self.session.tick(),
                    f.insertion_seq(),
                    p,
                );
            }
            prev_seq = Some(f.insertion_seq());
            let mut tail_prev = f.insertion_seq();
            for e in f.queue() {
                debug_assert!(
                    e.enqueue_order > tail_prev,
                    "P5d (A): tick {} {:?}/{:?}: tail enqueue_order must strictly exceed the active build + prior tail ({} after {})",
                    self.session.tick(),
                    f.owner(),
                    f.category(),
                    e.enqueue_order,
                    tail_prev,
                );
                tail_prev = e.enqueue_order;
            }
        }

        // (B) STATE: progress in 0..=54; balance >= 0 (the seed is non-negative, the
        // per-step ladder only decrements it, and cancel resets it to 0).
        for f in self.production.factories().iter_insertion_ordered() {
            debug_assert!(
                f.progress() <= PRODUCTION_STEPS,
                "P5b (B): tick {} {:?}/{:?}: progress {} exceeds {}",
                self.session.tick(),
                f.owner(),
                f.category(),
                f.progress(),
                PRODUCTION_STEPS,
            );
            debug_assert!(
                f.balance() >= 0,
                "P5b (B): tick {} {:?}/{:?}: balance {} is negative",
                self.session.tick(),
                f.owner(),
                f.category(),
                f.balance(),
            );
        }
    }

    /// Test-only: force the active order and sync membership flags to it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_logic_order_for_test(&mut self, order: Vec<u64>) {
        self.substrate.logic.set_order_for_test(order);
        self.rebuild_logic_membership();
    }

    /// Common VoxelAnim7493B0 constructor/admission for typed Techno and
    /// Bullet debris, trigger action 43 and meteor children. Create_ID74944E
    /// precedes the launch and Bounce4397E0 RNG; admission finishes before
    /// the next typed selector.
    /// `admit_inline=false` is the caller's existing no-callback numeric-fixture
    /// boundary: its packet retains both identities for later registration.
    pub fn emit_debris_voxel(
        &mut self,
        type_id: crate::rules::voxel_anim_type::VoxelAnimTypeId,
        voxel_type: &crate::rules::voxel_anim_type::VoxelAnimType,
        owner_house: Option<InternedId>,
        origin: glam::IVec3,
        admit_inline: bool,
        packets: &mut Vec<crate::sim::voxel_anim::VoxelDebrisSpawn>,
        rules: &RuleSet,
    ) -> Result<(), crate::util::native_x87::NativeX87Error> {
        let stable_id = self.substrate.allocate_stable_id();
        let native_unique_id = self.next_native_runtime_id();
        let object = crate::sim::voxel_anim::spawn_debris_piece(
            stable_id,
            native_unique_id,
            type_id,
            voxel_type,
            owner_house,
            origin,
            &mut self.scenario_rng,
        )?;
        let attached_system = voxel_type
            .attached_system
            .as_deref()
            .and_then(|name| rules.ps_type_id_by_name(name))
            .map(|system_type| (system_type, origin));
        let spawn = crate::sim::voxel_anim::VoxelDebrisSpawn {
            object,
            attached_system,
        };
        if admit_inline {
            self.admit_death_debris(std::iter::once(spawn), rules);
        } else {
            packets.push(spawn);
        }
        Ok(())
    }

    /// Register already-constructed debris. This also delivers numeric-fixture
    /// packets; neither stable nor native identity is allocated a second time.
    pub(crate) fn admit_death_debris(
        &mut self,
        spawns: impl IntoIterator<Item = crate::sim::voxel_anim::VoxelDebrisSpawn>,
        rules: &RuleSet,
    ) {
        for spawn in spawns {
            let stable_id = spawn.object.stable_id();
            self.substrate.voxel_anims.insert(spawn.object);
            self.reveal_voxel_anim(stable_id);
            // The constructor's tail (`0x00749864..0x007498BD`) builds the
            // type's AttachedSystem at the input location, aimed at the cell
            // there (Map565730), owned by the anim, with zero target coords
            // (`0x00B1D188`) and no House, and keeps the result at +0x108.
            // RESIDUAL: off the map, Map565730 gives the shared dummy cell to
            // aim at; VERA passes no target, so the target coords stay zero.
            if let Some((system_type, origin)) = spawn.attached_system {
                let target = Self::map_coord_cell(&self.resolved_terrain, origin.x, origin.y)
                    .map(|(x, y)| crate::sim::combat::TargetKind::Cell(x, y));
                let system = self.spawn_particle_system(
                    system_type,
                    origin,
                    target,
                    Some(stable_id),
                    glam::IVec3::ZERO,
                    None,
                    rules,
                );
                if let Some(piece) = self.substrate.voxel_anims.get_mut(stable_id) {
                    piece.bind_attached_system(system);
                }
            }
        }
    }

    /// `HouseClass::IsControlledByHuman @ 0x0050B730` for `owner`'s house;
    /// false for an owner without one.
    pub fn owner_is_human(&self, owner: InternedId) -> bool {
        self.houses
            .get(&owner)
            .is_some_and(|house| house.is_controlled_by_human(self.session.game_mode_nonzero()))
    }

    /// `BuildingClass::OnConstructionComplete`'s self-heal grant
    /// (`0x00446382..0x004463B4`): a structure joins its owner's house with the
    /// type's `InfantryGainSelfHeal` (`+0x1564` → house `+0x164`) and
    /// `UnitsGainSelfHeal` (`+0x1568` → house `+0x168`). Each arm skips its add
    /// when the type's count is zero; both use a plain wrapping `add`.
    pub(crate) fn grant_house_self_heal(&mut self, stable_id: u64, rules: &RuleSet) {
        let Some((owner, infantry, units)) = self.structure_self_heal_gain(stable_id, rules) else {
            return;
        };
        if infantry == 0 && units == 0 {
            return;
        }
        if let Some(house) = self.houses.get_mut(&owner) {
            house.grant_self_heal(infantry, units);
        }
    }

    /// `BuildingClass::Limbo`'s self-heal share (`0x004459AE..0x004459CA`, the
    /// unit arm at `0x004459E0`): subtract the type's counts from the owner's
    /// house, then raise a negative count to zero.
    pub(crate) fn remove_house_self_heal(&mut self, stable_id: u64, rules: &RuleSet) {
        let Some((owner, infantry, units)) = self.structure_self_heal_gain(stable_id, rules) else {
            return;
        };
        if let Some(house) = self.houses.get_mut(&owner) {
            house.revoke_self_heal(infantry, units);
        }
    }

    /// `BuildingClass::ChangeOwner`'s self-heal share
    /// (`0x00448AC8..0x00448B04` for infantry, `0x00448B0A..0x00448B46` for
    /// units): **the old owner loses the type's counts**, and a negative result
    /// is raised to zero. Both arms first test the type's count and the
    /// building's own `+0x6E4` "actually placed on the map" byte.
    ///
    /// There is no new-owner add in that block. Natively the new house gains the
    /// counts in `ChangeOwner`'s tail (`0x00449201..0x00449223`, gated on the
    /// type's counts only). The virtual `Grand_Opening(1)` it calls at
    /// `0x00448CEF` jumps past its own add (`0x00446382..0x004463B4`) when
    /// `+0x6E4` is set (`0x00445FD0`). VERA makes the new owner's add in
    /// `grand_opening` instead, which nets the same for a placed building.
    /// RESIDUAL: a capture with `+0x6E4` clear gains the counts twice natively
    /// (opening and tail) and once in VERA. Unreachable in stock skirmish: the
    /// self-heal types are map tech buildings, opened at placement.
    ///
    /// So this function must not credit anyone, and its caller must run it
    /// with the *passed* old owner: `TechnoClass::ChangeOwner` has already
    /// written the new owner by then, which is why an earlier version that read
    /// the entity's current owner back never took the counters off the house
    /// that lost the building.
    pub(crate) fn remove_old_owner_self_heal(
        &mut self,
        stable_id: u64,
        old_owner: InternedId,
        rules: &RuleSet,
    ) {
        let Some((_, infantry, units)) = self.structure_self_heal_gain(stable_id, rules) else {
            return;
        };
        let placed = self
            .substrate
            .entities
            .get(stable_id)
            .is_some_and(|entity| entity.building_art.actually_placed());
        if !placed || (infantry == 0 && units == 0) {
            return;
        }
        if let Some(house) = self.houses.get_mut(&old_owner) {
            house.revoke_self_heal(infantry, units);
        }
    }

    /// Owner, `InfantryGainSelfHeal` and `UnitsGainSelfHeal` of a structure,
    /// or `None` for a missing entity or a non-structure.
    fn structure_self_heal_gain(
        &self,
        stable_id: u64,
        rules: &RuleSet,
    ) -> Option<(InternedId, i32, i32)> {
        let entity = self.substrate.entities.get(stable_id)?;
        if entity.category() != EntityCategory::Structure {
            return None;
        }
        let object = self.object_type(entity.type_ref(), rules)?;
        Some((
            entity.owner(),
            object.infantry_gain_self_heal,
            object.units_gain_self_heal,
        ))
    }

    /// `HouseClass::Added_To_Game @ 0x00502A80` for an object on its owner's
    /// house, priced with that house's current `Cost_Of` factors. It counts
    /// no powered center and invalidates no power; the first GrandOpening
    /// owns that invalidation.
    ///
    /// Building registration502B48..502B52 also adds GetPowerDrain44E880
    /// immediately via5018C0. Earlier Houses may query the retained totals
    /// before this House's first assessment (SOV01's Event58, for example).
    pub(crate) fn house_added_to_game(&mut self, stable_id: u64, rules: &RuleSet) {
        let Some(entity) = self.substrate.entities.get(stable_id) else {
            return;
        };
        if let Some(house) = self.houses.get_mut(&entity.owner()) {
            house.add_to_game_tracking(entity);
            if entity.category() == EntityCategory::Structure {
                let drain = power_system::building_power_drain(entity, rules, &self.interner);
                self.power_states
                    .house_mut(entity.owner())
                    .add_building_drain(drain);
            }
        }
        // With Ares: the building's store joins the House's (`0x00502B83`,
        // `sim::ares_tiberium_storage`).
        if rules.ares() {
            self.ares_storage_added_to_game(stable_id, rules);
        }
    }

    /// `HouseClass::Removed_From_Game @ 0x005025F0` for an object on its
    /// owner's house, priced like [`Self::house_added_to_game`]. Between its
    /// sidebar update and its class switch, a counted `PowersUnit=` building
    /// stops counting (`0x0050263B..0x00502776`,
    /// [`Self::powered_center_removed`]). The prefix counters precede that
    /// callback; class/type/capacity reads follow it on the same receiving House.
    /// A Building invalidates its house's power regardless of
    /// DontScore (`0x005027FA`).
    pub(crate) fn house_removed_from_game(
        &mut self,
        stable_id: u64,
        rules: &RuleSet,
        effects: FrameEffects<'_>,
    ) {
        let Some(entity) = self.substrate.entities.get(stable_id) else {
            return;
        };
        let owner = entity.owner();
        let structure = entity.category() == EntityCategory::Structure;
        if let Some(house) = self.houses.get_mut(&owner) {
            house.remove_from_game_tracking_prefix(entity);
        }
        self.powered_center_removed(stable_id, rules, effects);
        //50277B resumes after the callback prelude. Pin the original House
        // receiver, but reborrow the live object/type at this actual phase.
        if let Some(entity) = self.substrate.entities.get(stable_id)
            && let Some(house) = self.houses.get_mut(&owner)
        {
            house.remove_from_game_tracking(entity);
        }
        // With Ares: the building's store leaves the House's
        // (`0x00502801..0x00502821`, `sim::ares_tiberium_storage`).
        if rules.ares() && structure {
            self.ares_storage_removed_from_game(stable_id, owner);
        }
        if structure {
            Self::invalidate_house_power(&self.houses, &mut self.power_states, owner, false);
        }
    }

    /// Private retained House dirty bytes, shared by their represented native
    /// writers. An absent House cannot acquire derived state from a callback.
    pub(crate) fn invalidate_house_power(
        houses: &Houses,
        power_states: &mut PowerStates,
        owner: InternedId,
        radar: bool,
    ) {
        if houses.contains_key(&owner) {
            power_states.house_mut(owner).invalidate(radar);
        }
    }

    /// BuildingAI440042..44006C samples live health before the common Techno
    /// tail. Repair701410 itself leaves both House dirty bytes untouched.
    pub(super) fn sample_building_health_for_house_update(
        substrate: &mut ObjectSubstrate,
        houses: &Houses,
        power_states: &mut PowerStates,
        id: u64,
    ) {
        let owner = substrate
            .entities
            .get_mut_if(
                id,
                crate::sim::game_entity::GameEntity::building_health_sample_changes,
            )
            .and_then(|entity| {
                entity
                    .sample_building_health_for_power()
                    .then_some(entity.owner())
            });
        if let Some(owner) = owner {
            Self::invalidate_house_power(houses, power_states, owner, true);
        }
    }

    /// House4F844B..4F850C: assess dirty power, rewrite all owned Factory
    /// rates without touching timers, then refresh radar and SpySat.
    /// Numeric/order evidence: the engineer-repair native consumer packet.
    fn assess_house_derived_state(
        &mut self,
        owner: InternedId,
        rules: &RuleSet,
        effects: FrameEffects<'_>,
    ) {
        if !self.houses.contains_key(&owner) {
            return;
        }
        let require_discovery = self.houses[&owner]
            .building_services_require_discovery(self.session.game_mode_nonzero());
        #[cfg(feature = "debug-tools")]
        let debug_full_power = self.debug_flags_for(owner).infinite_power;
        let state = self.power_states.house_mut(owner);
        #[cfg(feature = "debug-tools")]
        state.set_debug_full_power(debug_full_power);
        #[cfg(feature = "debug-tools")]
        let debug_power_changed = state.take_debug_power_changed();
        let was_low_power = state.low_power();
        let assessed = power_system::assess_house_power(
            state,
            &self.substrate.entities,
            self.houses[&owner].base_projection().buildings(),
            rules,
            &self.interner,
            self.session.binary_frame(),
            require_discovery,
        );
        if assessed {
            production::refresh_factory_rates_for_house(self, rules, owner);
            // Power508DD5 compares the old/current ratio;508DDB invokes the
            // shared hold/revoke before the radar tail, only on that edge.
            let power_changed = self.power_states[&owner].low_power() != was_low_power;
            #[cfg(feature = "debug-tools")]
            let power_changed = power_changed || debug_power_changed;
            if power_changed {
                crate::sim::superweapon::update_owned_supers(self, rules, owner, effects);
            }
        }
        // House4F84F1..4F850C admits radar THEN SpySat using the same prior
        // +5779. Radar clears it before SpySat, whose Map callbacks may arm
        // it again. A silent Techno70D990 promotion never arms this byte.
        if !self.power_states[&owner].radar_recheck_pending() {
            return;
        }
        // HouseUpdate4F84FB suppresses the local tactical radar update after
        // PlayerPtr's defeat. Our retained radar is per House: in LAN/WOL only
        // that House's own defeat keeps its projection on, independently of
        // which human is this process's input player. Offline keeps native's
        // process-local gate. Source: original gamemd.exe4F84F1..4F8511.
        let viewer_defeated = if self.session.game_mode().is_network() {
            self.houses
                .get(&owner)
                .is_some_and(|house| house.is_defeated())
        } else {
            self.local_player_defeated()
        };
        if viewer_defeated {
            self.power_states
                .get_mut(&owner)
                .expect("represented House power state")
                .skip_radar_recheck();
            self.assess_house_spy_sat(owner, rules);
            return;
        }
        let buildings = self.houses[&owner].base_projection().buildings();
        let radar_assessed = power_system::assess_house_radar_projection(
            self.power_states
                .get_mut(&owner)
                .expect("represented House power state"),
            &self.substrate.entities,
            buildings,
            rules,
            owner,
            &self.interner,
            self.session.free_radar(),
            self.session.binary_frame(),
            require_discovery,
        );
        // House508F39..508F4F compares the actual process Radar flag and
        // calls SetAvailable656DF0 here, before this House's defeat gate.
        if radar_assessed && self.session.current_house() == Some(owner) {
            effects.set_tactical_radar_available(
                self,
                rules,
                power_system::has_active_radar(self.power_states.as_map(), owner),
            );
        }
        self.assess_house_spy_sat(owner, rules);
    }

    /// Append one successfully committed BuildConst Building to its owning
    /// House's native acquisition-ordered vector.
    ///
    /// gamemd-derived: `BuildingClass::Unlimbo @ 0x004411B6..0x00441223`.
    pub(crate) fn append_live_build_const(&mut self, stable_id: u64) {
        let Some(owner) = self.substrate.entities.get(stable_id).and_then(|entity| {
            (entity.category() == EntityCategory::Structure
                && entity.type_facts.build_const_eligible()
                && entity.lifecycle.object_alive()
                && !entity.lifecycle.in_limbo()
                && entity.lifecycle.cell_marked())
            .then_some(entity.owner())
        }) else {
            return;
        };
        let _appended = self
            .houses
            .get_mut(&owner)
            .is_some_and(|house| house.append_build_const(stable_id));
        #[cfg(any(test, feature = "test-support"))]
        if _appended {
            self.trace_lifecycle_for_test(LifecycleTestEvent::BuildConstAppended { stable_id });
        }
    }

    /// Stable-remove a Building pointer from the owning House's BuildConst
    /// vector before Limbo or owner transfer makes it unavailable.
    ///
    /// gamemd-derived: House pointer expiry around `0x004FBA1D` and
    /// `BuildingClass::ChangeOwner @ 0x00448260`.
    pub(crate) fn remove_build_const_from_owner(
        substrate: &ObjectSubstrate,
        houses: &mut Houses,
        stable_id: u64,
    ) {
        let Some((owner, eligible)) = substrate
            .entities
            .get(stable_id)
            .map(|entity| (entity.owner(), entity.type_facts.build_const_eligible()))
        else {
            return;
        };
        if eligible && let Some(house) = houses.get_mut(&owner) {
            house.remove_build_const(stable_id);
        }
    }

    /// Change an entity's owner through the authoritative ownership chokepoint.
    /// House counts, the `by_owner` index, and the entity owner move exactly once
    /// for every live transfer, regardless of whether capture or garrison code
    /// requested it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn change_owner(&mut self, stable_id: u64, new_owner: InternedId) {
        self.change_owner_impl(
            stable_id,
            new_owner,
            crate::rules::ruleset::RuleSet::empty_for_test(),
            None,
            FrameEffects::default(),
        );
    }

    /// Original House502D30: first matching registration, not owner-name order.
    /// Country identity remains RuleSet-owned; duplicate-Country Houses are valid.
    pub(crate) fn house_by_country_index(
        &self,
        country: crate::rules::ruleset::CountryIdx,
        rules: &RuleSet,
    ) -> Option<InternedId> {
        self.houses.order().iter().copied().find(|owner| {
            self.houses
                .get(owner)
                .and_then(|house| house.country())
                .and_then(|id| rules.country_index(self.interner.resolve(id)))
                == Some(country)
        })
    }

    /// Original House510F60 -> Scenario510ED0, otherwise502D30. Only the
    /// player selectors use the start-slot mapping; VERA extends A..H to
    /// A..AD for thirty players, with the same session-owned mapping.
    /// Executed Steam gamemd controls: trigger_all_change_house.json.
    pub(crate) fn house_by_trigger_selector(
        &self,
        selector: i32,
        rules: &RuleSet,
    ) -> Option<InternedId> {
        let players = crate::rules::native_processing::HOUSE_TYPE_PLAYER_AT_SELECTORS;
        if players.contains(&selector) {
            self.session
                .start_slot_houses()
                .get(&((selector - players.start) as u32))
                .copied()
        } else {
            let country = u16::try_from(selector).ok()?;
            self.house_by_country_index(crate::rules::ruleset::CountryIdx(country), rules)
        }
    }

    pub(crate) fn change_owner_with_rules(
        &mut self,
        stable_id: u64,
        new_owner: InternedId,
        rules: &RuleSet,
        registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        self.change_owner_impl(stable_id, new_owner, rules, registry, effects);
    }

    fn change_owner_impl(
        &mut self,
        stable_id: u64,
        new_owner: InternedId,
        rules: &RuleSet,
        registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        let Some(entity) = self.substrate.entities.get(stable_id) else {
            return;
        };
        if entity.category() != EntityCategory::Unit {
            self.change_owner_inherited(stable_id, new_owner, rules, registry, effects);
            return;
        }
        // UnitClass::ChangeOwner7463A0..7463F2 (original gamemd instructions)
        // clears its independent follower byte, recursively transfers its
        // retained peer first, restores that link/peer byte, then calls Foot.
        // An explicit continuation stack preserves this order for long chains
        // without consuming one Rust stack frame per linked Unit.
        let mut pending = Vec::new();
        let mut visited = std::collections::BTreeSet::new();
        let mut current = Some(stable_id);
        while let Some(id) = current {
            let Some(entity) = self.substrate.entities.get(id) else {
                log::warn!("UnitChangeOwner7463A0 references missing follower {id}");
                return;
            };
            if entity.category() != EntityCategory::Unit {
                log::warn!("UnitChangeOwner7463A0 references non-Unit follower {id}");
                return;
            }
            if entity.owner() == new_owner {
                break;
            }
            if !visited.insert(id) {
                // Native recursion has no completed result for this graph.
                // Retain it in storage, but diagnose this unsupported call.
                log::warn!("UnitChangeOwner7463A0 has a cyclic follower chain at {id}");
                return;
            }
            current = entity.unit_follower();
            pending.push((id, current));
            self.substrate
                .entities
                .get_mut(id)
                .unwrap()
                .set_is_unit_follower(false);
        }
        for (id, peer) in pending.into_iter().rev() {
            if !self.substrate.entities.contains(id)
                || peer.is_some_and(|peer| !self.substrate.entities.contains(peer))
            {
                // A native retained pointer would now be dangling. Do not
                // resurrect a retired object or invent its callback result.
                log::warn!("UnitChangeOwner7463A0 receiver/follower retired during callbacks");
                return;
            }
            if let Some(peer) = peer {
                self.substrate
                    .entities
                    .get_mut(id)
                    .unwrap()
                    .set_unit_follower(Some(peer));
                self.substrate
                    .entities
                    .get_mut(peer)
                    .unwrap()
                    .set_is_unit_follower(true);
            }
            self.change_owner_inherited(id, new_owner, rules, registry, effects);
        }
    }

    /// The existing inherited and Building ownership authority. Unit's
    /// subclass prefix enters here only after its follower callbacks finish.
    fn change_owner_inherited(
        &mut self,
        stable_id: u64,
        new_owner: InternedId,
        rules: &RuleSet,
        registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        let Some((old_owner, category, has_spawn_manager, build_const_eligible)) =
            self.substrate.entities.get(stable_id).map(|entity| {
                (
                    entity.owner(),
                    entity.category(),
                    entity.spawn_manager.is_some(),
                    entity.type_facts.build_const_eligible(),
                )
            })
        else {
            return;
        };
        // FootChangeOwner4DBEFB removes at the current cell before its
        // Techno delegate, including the same-owner refusal at7014A0.
        self.remove_unit_sensors_at_current(stable_id, rules, registry);
        if old_owner == new_owner {
            // Foot4DBFB7 restores the current owner's circle on failure;
            // it does not replace LastMapCoords in this arm.
            self.add_unit_sensors_at_current(stable_id, rules, registry);
            return;
        }
        // `BuildingClass::ChangeOwner` first (`0x00448277..0x0044828E`): a
        // building changing hands loses its bomb unless it is
        // `CanBeOccupied=`.
        // Ares hook448277 (100163B0) first kicks out a Hospital's or
        // Armory's first passenger (BuildingExt::KickOutHospitalArmory
        // 10012920), with the old owner still in place.
        if rules.ares() && category == EntityCategory::Structure {
            self.ares_kick_out_hospital_armory(stable_id, rules, registry, effects);
        }
        // It then takes the building out of its Prism network unless it is
        // a `ToAllies` supporter whose network stays allied, and then
        // forgets its radar jammers.
        if rules.ares()
            && category == EntityCategory::Structure
            && self.ares_prism_change_owner(stable_id, new_owner, rules)
        {
            self.clear_registered_jammers(stable_id);
        }
        // Ares BuildingClass_ChangeOwner_PrismForwardAndLeaveBomb (100163B0)
        // always resumes at 0x448293, past the defuse: a captured building
        // keeps its bomb.
        if !rules.ares()
            && category == EntityCategory::Structure
            && let Some(entity) = self.substrate.entities.get(stable_id)
            && !self
                .interner
                .object_type(entity.type_ref(), rules)
                .is_some_and(|object| object.can_be_occupied)
        {
            Self::bomb_defuse(
                &mut self.substrate,
                &mut self.bombs,
                &mut self.sound_events,
                stable_id,
            );
        }
        // Ares ChangeOwnership_SensorArrayA10016CA0 (hook448B70) removes an
        // active sensor array for the old owner before the gap removal.
        if rules.ares() && category == EntityCategory::Structure {
            self.ares_sensor_array_dispatch(stable_id, false, rules, registry);
        }
        if category == EntityCategory::Structure {
            //448260: gap removal precedes ordinary sight release and owner
            //swap. This order differs from Techno Limbo's sight-then-gap.
            // `ReReveal(0, 0, 0, 0)` (`0x00448BD9`) releases the old owner's
            // sight only: what a `RevealToAll=` opening showed the current
            // house stays.
            Self::remove_building_gap(
                &self.interner,
                &mut self.fog,
                &self.house_alliances,
                &mut self.substrate,
                &self.houses,
                &self.resolved_terrain,
                stable_id,
            );
            self.release_object_sight_with_context(stable_id, UninitContext::new(rules, None));
            // Original4483A6 clears PrimaryFactory before the old-house
            //teardown.448C69 initializes it after the delegated owner swap.
            self.production.clear_primary_factory(stable_id);
        }
        // Active YR chain: BuildingClass::ChangeOwner (0x00448260) delegates
        // to TechnoClass::ChangeOwner (0x007014A0), which moves the house
        // counts (`house_tracking`) below.

        // `BuildingClass::ChangeOwner @ 0x004482AA..0x004482F9`, still on the
        // OLD owner: a `MultiplayPassive` old owner and a non-zero
        // `ProduceCashStartup` credit the NEW owner and arm the ProduceCash
        // timer (oil derricks). Runs ahead of the Techno owner swap like the
        // native, before the BuildConst/count moves below.
        crate::sim::credit_income::produce_cash_on_owner_change(
            &self.interner,
            &self.session,
            &mut self.substrate,
            &mut self.houses,
            stable_id,
            old_owner,
            new_owner,
            rules,
        );
        // Ares 3.0 10015A20 and 10015A60 (hooks 0x00448312, 0x00448D95,
        // before and after the owner swap): the new owner's spy bit goes
        // (`sim::spy_infiltration::DisplayProductionTo`); nothing re-adds it
        // between the two.
        if rules.ares()
            && let Some(building) = self.substrate.entities.get_mut(stable_id)
        {
            building.ares.display_production_to.remove(new_owner);
        }
        // Building4484AF precedes the delegated Techno owner transfer.
        self.enable_building_after_owner_change(stable_id, rules);
        // `0x00448559..0x004486C8`: the objects docked at a building go along
        // with it or are sent off.
        let taken_along = if category == EntityCategory::Structure {
            self.take_docked_along_on_owner_change(stable_id, new_owner, rules, registry, effects)
        } else {
            Vec::new()
        };
        // `0x004486DF..0x00448701`: the building's own factory is abandoned
        // for its old owner.
        if category == EntityCategory::Structure {
            crate::sim::production::detach_building_factory(self, rules, stable_id, effects);
        }
        // gamemd-derived: `BuildingClass::ChangeOwner @ 0x00448260` removes
        // this pointer from the old House BuildConst vector before delegating
        // the Techno owner swap, then appends it to the new House tail.
        if build_const_eligible {
            Self::remove_build_const_from_owner(&self.substrate, &mut self.houses, stable_id);
        }
        if category == EntityCategory::Structure {
            self.houses.leave_house_base_lists(stable_id, old_owner);
            // Ares BuildingClass_ChangeOwnership_Remove_Academy (hook
            // 0x00448AB2 -> 10023690) follows the House+68 removal.
            if rules.ares() {
                self.update_ares_academy_membership(stable_id, false, rules);
            }
        }
        // TechnoClass::ChangeOwner (`0x007014B9..0x007014CF`): the local
        // player's selected object is deselected first (vt+0x150, every
        // Techno class's `ObjectClass::Deselect @ 0x005F44A0`).
        if self.session.current_house() == Some(old_owner) {
            self.object_deselect(stable_id);
        }
        // Ares7014D5 ->10049FB0 unjams the object's radar jammer, then
        //10049FD7 displays the old owner's queued sum before
        // target/destination callbacks and the actual owner store.
        if rules.ares() {
            self.unjam_all(stable_id);
            self.flush_bounty_display(stable_id, rules, effects, true);
        }
        // Original7014DB/7014E9 dispatch the class target and destination
        // setters, then70151A clears Archive and70156E queues Guard. All run
        // on the OLD house, before SpawnManager and the701735 owner swap.
        // The late70182F/70183B setters remain below on the new house.
        use crate::sim::mission::{MissionId, MissionType};
        let entity = self.substrate.entities.get(stable_id).unwrap();
        let current = entity.mission.current().known();
        let unit_deploying = category == EntityCategory::Unit
            && entity.mission_leaf.as_unit().is_some_and(|leaf| {
                leaf.deploy_begin_active() != 0 || leaf.deploy_reverse_active() != 0
            });
        let simple_deployer_unloading = category == EntityCategory::Unit
            && current == Some(MissionType::Unload)
            && self
                .object_type(entity.type_ref(), rules)
                .is_some_and(|object| object.is_simple_deployer);
        let _ = self.assign_target_represented(stable_id, None, rules, registry, effects);
        self.assign_null_destination(stable_id, rules, None, effects);
        if !unit_deploying && let Some(entity) = self.substrate.entities.get_mut(stable_id) {
            entity.set_archive_target(None);
        }
        // VERA deviation from gamemd (#3593): native queues this Guard on a
        // war factory still letting its product out, too. The building is
        // ready at once (`+0x6DD`), so Guard replaces Unload: a product
        // captured before the door opens never leaves the bay, and one already
        // driving out leaves the door open behind it. Keeping Unload lets the
        // product out for the new owner and closes the door; the `0x007017CE`
        // check in `change_owner_mission_half` already skips the idle reset.
        // RESIDUAL: in the one frame between `exit_produced_object` and the
        // Unload commit (Unload only queued), a capture still strands the
        // product as in gamemd: the `0x007017CE` tail reads the current
        // mission only. At most once per product.
        let factory_unloading = self.weapons_factory_unloading(stable_id, rules);
        if current != Some(MissionType::Selling) && !simple_deployer_unloading && !factory_unloading
        {
            // `Queue_Mission(Guard, 1)`: the queue write, then Ready_To_Commence
            // (`+0x200`) and Commence (`+0x1EC`).
            let _ = self.mission_queue_exact(
                stable_id,
                MissionId::from_known(MissionType::Guard),
                1,
                self.session.binary_frame(),
                &crate::sim::mission::authority::LiveReadyInputProvider { rules },
            );
        }

        // `TechnoClass::ChangeOwner` calls `SpawnManagerClass::Kill_All_Spawns`
        // before the house swap: a mind-controlled V3/Dreadnought/Boomer loses
        // the pool it built for its old owner, and a Carrier's airborne
        // Hornets crash. The children are destroyed while still
        // attributed to the previous house. The owner is still alive here, so
        // the slots re-arm with a zero regen wait and the new owner's pool is
        // rebuilt on the next manager pass.
        if has_spawn_manager {
            crate::sim::spawn_manager::kill_all_spawns_with_context(
                self,
                stable_id,
                UninitContext::new(rules, registry).with_effects(effects),
            );
        }
        // Techno701585 -> Planning638840 removes this actor's path before
        // the house swap. Already generated command events remain queued.
        self.planning_change_owner(stable_id);
        // Techno70158A..7015E6: Removed_From_Game on the old house (not in
        // limbo), then Remove_Tracking from it and Add_Tracking to the new.
        let on_map = self
            .substrate
            .entities
            .get(stable_id)
            .is_some_and(|entity| !entity.lifecycle.in_limbo());
        if on_map {
            self.house_removed_from_game(stable_id, rules, effects);
        }
        //7015A8 calls RecordTheKill(NULL) while the old owner is still
        //installed, then7015D2 adds CostOf(oldHouse) to the new owner's
        //score even when DontScore suppressed RecordTheKill itself.
        self.record_the_kill(
            stable_id,
            crate::sim::combat::KillSource::Techno(None),
            crate::sim::combat::KillCallback::OwnerChange,
            UninitContext::new(rules, registry).with_effects(effects),
        );
        let cost = self
            .substrate
            .entities
            .get(stable_id)
            .and_then(|entity| self.object_type(entity.type_ref(), rules))
            .map_or(0, |object| self.cost_of(old_owner, object, rules));
        if let Some(house) = self.houses.get_mut(&new_owner) {
            house.economy_mut().add_score(cost);
        }
        #[cfg(feature = "phobos")]
        self.phobos_tracking_change_owner(stable_id, new_owner);
        // 7015E6 adds the object to its new House before the actor's owner store.
        HouseTracking::transfer_registration(
            &mut self.substrate,
            &mut self.houses,
            stable_id,
            new_owner,
        );
        // Ares3.0 ChangeOwner7015EB ->1004E7F0 follows the two tracking
        // calls and precedes both the capture stats and owner pointer store.
        // Buildings retain their own existing44936E/449379 recheck tail.
        if rules.ares()
            && category != EntityCategory::Structure
            && self
                .substrate
                .entities
                .get(stable_id)
                .is_some_and(|entity| {
                    rules.is_ares_prerequisite_alternate(
                        entity.category().into(),
                        self.interner.resolve(entity.type_ref()),
                    )
                })
        {
            self.houses.request_house_tech_tree_recheck(old_owner);
            self.houses.request_house_tech_tree_recheck(new_owner);
        }
        let old_house = self.houses.index_of(old_owner);
        if let Some(entity) = self.substrate.entities.get(stable_id)
            && let Some(house) = self.houses.get_mut(&new_owner)
        {
            //701607..70164D: DontScore suppresses this captured-object
            //count, not the preceding old-House price addition.
            if !entity.tracking_facts().dont_score() {
                house.stats_mut().record_kill(category, old_house);
            }
        }
        //701674 Mark(UP),70D4A0 detach and701691 Mark(DOWN) all precede
        //the owner store. PlaceDown's Cell discovery therefore observes the
        //old House and can dirty its radar as well as its power.
        let mark_context = UninitContext::new(rules, registry).with_effects(effects);
        if on_map {
            self.unmark_entity_remove(stable_id, mark_context);
        }
        // `TechnoClass::ChangeOwner` runs the live-detach targeting sweep next,
        // before the house swap: everything shooting at this object is released
        // while the object still belongs to its old house. Engineer capture and
        // garrison transfer both come through here, so a squad that was firing
        // at a building stops the instant the building changes hands instead of
        // shooting at what is now its own structure.
        self.stop_all_targeting_on_detach(stable_id, rules, registry, effects);
        if on_map {
            self.mark_entity_put(stable_id, mark_context);
        }
        //Techno701701..719 removes from the old owner using the retained
        //Cell. The same Cell survives the owner write for701774..780.
        let spatial_threat_cell = self.spatial_threat_before_owner_change(stable_id, rules);
        // Techno70172F: `ReReveal(0, 0, 0, 0)` before the owner store takes
        // the sight off every map the old owner's reveal wrote. A building
        // released it at 448BD9 and an object in limbo at its Limbo, so for
        // them the cleared latch makes it a no-op.
        self.release_object_sight_with_context(
            stable_id,
            UninitContext::new(rules, registry).with_effects(effects),
        );
        self.substrate.entities.change_owner(stable_id, new_owner);
        #[cfg(feature = "phobos")]
        self.phobos_attach_effects_on_owner_change(stable_id, old_owner, new_owner, rules);
        self.ownership_changed_since_output = true;
        self.spatial_threat_after_owner_change(stable_id, spatial_threat_cell, rules);
        if category == EntityCategory::Structure {
            self.houses
                .move_house_base_tracking(stable_id, old_owner, new_owner);
        }
        // `BuildingClass::ChangeOwner @ 0x00448723` marks every transferred
        // building HasBeenCaptured (+0x6E3); survivors read it at death. Its
        // repair stops without a sound (`+0x6E8 = 0`, `0x00448CE8`).
        if category == EntityCategory::Structure
            && let Some(entity) = self.substrate.entities.get_mut(stable_id)
        {
            entity.building.has_been_captured.mark();
            entity.building.repairing.stop_on_capture();
        }
        // `0x00448C6E..0x00448C94`, after the owner swap: the old house
        // records the building it lost (House+54E0), and the new house
        // forgets it if it had lost it before.
        if category == EntityCategory::Structure {
            if let Some(house) = self.houses.get_mut(&old_owner) {
                house.record_lost_building(stable_id);
            }
            if let Some(house) = self.houses.get_mut(&new_owner) {
                house.forget_lost_building(stable_id);
            }
            // `0x00448C9A..0x00448CD6`: a Construction Yard leaving a human
            // player (`0x0050B6F0`) cancels that player's current placement.
            if self
                .substrate
                .entities
                .get(stable_id)
                .and_then(|entity| self.object_type(entity.type_ref(), rules))
                .is_some_and(|object| object.construction_yard)
                && Self::is_human_player(&self.session, &self.houses, old_owner)
            {
                self.lifecycle_outputs
                    .emit(LifecycleOutput::ConstructionYardCaptured { owner: old_owner });
            }
        }
        // A factory leaves the old house's counter (Recount, `0x0044870E`)
        // and joins the new one's (IncrementFactoryCount, `0x00448CDD`),
        // whether it is in limbo or not.
        if let Some(entity) = self.substrate.entities.get(stable_id) {
            HouseTracking::transfer_factory(&mut self.houses, entity, old_owner, new_owner);
        }
        // A Helipad's docks leave the old house's AirportDocks
        // (`0x00448B4C..0x00448B6A`) and join the new one's
        // (`0x00449229..0x00449245`), whether it has opened or not.
        if category == EntityCategory::Structure
            && let Some(docks) = self
                .substrate
                .entities
                .get(stable_id)
                .and_then(|entity| self.object_type(entity.type_ref(), rules))
                .filter(|object| object.helipad)
                .map(|object| object.number_of_docks)
        {
            for (owner, delta) in [(old_owner, docks.wrapping_neg()), (new_owner, docks)] {
                if let Some(house) = self.houses.get_mut(&owner) {
                    house.add_airport_docks(delta);
                }
            }
        }
        // A hospital's or machine shop's self-heal counts leave the old house
        // here (`0x00448AC8..0x00448B04`, `0x00448B0A..0x00448B46`, each arm
        // gated on the type's count and the building's own `+0x6E4` byte). The
        // new house gains them from the `Grand_Opening(1)` below, standing in
        // for native's tail add (see `remove_old_owner_self_heal`), not from
        // this block, so the counters move exactly once.
        if category == EntityCategory::Structure {
            self.remove_old_owner_self_heal(stable_id, old_owner, rules);
        }
        // Techno701735..701751 writes the owner then recomputes only +41A.
        // A former current-house object's +41B history survives the transfer.
        if let Some(entity) = self.substrate.entities.get_mut(stable_id) {
            entity
                .discovery
                .classify_owner(self.session.current_house() == Some(new_owner));
        }
        // Techno701757..70178E: Added_To_Game on the new house (not in limbo).
        if on_map {
            self.house_added_to_game(stable_id, rules);
        }
        // TechnoChangeOwner7017A0 clears only the trigger-held original
        // House; the controlling House+2CC survives an ordinary capture.
        if let Some(entity) = self.substrate.entities.get_mut(stable_id) {
            entity
                .mind_control
                .clear_house_original_owner_on_owner_change();
        }
        if build_const_eligible && let Some(house) = self.houses.get_mut(&new_owner) {
            house.append_build_const(stable_id);
        }
        if category == EntityCategory::Structure {
            self.join_house_base_lists(stable_id, old_owner, new_owner, rules);
            // Ares BuildingClass_ChangeOwnership_Add_Academy (hook 0x004491D5
            // -> 10023650) follows the new House+68 append.
            if rules.ares() {
                self.update_ares_academy_membership(stable_id, true, rules);
            }
        }
        // `TechnoClass::ChangeOwner` closes with the mission half (the
        // `+0x484` call at 0x00701849 reads the NEW owner's
        // IsControlledByHuman).
        self.change_owner_mission_half(stable_id, rules, effects);
        // Techno70187B: `UpdateReveal(0, 0, 0, 0, 0)` closes the Techno
        // owner change for an object out of limbo (7017C0 skips the tail for
        // one in limbo): its sight opens where it stands, on the maps the new
        // owner's reveal writes. A building's own tail follows (448BE8).
        //
        // RESIDUAL: Building448D83 reveals once more when the new owner is
        // the human player (IsHumanPlayer50B6F0). The latch 70187B set makes
        // that a no-op for a placed building; one captured in limbo would
        // natively open its sight there. No VERA producer captures a building
        // in limbo.
        if self
            .substrate
            .entities
            .get(stable_id)
            .is_some_and(|entity| !entity.lifecycle.in_limbo())
        {
            self.update_object_sight_with_context(
                stable_id,
                0,
                None,
                UninitContext::new(rules, registry).with_effects(effects),
            );
        }
        if category == EntityCategory::Structure {
            // Ares ChangeOwnership_SensorArrayB10016CD0 (hook448C3E) adds the
            // array for the new owner before448C69's primary factory.
            if rules.ares() {
                self.ares_sensor_array_dispatch(stable_id, true, rules, registry);
            }
            crate::sim::production::initialize_factory_primary(self, rules, stable_id);
            //448CEF: Grand_Opening(1) also runs on an already placed
            //building; its6E4 gate prevents repeating first-opening slots.
            self.grand_opening(stable_id, true, false, rules, None, effects);
        }
        // `FootClass::ChangeOwner @ 0x004DBF13..0x004DBF32`: a Foot given to
        // a human house leaves its team.
        if category != EntityCategory::Structure
            && self
                .houses
                .get(&new_owner)
                .is_some_and(|house| house.is_human())
        {
            self.leave_team(stable_id, false, rules, effects);
        }
        self.foot_neighbors_after_owner_change(stable_id, rules);
        // Foot4DBF81 samples the live type, new owner and current cell only
        // after Techno/leave-team/history callbacks. High flight keeps +55C.
        self.add_unit_sensors_at_current(stable_id, rules, registry);
        self.reapply_building_gap_after_owner_change(stable_id, rules);
        self.relink_docked_after_owner_change(stable_id, &taken_along, rules, effects);
        // Building449267/449284: old House then new House, after lists,
        // primary and opening moved. Literal BuildCat0 selects the yard's
        // Building slot; Defense has no extra capture callback.
        if category == EntityCategory::Structure
            && let Some(factory_category) = self
                .substrate
                .entities
                .get(stable_id)
                .and_then(|entity| self.object_type(entity.type_ref(), rules))
                .and_then(crate::sim::production::factory_category_for_building)
        {
            production::update_factory_queue(self, rules, old_owner, factory_category, effects);
            production::update_factory_queue(self, rules, new_owner, factory_category, effects);
        }
        // Building4492D7..449368: the computer's captured-building sale is
        // after both factory queue updates and before the house rechecks.
        if category == EntityCategory::Structure {
            production::sell_after_owner_change(self, rules, stable_id, registry, effects);
        }
        //44936E/449379: both houses' retained1FC asks their next House tail.
        if category == EntityCategory::Structure {
            self.houses.request_house_tech_tree_recheck(old_owner);
            self.houses.request_house_tech_tree_recheck(new_owner);
        }
    }

    /// `BuildingClass::ChangeOwner @ 0x00448260`'s docked objects
    /// (`0x00448559..0x004486C8`), before the building's own owner swap. Each
    /// radio slot is read afresh, since the transmits on the way change them.
    ///
    /// A Foot (`AbstractFlags & 4`, `0x004485A2`) that answers NEED_TO_MOVE
    /// (`0x13`) with ROGER changes owner first (vt+0x3D4, `0x00448663`) when
    /// the building is a `WeaponsFactory=` or the Foot is at its dock
    /// ([`Self::docked_at_dock_coord`]). Its tether (`+0x418`) is kept for
    /// [`Self::relink_docked_after_owner_change`].
    ///
    /// Any other contact gets RUN_AWAY (`0x17`), then OVER_OUT (`3`). A
    /// contact that is not a Foot is sent both as a null target
    /// (`0x004485A8`), which the transmit resolves to the building's first
    /// contact on each send.
    ///
    /// A refinery's dock coordinate is the cell beside its pad
    /// ([`crate::sim::movement::navcom::building_dock_cell`]), so a miner
    /// unloading on the pad is sent off.
    fn take_docked_along_on_owner_change(
        &mut self,
        building: u64,
        new_owner: InternedId,
        rules: &RuleSet,
        registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> Vec<(u64, bool)> {
        use crate::sim::radio::{RadioMessage, RadioPayload, RadioResponse, transmit};
        let mut taken = Vec::new();
        let Some((capacity, weapons_factory)) =
            self.substrate.entities.get(building).map(|entity| {
                (
                    entity.radio_contacts.capacity(),
                    self.object_type(entity.type_ref(), rules)
                        .is_some_and(|object| object.weapons_factory),
                )
            })
        else {
            return taken;
        };
        for slot in 0..capacity {
            let Some(contact) = self
                .substrate
                .entities
                .get(building)
                .and_then(|entity| entity.radio_contacts.slot(slot))
            else {
                continue;
            };
            let Some(foot) = self
                .substrate
                .entities
                .get(contact)
                .map(|entity| entity.category() != EntityCategory::Structure)
            else {
                continue;
            };
            if !foot {
                for message in [RadioMessage::RunAway, RadioMessage::Break] {
                    crate::sim::radio::transmit_to_contact(self, building, message, rules, effects);
                }
                continue;
            }
            let roger = transmit(
                self,
                building,
                contact,
                RadioMessage::NeedToMove,
                RadioPayload::default(),
                rules,
                effects,
            ) == RadioResponse::Roger;
            if roger && (weapons_factory || self.docked_at_dock_coord(building, contact, rules)) {
                let tethered = self
                    .substrate
                    .entities
                    .get(contact)
                    .is_some_and(|entity| entity.tether.partner().is_some());
                self.change_owner_impl(contact, new_owner, rules, registry, effects);
                taken.push((contact, tethered));
            } else {
                for message in [RadioMessage::RunAway, RadioMessage::Break] {
                    transmit(
                        self,
                        building,
                        contact,
                        message,
                        RadioPayload::default(),
                        rules,
                        effects,
                    );
                }
            }
        }
        taken
    }

    /// Whether `contact`'s coordinate (vt+0x48, `0x00448606`) lies within
    /// `0x3F` leptons (Distance3D, `0x00448644`) of `building`'s dock
    /// coordinate for it (GetDockCoord vt+0xA8, `0x004485F5`).
    fn docked_at_dock_coord(&self, building: u64, contact: u64, rules: &RuleSet) -> bool {
        let terrain = self.resolved_terrain.as_ref();
        let Some(dock) = crate::sim::movement::navcom::building_dock_coordinate(
            &self.substrate.entities,
            building,
            Some(contact),
            terrain,
            rules,
            &self.interner,
        ) else {
            return false;
        };
        self.substrate.entities.get(contact).is_some_and(|entity| {
            let at = crate::sim::movement::ground_pose::object_get_coords(entity, terrain);
            crate::util::native_x87::distance_3d_leptons(
                [at.x, at.y, at.z],
                [dock.x, dock.y, dock.z],
            ) <= 0x3F
        })
    }

    /// `BuildingClass::ChangeOwner`'s re-link (`0x00449289..0x004492D7`),
    /// after the owner swap: HELLO (`2`) to each object taken along, then,
    /// when that object was tethered, the tether set on the building
    /// (`0x004492B7`) and on the object (`0x004492C3`).
    fn relink_docked_after_owner_change(
        &mut self,
        building: u64,
        taken: &[(u64, bool)],
        rules: &RuleSet,
        effects: FrameEffects<'_>,
    ) {
        for &(contact, tethered) in taken {
            crate::sim::radio::transmit(
                self,
                building,
                contact,
                crate::sim::radio::RadioMessage::Hello,
                crate::sim::radio::RadioPayload::default(),
                rules,
                effects,
            );
            if tethered {
                if let Some(entity) = self.substrate.entities.get_mut(building) {
                    entity.tether.attach(contact);
                }
                if let Some(entity) = self.substrate.entities.get_mut(contact) {
                    entity.tether.attach(building);
                }
            }
        }
    }

    /// The mission half of `TechnoClass::ChangeOwner @ 0x007014A0`, every
    /// class. The early setters/Guard queue are inline before the house swap
    /// in `change_owner_impl`; this consumer handles only the new-house tail:
    /// - `0x007014D5..0x0070151A`: `Assign_Target(0)` (`+0x3C8`),
    ///   `Assign_Destination(0, 1)` (`+0x480` at `0x007014E9`; a Drive/Ship
    ///   Unit's is the Unit setter, [`Self::assign_null_destination`]), and
    ///   the ArchiveTarget (`+0x218`) cleared unless a Unit is deploying
    ///   (`0x00746DB0`, the `+0x6E1`/`+0x6E2` latches);
    /// - `0x00701524..0x0070156E`: `Queue_Mission(Guard, commence_now = 1)`
    ///   (`+0x1E8` = `MissionClass::Queue_Mission @ 0x005B35E0`) unless current
    ///   is Selling (0x13), or a Unit whose type is `IsSimpleDeployer`
    ///   (`UnitType+0xE13`) is in Unload; a ready object commits Guard on the
    ///   spot. VERA also skips it for a `WeaponsFactory=` building in Unload,
    ///   so a captured factory still lets its product out (#3593);
    /// - `0x00701793..0x007017BA`, after the `+0x21C` house swap: a Rescue
    ///   (0x15) current or queued mission becomes `Assign_Mission(Guard)`;
    /// - `0x007017C0..0x00701849`, unless in limbo (`+0x81`), a
    ///   `WeaponsFactory=` building unloading, or in radio contact with a
    ///   `WeaponsFactory=` building (`BuildingType+0x16BD`, the war-factory
    ///   exit link): `Assign_Destination(0, 1)` (`0x0070182F`),
    ///   `Assign_Target(0)` and `Enter_Idle_Mode(0, 1)` (`+0x484`), which
    ///   reads the NEW owner ([`enter_idle_mode`]):
    ///   - a war or chrono miner takes the Unit leaf's harvester arm
    ///     (`Simulation::unit_enter_idle_mode`): Harvest for the new owner,
    ///     Guard when that owner is human and the miner stands off ore, and
    ///     nothing while in radio contact (a miner docked at its refinery) or
    ///     while the Guard above is still only queued (a miner caught
    ///     mid-track);
    ///   - any other Unit or Infantry takes its class leaf, Unit
    ///     `0x00738970` or Infantry `0x0051CBA0`;
    ///   - a Building (`0x0044D6A0` with `initial = 0`) calls `0x00447780(1)`
    ///     and `Queue_Mission(Guard, 0)`.
    ///
    /// Nothing here clears an attack-move's MegaMission (`Foot+0x5C4`). The
    /// Enter_Idle_Mode above asks RefreshMegaMission
    /// ([`Simulation::foot_refresh_mega_mission`]), which resumes the order
    /// when the object had found a target on the way or Guard was committed
    /// on the spot; otherwise the order ends there. A released object goes
    /// on to its MegaDestination for its old owner; CaptureUnit resets a
    /// captive's orders to Guard afterwards (`0x00471EA5`), which drops the
    /// resumed NavCom but keeps the MegaMission.
    ///
    /// Callers: engineer capture and garrison transfer, and mind control's
    /// CaptureUnit and FreeUnit. No stock miner is ever mind-controlled: HARV,
    /// CMIN and SMIN are `ImmuneToPsionics=yes`.
    ///
    /// RESIDUAL: no stock aircraft can be captured, so the Aircraft
    /// Enter_Idle_Mode (`0x004176F0`) here is dormant.
    ///
    /// The tail (`0x0070184F..0x0070187B`): a radar-registered object
    /// (`+0x423`) calls `UnregisterFromRadar` (vt+0x498, `0x0070CCC0`) and
    /// `RegisterOnRadar` (vt+0x494, `0x0070CC90`), which the client radar
    /// tracker does when it sees the owner change
    /// (`render/radar/tracker.rs`, `registration_identity_changed`); then
    /// `UpdateReveal(0, 0, 0, 0, 0)` (vt+0x488, `0x0070AF50`), ported in
    /// `change_owner_inherited`.
    ///
    /// `+0x484` census (`search_instructions CALL [+0x484]`), the sites a
    /// miner can reach besides Move arrival, this owner change and the depot
    /// exit, with their gates:
    /// - `DriveLocomotionClass::Stop_And_Scatter @ 0x004B48BE` → `+0x484(0,1)`
    ///   after `Stop_Moving` when the NavQueue is non-empty. Not run by VERA:
    ///   VERA scatter is UNCHECKED; natively a human-parked Guard miner
    ///   scattered on ore would re-queue Harvest through this call.
    /// - `FootClass::Queue_Navigation_List @ 0x004DA0E0` → `+0x484(0,1)` at
    ///   `0x004DA1A6` when NavCom == 0, Get_Mission == Guard and contact 0 is
    ///   not a WeaponsFactory building ([`Simulation::queue_navigation_list`]).
    ///   Its callers are ExitObject's Infantry post (`0x00444DAC`) and the
    ///   Unit setter's WeaponsFactory arm (`0x00742E28`,
    ///   `Simulation::unit_factory_exit_arm`).
    /// - `FootClass::Check_Destination_Is_UnitRepair_Dock @ 0x004DBA15` →
    ///   `+0x484(0, !depot-contact)` when NavCom == 0 && TarCom == 0
    ///   (virtual slot; miner reachability unestablished; VERA's
    ///   `track_navigation_gate`).
    /// - `FootClass::ReceiveDamage @ 0x004D74C7`, gated on
    ///   `MissionControl[current].NoThreat && !Zombie` (retail `[Harmless]`)
    ///   for a teamless Foot hit by a source; the damage receiver
    ///   (`combat::world_receiver`) calls it.
    fn change_owner_mission_half(
        &mut self,
        stable_id: u64,
        rules: &RuleSet,
        effects: FrameEffects<'_>,
    ) {
        use crate::sim::mission::{MissionId, MissionType};
        let Some(entity) = self.substrate.entities.get(stable_id) else {
            return;
        };
        let factory_unloading = self.weapons_factory_unloading(stable_id, rules);
        let in_limbo = entity.lifecycle.in_limbo();
        let now = self.session.binary_frame();
        let rescue = self.substrate.entities.get(stable_id).is_some_and(|e| {
            e.mission.current().known() == Some(MissionType::Rescue)
                || e.mission.queued().known() == Some(MissionType::Rescue)
        });
        if rescue {
            let _ = self.substrate.mission_assign_exact(
                stable_id,
                MissionId::from_known(MissionType::Guard),
                now,
            );
        }
        if in_limbo || factory_unloading {
            return;
        }
        let in_factory_contact = self.substrate.entities.get(stable_id).is_some_and(|e| {
            e.radio_contacts
                .iter_live()
                .any(|other| self.is_weapons_factory(other, rules))
        });
        if in_factory_contact {
            return;
        }
        self.assign_null_destination(stable_id, rules, None, effects);
        let _ = self.assign_target_represented(stable_id, None, rules, None, effects);
        enter_idle_mode(self, stable_id, rules, None, effects);
    }

    /// A `WeaponsFactory=` building whose current mission is Unload: one
    /// still letting its product out of the bay.
    fn weapons_factory_unloading(&self, stable_id: u64, rules: &RuleSet) -> bool {
        use crate::sim::mission::MissionType;
        self.substrate
            .entities
            .get(stable_id)
            .is_some_and(|entity| entity.mission.current().known() == Some(MissionType::Unload))
            && self.is_weapons_factory(stable_id, rules)
    }

    /// Restore externally-derived cache fields after validated snapshot
    /// identity fixup and substrate re-registration.
    ///
    /// The caller must provide the same map/rules data that was used to initialize
    /// the original simulation. Cache fields were `#[serde(skip)]`'d and are at
    /// their Default values after deserialization. The caller must first run
    /// `restore_after_snapshot_load`, which resolves stable-ID references and
    /// rebuilds registry, LogicVector-membership, and CellClass-list caches.
    ///
    /// Overlay, bridge, and navigation authority are restored separately by
    /// `restore_map_authority_after_snapshot_load` once rules and the overlay
    /// registry are bound. Rule animation lists are re-interned from names:
    /// an outgoing simulation's numeric IDs do not belong to this saved world.
    pub(crate) fn rebuild_caches_after_load(
        &mut self,
        mut resolved_terrain: ResolvedTerrainGrid,
        terrain_speed_config: terrain_speed::TerrainSpeedConfig,
        rules: &RuleSet,
    ) {
        resolved_terrain.bind_shared_cell_dummy(self.shared_cell_dummy.clone());
        // Restore externally-derived data only. Substrate caches are rebuilt
        // transactionally by `restore_after_snapshot_load` before this call.
        // The supplied map grid predates runtime Terrain lifecycle changes, so
        // serialized Terrain objects must overwrite that derived projection.
        // Clear the map's derived projection, including cells outside saved
        // anchors. CellLoad483B9F restores its own heads independently of
        // current Type geometry or whether an instance ever had a footprint.
        let projected_cells: Vec<_> = resolved_terrain
            .cells()
            .iter()
            .filter(|cell| cell.terrain_object_occupation.is_some())
            .map(|cell| (cell.rx, cell.ry))
            .collect();
        for cell in projected_cells {
            resolved_terrain.set_terrain_object_occupation(cell, None);
        }
        // RecalcZone483C80 selects the first Terrain in saved cell order.
        // Replaying storage order would select the wrong surviving mask.
        for &cell in self.terrain_objects.cell_index().keys() {
            self.terrain_objects
                .project_cell_occupation(&mut resolved_terrain, cell);
        }
        // VERA terrain deformation follows the saved rules, as on a new map.
        resolved_terrain.set_terrain_deformation(rules.combat_damage.terrain_deformation);
        self.resolved_terrain = Some(resolved_terrain);
        self.terrain_speed_config = terrain_speed_config;
        self.resolve_rule_animation_lists(rules);
    }

    /// Rebuild LogicClass membership flags from the restored active order.
    ///
    /// `+0x98` is not serialized (native does not round-trip it); vector presence
    /// is authoritative: RegisterObject sets it after its insert (`0x0055BAC6`)
    /// and UnregisterObject clears it after its removal (`0x0055BB27`), so the
    /// saved order determines it. Idempotent — safe to call after any load.
    /// It takes no load arguments, so save/load membership is unit-testable.
    pub fn rebuild_logic_membership(&mut self) {
        for kind in ObjectKind::ALL {
            match kind {
                ObjectKind::Entity => {
                    for entity in self.substrate.entities.values_mut() {
                        entity.in_logic_vector.mark(false);
                    }
                }
                ObjectKind::Anim => {
                    for anim in self.substrate.anims.values_mut() {
                        anim.mark_logic_membership(false);
                    }
                }
                ObjectKind::VoxelAnim => {
                    for debris in self.substrate.voxel_anims.values_mut() {
                        debris.mark_logic_membership(false);
                    }
                }
                ObjectKind::Spotlight => {
                    for light in self.substrate.spotlights.values_mut() {
                        light.mark_logic_membership(false);
                    }
                }
                ObjectKind::ParticleSystem => {
                    for (_, system) in self.substrate.particle_systems.iter_mut() {
                        system.mark_logic_membership(false);
                    }
                }
                ObjectKind::Terrain => self.terrain_objects.clear_logic_memberships(),
                ObjectKind::Projectile => {
                    for (_, projectile) in self.projectiles.iter_mut() {
                        projectile.mark_logic_membership(false);
                    }
                }
                ObjectKind::Wave => {
                    for (_, wave) in self.waves.iter_mut() {
                        wave.mark_logic_membership(false);
                    }
                }
                ObjectKind::Smudge | ObjectKind::Particle => {}
            }
        }
        for id in self.substrate.logic.snapshot() {
            if let Some(kind) = self.classify_object(id).filter(|kind| kind.joins_logic()) {
                self.substrate.logic.note_kind(id, kind);
                Self::set_logic_membership_flag(
                    &mut self.terrain_objects,
                    &mut self.substrate,
                    &mut self.projectiles,
                    &mut self.waves,
                    id,
                    kind,
                    true,
                );
            }
        }
        // Alive, limbo, cell Mark, and death-sequence state are independent
        // serialized facts. Load repair must never derive them from this vector.
    }

    /// Borrow the current canonical dynamic navigation projection.
    pub fn path_grid(&self) -> Option<&PathGrid> {
        self.path_grid.as_deref()
    }

    /// Clone the current projection's `Arc` only to split borrows at a point
    /// of use (the grid read alongside a `&mut self` call). Take it where the
    /// grid is read, never to carry a view across a republish.
    pub fn path_grid_snapshot(&self) -> Option<Arc<PathGrid>> {
        self.path_grid.clone()
    }

    /// Rebuild dynamic structure blockers, zones, and the canonical PathGrid
    /// as one simulation-owned projection.
    pub fn rebuild_dynamic_navigation(&mut self, rules: &RuleSet) -> bool {
        let Some(terrain) = self.resolved_terrain.as_ref() else {
            return false;
        };
        let result = navigation::NavigationCaches {
            zones: &mut self.zone_grid,
            path: &mut self.path_grid,
            overlays: self.overlay_grid.as_ref(),
            playfield_bounds: self.playfield_bounds,
        }
        .rebuild_dynamic(
            terrain,
            self.bridge_state.as_ref(),
            &self.substrate.entities,
            &self.interner,
            rules,
        );
        match result {
            Ok(cells) => self.structure_navigation_cells = cells,
            Err(error) => {
                log::error!("Navigation restoration refused: {error}");
                return false;
            }
        }
        true
    }

    /// Publish marked-structure footprint changes into the path view only.
    /// Native cell occupation marks are read live by the pathfinder, and the
    /// zone map is built from terrain movement classes, which structures do
    /// not change; zone IDs therefore stay as they are.
    fn publish_structure_navigation(&mut self, rules: &RuleSet) {
        let current =
            navigation::structure_movement_cells(&self.substrate.entities, &self.interner, rules);
        let candidates: Vec<_> = current
            .union(&self.structure_navigation_cells)
            .copied()
            .collect();
        self.publish_recalculated_cells_with_presence(rules, &candidates, &current);
    }

    /// Finalize mutable overlay identity, passability, and canonical navigation
    /// before the frame hash is latched.
    ///
    /// `dirty_cells` carries mutations that also re-derive CellClass attributes,
    /// mirroring `OverlayClass::Mark`'s `RecalcAttributes` tail; only its
    /// occupied cells produce an upsert. Identity erasures that native performs
    /// *without* a recalc arrive separately through `take_removed_render_cells`
    /// and cross the boundary as removals, since an upsert list cannot express
    /// one.
    fn finalize_frame_overlays_and_navigation(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        navigation_rebuild_requested: bool,
        structures_changed: bool,
    ) -> Vec<OverlayEntry> {
        let mut overlay_updates = Vec::new();
        let mut navigation_cells = Vec::new();
        let overlay_ready = self.resolved_terrain.is_some() && overlay_registry.is_some();
        if overlay_ready && let Some(grid) = self.overlay_grid.as_mut() {
            self.frame_overlay_removals = grid.take_removed_render_cells();
            let dirty_cells = grid.take_dirty_cells();
            navigation_cells = grid.take_synchronous_navigation_cells();

            let terrain = self
                .resolved_terrain
                .as_mut()
                .expect("overlay-ready terrain");
            let registry = overlay_registry.expect("overlay-ready registry");
            for &(rx, ry) in &dirty_cells {
                if recalc_overlay_passability(grid, terrain, registry, rx, ry)
                    && !navigation_cells.contains(&(rx, ry))
                {
                    navigation_cells.push((rx, ry));
                }
            }
            for (rx, ry) in dirty_cells {
                let cell = grid.cell(rx, ry);
                if let Some(overlay_id) = cell.overlay_id {
                    overlay_updates.push(OverlayEntry {
                        rx,
                        ry,
                        overlay_id,
                        frame: cell.overlay_data,
                    });
                }
            }
        }

        if navigation_rebuild_requested {
            let _ = self.rebuild_dynamic_navigation(rules);
        } else {
            if structures_changed {
                self.publish_structure_navigation(rules);
            }
            self.publish_recalculated_cells(rules, &navigation_cells);
        }
        overlay_updates
    }

    /// Publish completed structure/overlay/terrain Recalcs (`CellClass::RecalcAttributes`
    /// @ `0x0047D2B0`) through the one-cell navigation owner. Zone IDs are not
    /// touched: gamemd's non-wall Mark (`0x005FC570`) and ReduceTiberium
    /// (`0x00480A80`) run no zone helper, and the wall, sale and terrain owners
    /// run theirs themselves.
    pub(crate) fn publish_recalculated_cells(&mut self, rules: &RuleSet, cells: &[(u16, u16)]) {
        // During initial map Reveal no navigation views are installed yet;
        // their first full rebuild reads every admitted Mark. Avoid scanning
        // all structures once per placement before that rebuild.
        if cells.is_empty() || (self.path_grid.is_none() && self.zone_grid.is_none()) {
            return;
        }
        let blocked = navigation::structure_blocked_among(
            &self.substrate.entities,
            &self.interner,
            rules,
            cells,
        );
        self.publish_recalculated_cells_with_presence(rules, cells, &blocked);
    }

    /// [`Self::publish_recalculated_cells`] with structure presence already
    /// scanned. A cache that cannot take one cell (mis-sized during a load
    /// transition) is rebuilt whole rather than left stale.
    fn publish_recalculated_cells_with_presence(
        &mut self,
        rules: &RuleSet,
        cells: &[(u16, u16)],
        blocked: &BTreeSet<(u16, u16)>,
    ) {
        let Some(terrain) = self.resolved_terrain.as_ref() else {
            return;
        };
        let mut caches = navigation::NavigationCaches {
            zones: &mut self.zone_grid,
            path: &mut self.path_grid,
            overlays: self.overlay_grid.as_ref(),
            playfield_bounds: self.playfield_bounds,
        };
        let published = cells.iter().try_for_each(|&coord| {
            caches.publish_recalculated_cell_with_presence(terrain, coord, blocked.contains(&coord))
        });
        if let Err(error) = published {
            log::warn!("Recalc navigation publication fell back to a rebuild: {error}");
            let _ = self.rebuild_dynamic_navigation(rules);
            return;
        }
        for &coord in cells {
            if blocked.contains(&coord) {
                self.structure_navigation_cells.insert(coord);
            } else {
                self.structure_navigation_cells.remove(&coord);
            }
        }
    }

    /// Rebuild the zone connectivity map from the current PathGrid. Call after
    /// the PathGrid has been rebuilt so that zones reflect the latest
    /// walkability state. Unchanged cells and classes keep the current zones.
    #[cfg(any(test, feature = "test-support"))]
    pub fn rebuild_zone_grid(&mut self, path_grid: &PathGrid) {
        let Some(terrain) = self.resolved_terrain.as_ref() else {
            return;
        };
        navigation::NavigationCaches {
            zones: &mut self.zone_grid,
            path: &mut self.path_grid,
            overlays: self.overlay_grid.as_ref(),
            playfield_bounds: self.playfield_bounds,
        }
        .rebuild_zones(path_grid, terrain, self.bridge_state.as_ref());
    }

    /// Rebuild without `rebuild_zones`' reuse of unchanged inputs. Reduced zone
    /// type can change while boolean walkability stays identical (notably a
    /// live OccupationBits=0 terrain object changing Building to Ground).
    fn rebuild_zone_grid_full(&mut self, path_grid: &PathGrid) {
        let Some(terrain) = self.resolved_terrain.as_ref() else {
            return;
        };
        navigation::NavigationCaches {
            zones: &mut self.zone_grid,
            path: &mut self.path_grid,
            overlays: self.overlay_grid.as_ref(),
            playfield_bounds: self.playfield_bounds,
        }
        .rebuild_zones_full(path_grid, terrain, self.bridge_state.as_ref());
    }

    /// Consume terrain/overlay receipts before the next path reader. Overlay
    /// receipts publish their Recalc only. A destroyed terrain object follows
    /// `TerrainClass::Limbo` @ `0x0071C930`: Recalc (`0x0071CA2A`), then
    /// AssignOrphanedCellZone (`0x0071CA42`) and the local graph update
    /// (`0x0071CA51`) outside the ScenarioInit scope. Production Terrain
    /// Limbo publishes synchronously before the following receiver.
    fn finish_terrain_navigation_changes(
        &mut self,
        rules: &RuleSet,
        terrain_changed_cells: &[(u16, u16)],
    ) {
        let overlay_cells = self
            .overlay_grid
            .as_mut()
            .map(|grid| grid.take_synchronous_navigation_cells())
            .unwrap_or_default();
        let all_cells: Vec<_> = overlay_cells
            .iter()
            .chain(terrain_changed_cells)
            .copied()
            // Dummy Recalc47D2B8 has no path publication or structure scan.
            // Test allocation without performing the ordered lookup early.
            .filter_map(|(x, y)| {
                self.resolved_terrain.as_ref().map_or(Some((x, y)), |grid| {
                    let index = grid.native_fixed_cell_index(x as i16, y as i16)?;
                    let (x, y) = grid
                        .native_cell_coord(crate::map::cell_index::NativeCellIdentity::Real(index));
                    Some((x as u16, y as u16))
                })
            })
            .collect();
        let blocked = navigation::structure_blocked_among(
            &self.substrate.entities,
            &self.interner,
            rules,
            &all_cells,
        );
        self.publish_recalculated_cells_with_presence(rules, &overlay_cells, &blocked);
        // Each Limbo's AssignOrphaned sees later deaths' cells unpublished.
        for &cell in terrain_changed_cells {
            // TerrainLimbo71C9F9..71CA2A reaches this suffix even when
            // already InLimbo. Its canonical lookup must stamp the shared
            // Dummy, whose Recalc47D2B0 immediately returns (47D2B8).
            // Resize565C10's allocation diamond excludes cell0, so the
            // never-Unlimbo'd zero constructor has no real-cell Recalc work.
            let recalc_cell = self
                .resolved_terrain
                .as_ref()
                .map_or(Some(cell), |terrain| {
                    match terrain.native_cell_identity((cell.0 as i16, cell.1 as i16)) {
                        crate::map::cell_index::NativeCellIdentity::Real(index) => {
                            let (x, y) = terrain.native_cell_coord(
                                crate::map::cell_index::NativeCellIdentity::Real(index),
                            );
                            Some((x as u16, y as u16))
                        }
                        crate::map::cell_index::NativeCellIdentity::Dummy => None,
                    }
                });
            let initializing = self.object_placement_scope_active();
            if let Some(recalc_cell) = recalc_cell {
                // Recalc71CA23 uses the allocated Cell receiver's coordinate.
                // Zone/hierarchy71CA42/51 instead retain the packed Location;
                // their own index/geometry is not the Map's fixed512 alias.
                self.publish_recalculated_cells_with_presence(rules, &[recalc_cell], &blocked);
            }
            // 71CA2F..71CA60 gates zone/hierarchy only on ScenarioInit.
            // A Map-Dummy can select a real retained zone record because
            // 56D460 uses the separate Size-derived stride and clamp.
            if !initializing
                && let (Some(terrain), Some(path)) =
                    (self.resolved_terrain.as_ref(), self.path_grid.as_deref())
            {
                repair_zone_after_recalc(
                    &mut self.zone_grid,
                    path,
                    terrain,
                    self.bridge_state.as_ref(),
                    self.playfield_bounds,
                    cell,
                    ZoneRepairKind::AssignOrphaned,
                );
            }
            // Zero's retained zone class7 returns at56D4E8..56D51B;
            // hierarchy58456A..584571 independently rejects its playfield.
            // Do not turn absent Dummy cache input into a global rebuild.
            if !initializing {
                // 71CA2F..71CA60 gates zone repair and radar6551C0 on
                // ScenarioInit==0, independently of the InLimbo prefix.
                self.dirty_cells.mark_radar([cell]);
            }
        }
    }
    /// One Recalc'd cell's navigation publication, then
    /// AssignOrphanedCellZone (`0x0056D460`) and the local graph update
    /// (`0x00584550`): the per-cell tail `TerrainClass::Limbo` and
    /// `BuildingClass::AfterDestruction` share. `blocked` is the structure
    /// presence already scanned for the caller's cells, or calculated here for
    /// a single native caller such as Anim::Start424EE8/424EF3.
    pub(crate) fn publish_cell_and_assign_orphaned_zone(
        &mut self,
        rules: &RuleSet,
        cell: (u16, u16),
        blocked: Option<&BTreeSet<(u16, u16)>>,
    ) {
        let owned_blocked;
        let blocked = match blocked {
            Some(blocked) => blocked,
            None => {
                owned_blocked = navigation::structure_blocked_among(
                    &self.substrate.entities,
                    &self.interner,
                    rules,
                    &[cell],
                );
                &owned_blocked
            }
        };
        self.publish_recalculated_cells_with_presence(rules, &[cell], blocked);
        if let (Some(terrain), Some(path)) =
            (self.resolved_terrain.as_ref(), self.path_grid.as_deref())
        {
            repair_zone_after_recalc(
                &mut self.zone_grid,
                path,
                terrain,
                self.bridge_state.as_ref(),
                self.playfield_bounds,
                cell,
                ZoneRepairKind::AssignOrphaned,
            );
        }
    }

    /// Direct Cell480CB0 caller, retaining its receiver across synchronous
    /// callbacks. Unit73B056 uses the same transaction host as AreaDamage;
    /// the latter's additional outer detach belongs to its own caller.
    pub(crate) fn apply_wall_damage(
        &mut self,
        target: crate::sim::overlay_grid::WallPointerTarget,
        damage: i32,
        overlay_registry: &crate::rules::overlay_types::OverlayTypeRegistry,
    ) {
        let Some(grid) = self.overlay_grid.as_mut() else {
            return;
        };
        let mut host = SimulationWallRuntimeHost {
            dirty_cells: &mut self.dirty_cells,
            zone_grid: &mut self.zone_grid,
            path_grid: &mut self.path_grid,
            bridge_state: self.bridge_state.as_ref(),
            playfield_bounds: self.playfield_bounds,
        };
        let _ = damage_wall_overlay_with_runtime_host(
            grid,
            overlay_registry,
            self.resolved_terrain.as_mut(),
            target,
            damage,
            &mut self.scenario_rng,
            Some(&mut host),
        );
    }

    pub(crate) fn default_vision_range_for_category(category: EntityCategory) -> u16 {
        match category {
            EntityCategory::Infantry => 5,
            EntityCategory::Unit => 6,
            EntityCategory::Aircraft => 8,
            EntityCategory::Structure => 7,
        }
    }

    /// Find whether this House has a native-eligible SpySat provider. This is
    /// the House-rung edge detector; consumers read the persisted house latch.
    /// `HouseClass::Update_SpySat @ 0x00508F60` walks the House's building
    /// list (House+0x68, items `+0x6C`, count `+0x78`) in its order.
    fn house_has_spy_sat_provider(&self, owner: InternedId, rules: &RuleSet) -> bool {
        let selling =
            crate::sim::mission::MissionId::from_known(crate::sim::mission::MissionType::Selling);
        let house = &self.houses[&owner];
        let require_discovery =
            house.building_services_require_discovery(self.session.game_mode_nonzero());
        for &stable_id in house.base_projection().buildings() {
            let Some(entity) = self.substrate.entities.get(stable_id) else {
                continue;
            };
            let coarse_candidate = !entity.lifecycle.in_limbo()
                && entity.lifecycle.cell_marked()
                && (!require_discovery || entity.discovery.discovered_by_current_house())
                && entity.mission.current() != selling
                && entity.mission.queued() != selling
                && self
                    .object_type(entity.type_ref(), rules)
                    .is_some_and(|object| object.spy_sat);
            if !coarse_candidate {
                continue;
            }
            // Ares SpySat_Update_CheckEligible10024620 (hook508F91) skips a
            // jammed or EMPed uplink to the next one.
            if rules.ares() && (entity.ares.radar_jam.is_jammed() || entity.emp_remaining() > 0) {
                continue;
            }
            // The first coarse candidate decides the house. Warp-out is a
            // blocking result, not a reason to continue to a later uplink.
            return !entity.is_warped_out();
        }
        false
    }

    /// HouseClass::Update_SpySat508F60, reached inside its own House's
    /// dirty-radar suffix (4F850A). The receiver clears +5779 at508F67,
    /// before the Map callback and its possible discovery/dirty writes.
    /// Source: original gamemd instructions; map/latch/cue owners are shared.
    fn assess_house_spy_sat(&mut self, owner: InternedId, rules: &RuleSet) {
        self.power_states.house_mut(owner).skip_radar_recheck();
        let active = self.house_has_spy_sat_provider(owner, rules);
        if self.houses[&owner].spy_sat_active() != active {
            //509064/509012 call Map while577A still has its OLD value.
            if active {
                self.reveal_map_for_owner(owner, rules);
            } else {
                self.reset_shroud_for_owner(owner, rules);
            }
            if let Some(house) = self.houses.get_mut(&owner) {
                house.record_spy_sat(active);
                // House509069/509017 stores577A after the Map callback;
                //509090/50903F then requests the current PlayerPtr's cue.
                // Native750920 receives center8192, volume1f and NULL handle.
                // Other map callers (crates/infiltration) do not reach this
                // aggregate edge. Source: tools/input_oracle/spy_sat_audio.md.
                if self.session.current_house() == Some(owner) {
                    let sound = if active {
                        &rules.general.spy_sat_activation_sound
                    } else {
                        &rules.general.spy_sat_deactivation_sound
                    };
                    if let Some(sound_id) = sound {
                        self.sound_events.emit(SimSoundEvent::VocCentered {
                            sound_id: sound_id.clone(),
                        });
                    }
                }
            }
        }
    }

    /// Raw entity fixtures bypass lifecycle dirty writers and the House rung;
    /// explicitly assess their supplied providers through the same SpySat owner.
    #[cfg(any(test, feature = "test-support"))]
    fn reconcile_active_vision_structures(&mut self, rules: &RuleSet) {
        for owner in self.houses.order().to_vec() {
            self.assess_house_spy_sat(owner, rules);
        }
    }

    /// Early mechanisms inside one reached House update.
    ///
    /// gamemd-derived: `LogicClass__PerTickUpdate @ 0x0055AFB0`, House loop
    /// `0x0055B68D..0x0055B6B1`, walks the House array forward, skips nulls,
    /// and reloads the live count after every `HouseClass__Update @ 0x004F8440`
    /// call. The bounded Rust mechanisms are anger decay before the verified
    /// AI-activation block `0x004F8564..0x004F85B7`.
    fn update_house_anger_and_activation(&mut self, owner: InternedId, rules: &RuleSet) {
        let current_frame = self.session.binary_frame() as i32;
        let game_mode_nonzero = self.session.game_mode_nonzero();
        let iq_production = Some(rules.general.iq_production);
        let represented = self.houses.contains_key(&owner);
        if let Some((house, house_order)) = self.houses.get_mut_with_order(&owner) {
            house.decay_anger_scores(house_order, current_frame);
        }
        if represented {
            #[cfg(any(test, feature = "test-support"))]
            self.trace_house_ai_activation_order(HouseAiActivationOrderTestEvent::HouseAngerDecay(
                owner,
            ));
            if let Some(iq_production) = iq_production {
                self.houses
                    .get_mut(&owner)
                    .expect("represented House remains registered during its update")
                    .update_ai_activation(game_mode_nonzero, iq_production);
                #[cfg(any(test, feature = "test-support"))]
                self.trace_house_ai_activation_order(
                    HouseAiActivationOrderTestEvent::HouseActivation(owner),
                );
            }
        }
    }

    /// The per-frame fog pass: ends last frame's sight and marks the retained
    /// footprints again ([`Self::refresh_sight_sources`]). It reveals and
    /// releases no source sight or Gap Generator deposits:
    /// footprints open, move and close only at their native events
    /// ([`crate::sim::vision`] lists them).
    fn refresh_fog(&mut self, config: &vision::VisionConfig, rules: &RuleSet) {
        self.refresh_sight_sources(config, rules);

        // Gap events publish their retained cell counters synchronously; a
        // view refresh neither reclassifies nor replays an active generator.

        // Diagnostic: log fog grid stats on first tick to debug coverage issues.
        if self.session.tick() == 1 {
            log::info!(
                "Fog grid: {}x{}, {} owners",
                self.fog.width(),
                self.fog.height(),
                self.fog.by_owner().len()
            );
            for (owner, vis) in self.fog.by_owner().iter() {
                let total = vis.width() as u32 * vis.height() as u32;
                let visible_count = vis.cells_raw().iter().filter(|c| **c & 0x02 != 0).count();
                let revealed_count = vis.cells_raw().iter().filter(|c| **c & 0x01 != 0).count();
                log::info!(
                    "  Owner '{}': {}/{} visible, {}/{} revealed",
                    owner,
                    visible_count,
                    total,
                    revealed_count,
                    total
                );
            }
            use std::collections::BTreeMap as DiagMap;
            let mut entity_stats: DiagMap<String, (u32, u16, u16, u16, u16)> = DiagMap::new();
            for entity in self.substrate.entities.values() {
                let entry = entity_stats
                    .entry(self.interner.resolve(entity.owner()).to_string())
                    .or_insert((0, u16::MAX, u16::MAX, 0, 0));
                entry.0 += 1;
                entry.1 = entry.1.min(entity.position.rx());
                entry.2 = entry.2.min(entity.position.ry());
                entry.3 = entry.3.max(entity.position.rx());
                entry.4 = entry.4.max(entity.position.ry());
            }
            for (owner, (count, min_rx, min_ry, max_rx, max_ry)) in &entity_stats {
                log::info!(
                    "  Entities '{}': {} units, rx={}..{}, ry={}..{}",
                    owner,
                    count,
                    min_rx,
                    max_rx,
                    min_ry,
                    max_ry
                );
            }
        }
    }

    /// `BuildingClass::OnConstructionComplete @ 0x00445F80`, the
    /// `SuperWeapon=` announce block (`0x004468AD..0x00446995`): a completed
    /// building whose type names a `[SuperWeaponTypes]` section
    /// (`Type+0x16F0 != -1`) reports itself. Only the owner-independent half
    /// lives here; the listener gates (local player, `IsAlliedWith(PlayerPtr)`,
    /// `[0xA8B538]`, `GameMode`, `AuxBuilding` ownership) are the app's.
    /// Ares's hook there (4468F4, Ares.dll 100349D0) announces the first Super
    /// of the type its owner can use (BuildingTypeExt 1000D610), including
    /// `SuperWeapon2=` and `SuperWeapons=`.
    pub(crate) fn announce_super_weapon_building_complete(
        &mut self,
        stable_id: u64,
        rules: &RuleSet,
    ) {
        let Some(building) = self
            .substrate
            .entities
            .get(stable_id)
            .filter(|e| e.category() == EntityCategory::Structure && !e.death.is_dying())
        else {
            return;
        };
        let owner = building.owner();
        let sw_type = if rules.ares() {
            crate::sim::superweapon::first_available_building_super(self, rules, building)
                .map(|instance| instance.type_id())
        } else {
            self.interner
                .object_type(building.type_ref(), rules)
                .and_then(|obj| obj.super_weapon.clone())
                .map(|section| self.interner.intern(&section))
        };
        let Some(sw_type) = sw_type else {
            return;
        };
        self.sound_events
            .emit(SimSoundEvent::SuperWeaponDetected { owner, sw_type });
    }

    /// The Selling mission's visit in the building's own LogicVector slot
    /// (`BuildingClass::Update`: UpdateAnimation `0x0043FE22`, then Sell
    /// through the mission dispatch in `TechnoClass::Update` `0x0043FE56`), so
    /// stage 1's Scenario draws and the completion keep native order among the
    /// frame's objects. `sim::building_construction` steps the pack-up and
    /// `production::production_sell` runs Sell's stages. Every visit stops the
    /// repair (`ToggleRepair(0)`, `0x00449C41`) and re-arms the mission for
    /// the next frame (Sell returns 1). A building at Health 0 runs no mission
    /// handler (`MissionClass::AI 0x005B30A7`), a warped one no AI
    /// (`GameEntity::ai_frozen`). An object that enters the map (the crew, an
    /// undeploy's unit) marks the frame's spawn refresh; the object turn
    /// reports a building that left it.
    pub(crate) fn visit_building_down(
        &mut self,
        sid: u64,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        use crate::sim::building_construction::PackUpFrame;
        let now = self.session.binary_frame() as i32;
        let visit = {
            let Some(entity) = self.substrate.entities.get(sid) else {
                return;
            };
            // The visit is the Selling mission's handler; Assign_Mission
            // (which Selling does not refuse) can end it early.
            if !entity.building_down()
                || entity.mission.current().known()
                    != Some(crate::sim::mission::MissionType::Selling)
                || entity.ai_frozen()
                || !entity.is_ai_alive()
                || entity.lifecycle.in_limbo()
            {
                return;
            }
            let Some(entity) = self.substrate.entities.get_mut(sid) else {
                return;
            };
            let mut status = entity.mission.handler_state();
            let visit = entity.advance_building_down(&mut status);
            entity.mission.set_handler_state(status);
            entity.mission.write_dispatch_epilogue(now, 1);
            visit
        };
        // Every visit stops a repair first (`ToggleRepair(0)`, `0x00449C41`).
        production::toggle_repair(self, rules, sid, production::RepairControl::Stop);
        let spawned = match visit {
            PackUpFrame::StageZero => {
                production::sell_stage_zero(self, rules, sid, effects);
                false
            }
            PackUpFrame::StageOne => {
                production::sell_stage_one(self, rules, overlay_registry, sid, effects)
            }
            PackUpFrame::Complete => {
                production::sell_complete(self, rules, overlay_registry, sid, effects)
            }
            PackUpFrame::Waiting => false,
        };
        if spawned {
            self.mission_spawned_entities = true;
        }
    }

    /// The Drive, Hover and Ship locomotors each spawn `Rules->Wake`
    /// (Rules+0x94) from their own process; [`wake_anchor_for`] holds the
    /// three gates. All three build `AnimClass(Wake, Location, 0, 1, 0x600,
    /// 0, 0)` at the unit's exact `Location` (`+0x9C`), not the cell centre,
    /// so each wake stays where the hull was and the trail forms behind it as
    /// the unit advances. The Location keeps its Z: the Anim's Unlimbo
    /// (`0x005F4EC0`) stores it through `AnimTypeClass` vt+0x6C (`0x0041CF80`,
    /// unchanged) and `SetLocation` (`0x005F6940`), so a Hover's wake starts
    /// at its hovering hull, not on the water below.
    ///
    /// RESIDUAL: this one pass builds every wake after movement, where Drive
    /// (`0x004B078C..0x004B0823`), Hover (`0x00514A21..0x00514AC3`) and Ship
    /// (`0x0069FE97..0x0069FEEB`) build theirs inside each unit's Process. A
    /// wake draws no random number, so three things differ, none visible:
    /// its creation order (its AbstractClass ID) relative to objects made
    /// later in the same frame; the gate (alive, moving now, cell, bridge)
    /// is read after the whole LogicVector, not in the unit's own Process;
    /// and its first AI comes a frame late, since a native wake made
    /// mid-walk joins that frame's walk.
    pub(crate) fn spawn_wakes_for_frame(&mut self, rules: &RuleSet) {
        if !self.session.binary_frame().is_multiple_of(10)
            && !self.session.binary_frame().is_multiple_of(8)
        {
            return;
        }
        let binary_frame = self.session.binary_frame();
        let terrain = self.resolved_terrain.as_ref();
        let rules_context =
            crate::sim::movement::SpeedRules::new(rules, &self.interner, &self.houses);
        let wake_positions: Vec<crate::sim::anim_class::AnimWorldCoord> = self
            .substrate
            .entities
            .keys_sorted()
            .iter()
            .filter_map(|id| {
                let entity = self.substrate.entities.get(*id)?;
                let underwater = self
                    .object_type(entity.type_ref(), rules)
                    .is_some_and(|object| object.underwater);
                wake_anchor_for(entity, rules_context, underwater, terrain, binary_frame)
            })
            .collect();
        if wake_positions.is_empty() {
            return;
        }
        // `new AnimClass(Wake, &coord, 0, 1, 0x600, 0, 0)`: delay 0, one
        // loop, draw flags 0x600, no ZAdjust, not reversed. Going through the
        // AnimClass constructor puts the wake on the sorted ground layer with
        // its art `YSortAdjust=-288`, so it sorts under the hull instead of
        // over it.
        let wake_name = self.interner.intern(&rules.general.wake.name);
        for world in wake_positions {
            let (rx, ry, sub_x, sub_y, level) = world.to_cell_sub_z();
            let descriptor = AnimClassSpawnDescriptor {
                loop_count: 1,
                draw_flags: WAKE_DRAW_FLAGS,
                ..AnimClassSpawnDescriptor::new(wake_name, rx, ry, sub_x, sub_y, level)
            };
            if let Err(error) = self.spawn_anim_at_world(rules, descriptor, world) {
                log::debug!(
                    "wake [{}] did not construct: {error}",
                    rules.general.wake.name
                );
            }
        }
    }

    /// A frame reads only the canonical `path_grid`. A fixture that builds its
    /// grid beside the simulation seeds it here once; after that the installed
    /// grid (and any republish of it) wins over the fixture's copy.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn install_fixture_path_grid(&mut self, path_grid: Option<&PathGrid>) {
        if self.path_grid.is_none()
            && let Some(grid) = path_grid
        {
            self.path_grid = Some(Arc::new(grid.clone()));
        }
    }

    /// From the next frame on, hash the state for the TickResult only after
    /// frames whose tick is a multiple of `frames` (1: every frame), and after
    /// every frame that ends the match (an EXIT, a quit, the current house's
    /// win or loss, a lost connection), whose `frame_committed` is false. A
    /// fixed frame count, so the same commands always hash the same frames.
    pub fn hash_state_every(&mut self, frames: std::num::NonZeroU64) {
        self.state_hash_interval = Some(frames);
    }

    /// Whether the next frame's tick falls on the interval
    /// [`Self::hash_state_every`] last set, so that frame hashes the state.
    /// A frame that ends the match hashes too, which is not known beforehand.
    pub fn next_frame_hashes_state(&self) -> bool {
        self.state_hash_interval.is_some_and(|frames| {
            self.session
                .tick()
                .saturating_add(1)
                .is_multiple_of(frames.get())
        })
    }

    /// Start or stop diagnostic wall-clock measurement. A transition starts a
    /// fresh sample window; repeated requests preserve the accumulated profile.
    /// New and deserialized simulations start disabled with an empty profile.
    /// The telemetry build and the in-game performance panel turn it on.
    pub fn set_frame_profiling(&mut self, enabled: bool) {
        if self.frame_profiling != enabled {
            self.frame_profile.reset();
            self.frame_profiling = enabled;
        }
    }

    pub fn frame_profile(&self) -> &crate::sim::frame_profile::FrameProfile {
        &self.frame_profile
    }

    /// Start a fresh sample window while measurement stays on. Report points
    /// close one window per capture, so each point covers the time since the
    /// previous point instead of the whole elapsed match.
    #[cfg(feature = "telemetry")]
    pub fn reset_frame_profile(&mut self) {
        self.frame_profile.reset();
    }

    /// Install the sole audio owner's read-only pending-interest projection
    /// immediately before an admitted frame. No voice names/state live here.
    pub fn prepare_unit_voice_visits(&mut self, owners: std::collections::BTreeSet<u64>) {
        self.unit_voice_visit_interest = owners;
    }

    /// Emit only interested reached heads, in the existing ordered channel.
    fn record_unit_voice_visit(&mut self, owner: u64) {
        if self.unit_voice_visit_interest.contains(&owner) {
            self.sound_events
                .emit(SimSoundEvent::UnitVoiceVisit { owner });
        }
    }

    /// A deploy conversion's voice hand-off (UnitClass::Deploy
    /// `0x00739971..0x007399B2`, BuildingClass::Mission_Selling
    /// `0x0044A0D4..0x0044A115`). The audio owner moves the handle and latch;
    /// a pending line's visit interest follows it to the new object.
    pub(crate) fn move_unit_voice(&mut self, from: u64, to: u64) {
        if self.unit_voice_visit_interest.remove(&from) {
            self.unit_voice_visit_interest.insert(to);
        }
        self.sound_events
            .emit(SimSoundEvent::UnitVoiceMoved { from, to });
    }
}

impl ObjectSubstrate {
    /// Legacy non-lifecycle contact scrub retained only for separately classified
    /// failure paths. Reveal/Conceal/UnInit must use synchronous radio authority.
    pub(crate) fn clear_radio_contacts_for(&mut self, stable_id: u64) {
        self.entities.clear_radio_contacts_for(stable_id);
    }
}

#[cfg(all(test, any(tests_sim_world_t_z, tests_sim_world_p_s, tests_sim_t_z)))]
#[path = "world_tests.rs"]
pub(crate) mod tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "smudge_integration_tests.rs"]
mod smudge_integration_tests;

#[cfg(all(test, tests_sim_world_c_o))]
#[path = "harvest_attack_return_oracle_tests.rs"]
mod harvest_attack_return_oracle_tests;
#[cfg(all(
    test,
    any(
        tests_sim_world_c_o,
        tests_sim_world_a_b,
        tests_sim_world_p_s,
        tests_sim_world_t_z
    )
))]
#[path = "harvest_field_oracle_tests.rs"]
mod harvest_field_oracle_tests;
#[cfg(all(test, tests_sim_world_p_s))]
#[path = "refinery_dock_continuation_tests.rs"]
mod refinery_dock_continuation_tests;
#[cfg(all(
    test,
    any(
        tests_sim_world_p_s,
        tests_sim_world_a_b,
        tests_sim_world_c_o,
        tests_sim_world_t_z
    )
))]
#[path = "refinery_dock_oracle_tests.rs"]
mod refinery_dock_oracle_tests;
#[cfg(all(test, tests_sim_world_p_s))]
#[path = "refinery_dock_retail_tests.rs"]
mod refinery_dock_retail_tests;

#[cfg(all(test, tests_sim_world_c_o))]
#[path = "harvest_field_cycle_tests.rs"]
mod harvest_field_cycle_tests;

#[cfg(all(test, any(tests_sim_world_p_s, tests_sim_world_a_b)))]
#[path = "slave_manager_oracle_tests.rs"]
mod slave_manager_oracle_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "slave_manager_cycle_tests.rs"]
mod slave_manager_cycle_tests;

#[cfg(all(test, tests_sim_world_p_s))]
mod slave_manager_reentrancy_tests;

#[cfg(all(test, tests_sim_world_a_b))]
#[path = "building_sale_oracle_tests.rs"]
mod building_sale_oracle_tests;

#[cfg(all(test, tests_sim_world_a_b))]
mod ai_captured_building_sale_tests;

#[cfg(all(test, tests_sim_world_a_b))]
#[path = "building_repair_oracle_tests.rs"]
mod building_repair_oracle_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "refinery_dock_cycle_tests.rs"]
mod refinery_dock_cycle_tests;

#[cfg(all(
    test,
    any(
        tests_sim_world_c_o,
        tests_sim_world_a_b,
        tests_sim_world_p_s,
        tests_sim_world_t_z
    )
))]
#[path = "cmin_dock_oracle_tests.rs"]
mod cmin_dock_oracle_tests;

#[cfg(all(test, tests_sim_world_c_o))]
#[path = "cmin_dock_cycle_tests.rs"]
mod cmin_dock_cycle_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "passenger_escape_oracle_tests.rs"]
mod passenger_escape_oracle_tests;

#[cfg(all(test, tests_sim_world_t_z))]
#[path = "vehicle_passenger_escape_oracle_tests.rs"]
mod vehicle_passenger_escape_oracle_tests;

#[cfg(all(test, tests_sim_world_a_b))]
mod bunker_entry_oracle_tests;

#[cfg(all(test, tests_sim_world_t_z))]
#[path = "world_orders_bridge_repair_tests.rs"]
mod world_orders_bridge_repair_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "rng_routing_tests.rs"]
mod rng_routing_tests;

#[cfg(all(test, tests_sim_world_p_s))]
mod raw_record_convergence_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "slice6_retask_tests.rs"]
mod slice6_retask_tests;

#[cfg(all(
    test,
    any(tests_sim_world_c_o, tests_sim_world_a_b, tests_sim_world_p_s)
))]
#[path = "global_parity_harness_tests.rs"]
mod global_parity_harness_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "production_shadow_tests.rs"]
mod production_shadow_tests;

#[cfg(any(test, feature = "test-support"))]
pub mod factory_infantry_output_tests;
#[cfg(all(test, tests_sim_world_c_o))]
mod factory_jumpjet_output_tests;

#[cfg(all(test, tests_sim_world_p_s))]
#[path = "radar_dirty_ack_tests.rs"]
mod radar_dirty_ack_tests;

#[cfg(all(test, tests_sim_world_a_b))]
#[path = "bridge_parity_harness_tests.rs"]
mod bridge_parity_harness_tests;

/// Draw flags the drive locomotor passes to the wake `AnimClass` constructor
/// (0x004B0823 region: `PUSH 0x600`).
const WAKE_DRAW_FLAGS: u32 = 0x600;

/// The wake gate for one unit this frame. Only three locomotors read
/// `Rules->Wake` while moving, each in its own process: Drive (`0x004B078F`)
/// and Hover (`0x00514A24`) every 10th frame, Ship (`0x0069FE3C`) every 8th
/// frame and not for an `Underwater=` type (`underwater`, TechnoType+0xD69 at
/// `0x0069FE6E`). Each asks its own `Is_Moving_Now` first, then wants the
/// owner off a bridge (`+0x8C`) on a cell whose `CellClass+0xEC` mirror is
/// Water. The wake is anchored at the unit's Location, a Hover's altitude
/// included. A Jumpjet or Fly flier over water leaves none.
pub(crate) fn wake_anchor_for(
    entity: &crate::sim::game_entity::GameEntity,
    rules: crate::sim::movement::SpeedRules<'_>,
    underwater: bool,
    terrain: Option<&ResolvedTerrainGrid>,
    binary_frame: u32,
) -> Option<crate::sim::anim_class::AnimWorldCoord> {
    // Foot4DA81A bypasses the locomotor (and its movement-wake producer)
    // while sinking. Unit AI owns that hull's separate jittered wake.
    if entity.sinking.is_active() {
        return None;
    }
    let on_cadence = match entity.locomotor.as_ref().map(|loco| loco.active_kind()) {
        Some(
            crate::rules::locomotor_type::LocomotorKind::Drive
            | crate::rules::locomotor_type::LocomotorKind::Hover,
        ) => binary_frame.is_multiple_of(10),
        Some(crate::rules::locomotor_type::LocomotorKind::Ship) => {
            binary_frame.is_multiple_of(8) && !underwater
        }
        _ => false,
    };
    if !on_cadence
        || !crate::sim::movement::motion_query::is_moving_now(entity, rules, binary_frame)
    {
        return None;
    }
    if entity.on_bridge() {
        return None;
    }
    let cell = terrain?.cell(entity.position.rx(), entity.position.ry())?;
    if cell.land_type != crate::rules::terrain_rules::LandType::Water.as_index() {
        return None;
    }
    Some(crate::sim::movement::ground_pose::object_location(entity, terrain).into())
}

#[cfg(all(test, tests_sim_world_t_z))]
#[path = "tibtre_oracle_tests.rs"]
mod tibtre_oracle_tests;

#[cfg(all(test, tests_sim_world_c_o))]
#[path = "ore_spread_oracle_tests.rs"]
mod ore_spread_oracle_tests;

#[cfg(all(test, tests_sim_world_c_o))]
mod drop_as_bomb_integration_tests;

mod airstrike_aircraft;

#[cfg(all(test, tests_sim_world_p_s))]
mod radiation_overlap_tests;

#[cfg(all(test, tests_sim_world_a_b))]
mod building_occupant_storage_tests;

/// The parts of the world its presentation copy takes only where they changed
/// ([`Simulation::presentation_copy`]).
#[derive(Default)]
struct SyncedWorld {
    terrain: Option<ResolvedTerrainGrid>,
    overlays: Option<crate::sim::overlay_grid::OverlayGrid>,
    smudges: Option<crate::sim::smudge_grid::SmudgeGrid>,
    terrain_objects: crate::sim::terrain_object::TerrainObjectStore,
    interner: crate::sim::intern::StringInterner,
    occupancy: OccupancyGrid,
    raw_cell_occupation: crate::sim::occupancy::RawCellOccupationGrid,
    hidden_occupation: crate::sim::occupancy::HiddenOccupationGrid,
    air_slots: crate::sim::occupancy::AirSlotGrid,
}

impl SyncedWorld {
    fn take(sim: &mut Simulation) -> Self {
        Self {
            terrain: sim.resolved_terrain.take(),
            overlays: sim.overlay_grid.take(),
            smudges: sim.smudge_grid.take(),
            terrain_objects: std::mem::take(&mut sim.terrain_objects),
            interner: std::mem::take(&mut sim.interner),
            occupancy: std::mem::take(&mut sim.substrate.occupancy),
            raw_cell_occupation: std::mem::take(&mut sim.substrate.raw_cell_occupation),
            hidden_occupation: std::mem::take(&mut sim.substrate.hidden_occupation),
            air_slots: std::mem::take(&mut sim.substrate.air_slots),
        }
    }

    fn put(self, sim: &mut Simulation) {
        sim.resolved_terrain = self.terrain;
        sim.overlay_grid = self.overlays;
        sim.smudge_grid = self.smudges;
        sim.terrain_objects = self.terrain_objects;
        sim.interner = self.interner;
        sim.substrate.occupancy = self.occupancy;
        sim.substrate.raw_cell_occupation = self.raw_cell_occupation;
        sim.substrate.hidden_occupation = self.hidden_occupation;
        sim.substrate.air_slots = self.air_slots;
    }

    /// Bring `mirror` up to these parts; an absent part leaves none.
    fn sync_into(&mut self, mirror: &mut Self) {
        fn sync_option<T: Clone>(
            own: &mut Option<T>,
            copy: &mut Option<T>,
            sync: impl FnOnce(&mut T, &mut T),
        ) {
            match own {
                // A first copy starts whole; the sync then marks it as the
                // one later syncs bring up to date.
                Some(own) => sync(own, copy.get_or_insert_with(|| own.clone())),
                None => *copy = None,
            }
        }
        // The parts share nothing, so they sync side by side.
        let Self {
            terrain,
            overlays,
            smudges,
            terrain_objects,
            interner,
            occupancy,
            raw_cell_occupation,
            hidden_occupation,
            air_slots,
        } = self;
        use crate::sim::parallel::alongside;
        alongside(
            || sync_option(terrain, &mut mirror.terrain, ResolvedTerrainGrid::sync_into),
            || {
                alongside(
                    || occupancy.sync_into(&mut mirror.occupancy),
                    || {
                        alongside(
                            || {
                                raw_cell_occupation.sync_into(&mut mirror.raw_cell_occupation);
                                hidden_occupation.sync_into(&mut mirror.hidden_occupation);
                                air_slots.sync_into(&mut mirror.air_slots);
                            },
                            || {
                                sync_option(overlays, &mut mirror.overlays, |own, copy| {
                                    own.sync_into(copy)
                                });
                                sync_option(smudges, &mut mirror.smudges, |own, copy| {
                                    own.sync_into(copy)
                                });
                                terrain_objects.sync_into(&mut mirror.terrain_objects);
                                interner.sync_into(&mut mirror.interner);
                            },
                        )
                    },
                )
            },
        );
    }
}
