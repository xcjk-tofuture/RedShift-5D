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
//! - `sim_events.rs` — sound, EVA and fire events a frame emits for the app
//! - `sim_combat_commit.rs` — fire visits, damage receivers and attack/loss events
//! - `sim_state_access.rs` — RNG views, accessors, installs and test mutators
//! - `sim_construction.rs` — constructors, rule handles, RNG streams, store access
//! - `sim_map_services.rs` — smudge/tiberium, lighting, ore growth, map area, triggers
//! - `sim_object_admission.rs` — projectile/wave/debris admission and membership checks
//! - `sim_house_ownership.rs` — house self-heal, derived house state and owner changes
//! - `sim_navigation_rebuild.rs` — post-load caches, path/zone grids, wall damage
//! - `sim_frame_upkeep.rs` — vision and fog, building-down visits, wakes, hash cadence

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
mod network_crew;
pub use network_crew::{
    CrewHouseSummary, FpsHumanKillNotice, FpsPlayerStats, FpsScoreEntry, LiveCrewHouseReport,
    LocalCrewRole, MAX_FPS_SEATS_PER_HOUSE,
};
pub(crate) mod fps_network_input;
pub mod fps_specials_a;
pub mod fps_specials_b;
mod fps_terrain;
pub use fps_terrain::{CoverGrid, CoverPart, FpsCover};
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
    FrameClient, FrameEffects, LocalPlanningBoundary, NetworkCommandBoundary, NetworkCommandError,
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
pub use player_rts::{RtsAiTier, RtsDirective, RtsTarget, player_rts_zone_radii};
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
pub(crate) use world_orders::CapturedInfantryType;
pub use world_orders::EngineerBuildingAction;
pub use world_orders::HealArmKeys;
pub use world_orders::InfiltrateAction;
pub use world_orders::UnitRepairAction;
pub(crate) use world_orders::VehicleCaptureOutcome;
pub use world_orders::{ControlProjection, InfantryHealAction};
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
pub use world_commands::Selection;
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
pub(in crate::sim) use world_spawn::TypeProjectionWrite;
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
    RealCellBridgeFlags0x1180, ResolvedTerrainGrid, SharedCellDummy,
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
use crate::sim::intern::InternedId;
use crate::sim::intern::StringInterner;
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::occupancy::OccupancyGrid;
use crate::sim::overlay_grid::{
    OverlayGrid, WallDamageTransactionHost, WallDirtyStep, WallPointerTarget,
};
use crate::sim::pathfinding::PathGrid;
use crate::sim::pathfinding::terrain_speed;
use crate::sim::pathfinding::zone_incremental::{
    PackedZoneCoord, ZoneRepairKind, repair_zone_cell,
};
use crate::sim::pathfinding::zone_map::ZoneGrid;
#[cfg(test)]
use crate::sim::power_system;
use crate::sim::production::{self, ProductionState};
use crate::sim::projectile::{
    Projectile, ProjectileBridgeCrossing, ProjectileCollisionResponse, ProjectileCoord,
    projectile_bridge_crossing,
};
use crate::sim::rng::{MainRng, SimRng, SimRngLogicalState, SimRngLogicalView};
use crate::sim::scenario_session::ScenarioSession;
use crate::sim::team_script_vm::TeamScriptVm;
use crate::sim::trigger_runtime::{TriggerEffect, TriggerRuntime};
#[cfg(test)]
use crate::sim::vision;
use crate::sim::vision::FogState;
#[cfg(test)]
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

mod sim_combat_commit;
mod sim_construction;
mod sim_events;
mod sim_frame_upkeep;
mod sim_house_ownership;
mod sim_map_services;
mod sim_navigation_rebuild;
mod sim_object_admission;
mod sim_state_access;

pub use sim_events::AllianceEva;
pub use sim_events::AresTechCaptureLines;
pub use sim_events::AresUnitLostLine;
#[cfg(any(test, feature = "test-support"))]
pub use sim_events::FireOriginSnapshot;
pub use sim_events::SimFireEvent;
pub use sim_events::SimSoundEvent;
pub use sim_events::TriggerSoundTarget;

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

fn deserialized_main_rng_placeholder() -> SimRng {
    SimRng::new(0)
}

fn every_frame() -> Option<std::num::NonZeroU64> {
    Some(std::num::NonZeroU64::MIN)
}

/// Manual Sonic fire sweeps a strip one map cell wide in the horizontal plane.
pub const FPS_SONIC_HALF_WIDTH_CELLS: f32 = 0.5;

/// Distance along the horizontal wave to a unit centre or a building's near
/// edge. Test both rectangles' axes so diagonal shots keep flat end caps.
fn fps_sonic_intersection(
    origin: [f32; 3],
    delta: [f32; 3],
    length: f32,
    center: [f32; 2],
    foundation: [f32; 2],
) -> Option<f32> {
    if length <= 0.0 {
        return None;
    }
    let (ux, uz) = (delta[0] / length, delta[2] / length);
    let (dx, dz) = (center[0] - origin[0], center[1] - origin[2]);
    let (hx, hz) = (foundation[0] * 0.5, foundation[1] * 0.5);
    let along = dx * ux + dz * uz;
    let reach = hx * ux.abs() + hz * uz.abs();
    let width = FPS_SONIC_HALF_WIDTH_CELLS;
    if along < -reach
        || along > length + reach
        || (dx * uz - dz * ux).abs() > width + hx * uz.abs() + hz * ux.abs()
        || (dx - delta[0] * 0.5).abs() > hx + delta[0].abs() * 0.5 + width * uz.abs()
        || (dz - delta[2] * 0.5).abs() > hz + delta[2].abs() * 0.5 + width * ux.abs()
    {
        return None;
    }
    Some((along - reach).max(0.0))
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PassengerMuzzle {
    pub id: u64,
    pub infantry_type: InternedId,
}

fn guided_speed(weapon: &crate::rules::weapon_type::WeaponType) -> f32 {
    if weapon.speed > 0 { (weapon.speed as f32 / 256.0).clamp(0.20, 2.0) } else { 1.0 }
}

const SNIPER_SPEED: f32 = 9.5;
const INFANTRY_ROUND_SPEED: f32 = 4.4;

/// Selected IFV loadout at launch. The hull can change gunners or disappear
/// before a projectile hits, so presentation must not look up the current seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GunnerShot {
    Rifle, Sniper, Virus, Missile, Flak, Tesla, Radiation, Chrono, Repair, Laser, Psychic, Heavy,
}

impl GunnerShot {
    pub fn for_weapon(w: &crate::rules::weapon_type::WeaponType, rules: &RuleSet) -> Self {
        let id = w.id.to_ascii_uppercase();
        let wh = rules.weapon_warhead(w);
        let projectile = w.projectile.as_deref().unwrap_or("");
        if w.suicide { Self::Heavy }
        else if w.damage < 0 { Self::Repair }
        else if w.is_electric_bolt { Self::Tesla }
        else if wh.is_some_and(|v| v.temporal) { Self::Chrono }
        else if w.is_rad_beam || w.rad_level > 0 { Self::Radiation }
        else if w.is_laser || w.is_big_laser || w.is_railgun { Self::Laser }
        else if wh.is_some_and(|v| v.psychic_damage || v.mind_control) || id.contains("PSYCHICJAB") { Self::Psychic }
        else if fps_is_homing_projectile(projectile, &w.id) { Self::Missile }
        else if id.contains("FLAK") || rules.projectile(projectile).is_some_and(|p| p.flak_scatter) { Self::Flak }
        else if id.contains("VIRUS") { Self::Virus }
        else if id.starts_with("AWP") { Self::Sniper }
        else if wh.is_some_and(|v| v.cell_spread_f64 > 0.2) { Self::Heavy }
        else { Self::Rifle }
    }

    pub fn tracer(self) -> ([f32; 3], bool) {
        match self {
            Self::Tesla => ([0.45, 0.80, 1.0], true),
            Self::Chrono => ([0.25, 0.85, 1.0], true),
            Self::Radiation => ([0.32, 1.0, 0.35], true),
            Self::Repair => ([0.35, 1.0, 0.55], true),
            Self::Laser => ([0.35, 0.92, 1.0], true),
            Self::Psychic => ([0.85, 0.35, 1.0], true),
            Self::Virus => ([0.32, 1.0, 0.35], false),
            Self::Sniper => ([1.0, 0.91, 0.60], false),
            _ => ([1.0, 0.78, 0.28], false),
        }
    }
}

/// Live 3D projectile fired in standalone FPS mode (unhashed, non-serialized).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FpsBullet {
    /// Presentation only. Offset from the trigger's active barrel. Passengers
    /// and non-gun attacks must retain their own world coordinates.
    pub launch_port: Option<u8>,
    /// Visual source only. The hull remains the damage owner and collision exclusion.
    pub passenger: Option<PassengerMuzzle>,
    pub gunner: Option<GunnerShot>,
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
    pub is_sonic: bool,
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

mod glam_vec3_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(v: &glam::Vec3, s: S) -> Result<S::Ok, S::Error> {
        v.to_array().serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<glam::Vec3, D::Error> {
        <[f32; 3]>::deserialize(d).map(glam::Vec3::from_array)
    }
}

/// Deterministic multiplayer `#[serde(skip)]` fields bundled into mid-join
/// snapshots without altering single-player `GameSnapshot`'s traced layout.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct MultiplayerMidJoinSimState {
    crew: network_crew::NetworkCrew,
    network_drivers: fps_network_input::NetworkDrivers,
    fps_possessed_peers: std::collections::BTreeMap<i8, u64>,
    fps_bullets: Vec<FpsBullet>,
    fps_salvos: Vec<FpsSalvo>,
    fps_parked_reloads: BTreeMap<u64, u32>,
    fps_drive_options: FpsDriveOptions,
    fps_rof_percent: u16,
    fps_range_percent: u16,
    fps_magnet_falling: Vec<u64>,
    fps_magnet_casters: BTreeMap<u64, u64>,
    fps_sov_yuri_state: fps_units_sov_yuri::FpsSovYuriModeState,
    fps_passenger_cooldowns: BTreeMap<u64, u16>,
    main_rng: SimRng,
    post_load_particle_system_constructed: bool,
}

/// The second pair of a four-round FPS salvo stays off the map until it
/// actually leaves the IFV rack. A single reload covers both pairs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct FpsSalvo {
    delay: u8,
    #[serde(with = "glam_vec3_serde")]
    center: glam::Vec3,
    facing: u16,
    rounds: Vec<FpsBullet>,
}

impl FpsBullet {
    /// Psychic control keeps its hit feedback and the capture owner's link.
    /// It has no physical tracer, even when aimed at empty space.
    pub fn is_mind_control(&self, rules: &RuleSet) -> bool {
        rules
            .warhead(&self.warhead_name)
            .is_some_and(|wh| wh.mind_control)
    }
}

/// Host container kind when a piloted entity enters Limbo inside a structure or transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FpsEmbarkedKind {
    Garrison,
    Bunker,
    Transport,
}

/// The first hit is on the outside of the collision box. Test the incoming
/// ray against a smaller head volume inside that same animated pose,
/// so a shot clipping the top corner or an outstretched gun is not a headshot.
fn infantry_head_contact(
    origin: [f32; 3],
    delta: [f32; 3],
    entry: f32,
    bounds: ([f32; 3], [f32; 3]),
    prone_axis: Option<[f32; 2]>,
) -> bool {
    use glam::Vec3;
    let lo = Vec3::from_array(bounds.0);
    let hi = Vec3::from_array(bounds.1);
    let size = hi - lo;
    let mut center = (hi + lo) * 0.5;
    let dir = Vec3::from_array(delta);
    let contact = Vec3::from_array(origin) + dir * entry;
    let radius = if let Some([x, z]) = prone_axis {
        // On a crawling pose the head is at the leading end, not on the back.
        let forward = Vec3::new(x, 0., z);
        let length = size.dot(forward.abs());
        center += forward * (length * 0.32);
        center.y += size.y * 0.12;
        if (contact - center).dot(forward) < -length * 0.2 { return false; }
        (length * 0.17).clamp(0.07, 0.18)
    } else {
        if contact.y < lo.y + size.y * 0.66 { return false; }
        center.y = hi.y - size.y * 0.14;
        (size.y * 0.16).clamp(0.06, 0.23)
    };
    // Collision and range have already been resolved at the nearest surface.
    // Project the head onto that surface along the shot, not just up to this
    // tick's endpoint: muzzle distance must not change the hit classification.
    let t = ((center - contact).dot(dir) / dir.length_squared().max(1e-8)).max(0.);
    (contact + dir * t).distance_squared(center) <= radius * radius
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

/// Map light sources (e.g. SOV09U's INGALITE) have health and a foundation
/// but no physical body. Do not use Selectable or Insignificant here: pipes,
/// fences and other visible props must still intercept a shot.
pub fn fps_hidden_object(kind: &ObjectType, category: EntityCategory) -> bool {
    kind.invisible || (category == EntityCategory::Structure && kind.invisible_in_game)
}

/// Shared fallback before the first mesh frame and in lockstep. Construction
/// pipes are low cover (CAMISC05.vxl top 18.1 VXL units), not a full wall.
pub fn fps_structure_extents(name: &str, width: u16, height: u16, art_height: f32) -> [f32; 3] {
    if name.eq_ignore_ascii_case("CAMISC05") && width == 1 && height == 1 {
        return [0.50, 0.427, 0.499];
    }
    [
        (f32::from(width.max(1)) * 0.48).max(0.45),
        art_height.max((f32::from(width.max(height).max(1)) * 0.62).clamp(0.85, 3.2)),
        (f32::from(height.max(1)) * 0.48).max(0.45),
    ]
}

/// Local wall geometry in cell units. Half widths and heights follow the
/// WALL_GA/NA/YA post, straight and half-panel model bounds. A cell's
/// unconnected corners and the air over a panel aren't solid cover.
fn fps_wall_panel_t(name: &str, data: u8, local: [f32; 3], delta: [f32; 3]) -> Option<f32> {
    let mask = data & 15;
    let straight = matches!(mask, 5 | 10);
    let (post, post_h, depth, height) = match name {
        "GAWALL" => (0.401, 0.955, 0.319, 0.621),
        "NAWALL" | "NTWALL" => (0.397, 0.603, if straight { 0.326 } else { 0.248 }, 0.479),
        "GAFWLL" | "YAWALL" | "YGWALL" => (0.345, 0.88,
            if straight { 0.205 } else { 0.19 }, if straight { 0.78 } else { 0.535 }),
        "GASAND" => (0.128, 0.24, 0.117, 0.24),
        "CAFNCB" | "CAFNCW" => (0.045, 0.52, 0.04, 0.52),
        "CYCL" => (0.04, 0.58, 0.03, 0.58),
        "CAKRMW" => (0.132, 0.832, 0.10, 0.58),
        "BARB" => (0.04, 0.46, 0.03, 0.46),
        "CAFNCP" => (0.04, 0.82, 0.03, 0.82),
        _ => (0.5, 0.955, 0.5, 0.955),
    };
    let field = post < 0.3;
    let mut hit = None;
    let mut panel = |x0, z0, x1, z1, h| {
        if let Some(t) = ray_seg_aabb_t(local, delta, [x0, -0.04, z0], [x1, h, z1]) {
            hit = Some(hit.map_or(t, |prev: f32| prev.min(t)));
        }
    };
    if !straight || field {
        panel(-post, -post, post, post, post_h);
    }
    let (mask, span) = if field && mask == 0 { (10, 0.41) } else { (mask, 0.5) };
    if mask & 1 != 0 { panel(-depth, -span, depth, 0.0, height); }
    if mask & 2 != 0 { panel(0.0, -depth, span, depth, height); }
    if mask & 4 != 0 { panel(-depth, 0.0, depth, span, height); }
    if mask & 8 != 0 { panel(-span, -depth, 0.0, depth, height); }
    hit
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
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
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
    /// Only the direct, lethal hit earns a skull in the kill feed.
    pub headshot_kill: bool,
    /// Only first-step impacts need a launch segment. Rider sockets have one outlet.
    pub launch_port: Option<u8>,
    /// Visual source only. The hull remains the damage owner and collision exclusion.
    pub passenger: Option<PassengerMuzzle>,
    pub gunner: Option<GunnerShot>,
    /// Presentation only. A shared battlefield does not share pilot scores.
    pub shooter_id: Option<u64>,
    pub contact_only: bool,
    pub secondary_hit: bool,
    pub missile: bool,
    pub sonic: bool,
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

/// Local direct-control settings. They come from the player's profile, never
/// from save files, replay records or a remote pilot's input.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct FpsDriveOptions {
    damage_percent: u16,
    speed_percent: u16,
    reduction_percent: u16,
    turn_percent: u16,
    steering: HullSteering,
    headshot_percent: u16,
}

impl Default for FpsDriveOptions {
    fn default() -> Self {
        Self {
            damage_percent: 100,
            speed_percent: 100,
            reduction_percent: 0,
            turn_percent: 100,
            steering: HullSteering::FollowOnForward,
            headshot_percent: 100,
        }
    }
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum HullSteering {
    FollowOnForward,
    Manual,
    FollowMouse,
    Car,
    Directional,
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

    // A multiplayer match reconstructs these from its agreed roster and input stream.
    #[serde(skip)]
    crew: network_crew::NetworkCrew,
    #[serde(skip)]
    pub(crate) network_drivers: fps_network_input::NetworkDrivers,
    /// Local skirmish controller assignment, reset with direct input on load.
    #[serde(skip)]
    player_rts: Option<player_rts::PlayerRts>,
    /// Selected AI skill tier persisted across delegation toggles (Novice / Standard / Pro).
    #[serde(skip)]
    player_rts_tier: player_rts::RtsAiTier,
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
    /// Synchronized FPS unit possessions keyed by network sender/house index (unhashed).
    #[serde(skip)]
    pub(crate) fps_possessed_peers: std::collections::BTreeMap<i8, u64>,
    /// Pending network possession notifications `(sender_index, entity_id)` for HUD toasts.
    #[serde(skip)]
    pub(crate) pending_fps_possess_notices: Vec<(i8, Option<u64>)>,
    /// Pending mid-join admission notifications `(sender_index)` for top-right HUD toasts.
    #[serde(skip)]
    pub(crate) pending_mid_join_notices: Vec<i8>,
    /// Pending human-vs-human FPS kill notices for special broadcast & top-right kill feed.
    #[serde(skip)]
    pub(crate) pending_fps_human_kill_notices: Vec<FpsHumanKillNotice>,
    /// Direct FPS velocity & aim heading `(vx_cells_per_tick, vz_cells_per_tick, aim_facing_u16)`
    /// driven straight by WASD + mouselook without A* pathfinding (unhashed, non-serialized).
    #[serde(skip)]
    pub(crate) fps_direct_move: Option<(f32, f32, u16)>,
    #[serde(skip)]
    pub(crate) fps_moved_hull: Option<(u64, u32)>,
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
    #[serde(skip)]
    fps_salvos: Vec<FpsSalvo>,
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
    /// Expiry frame of an unfinished reload on a previously piloted unit.
    #[serde(skip)]
    fps_parked_reloads: BTreeMap<u64, u32>,
    /// User-configurable FPS fire-rate multiplier in percent (`100` = `1.0x` vanilla ROF; default `300` = `3.0x`).
    #[serde(skip)]
    pub(crate) fps_rof_percent: u16,
    /// User-configurable FPS weapon-range multiplier in percent (`100` = `1.0x` vanilla Range; default `300` = `3.0x`).
    #[serde(skip)]
    pub(crate) fps_range_percent: u16,
    #[serde(skip)]
    fps_drive_options: FpsDriveOptions,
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
    /// Static meshes shared with the last local firing pose, never lockstep state.
    #[serde(skip)]
    pub(crate) fps_cover: std::sync::Arc<FpsCover>,
    /// Transient cell batch collector during `house_blowup` so repeated deaths
    /// coalesce their synchronous navigation rebuilds deterministically.
    #[serde(skip)]
    pub(crate) bulk_nav_defer: Option<Vec<(u16, u16)>>,
    /// Soviet/Yuri per-unit FPS mode state (Boris weapon toggle, virus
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
    pub(crate) fps_open_topped_last_aim: Option<(u64, [f32; 3], [f32; 3], Option<[f32; 3]>, Option<u64>)>,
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
    /// The snapshot load policy decides whether to resume this cursor or apply
    /// the native player-load reset. It is always hashed while live.
    pub(crate) scenario_rng: SimRng,
    /// Main/global RNG — gamemd `g_MainRng` (0x00886B88). This is a
    /// process-global cursor: it is neither part of ScenarioClass saves nor
    /// multiplayer checksums, and the live cursor continues across a load.
    /// The simulation owns this copy alone and draws it through `&mut`; the
    /// app keeps the process cell ([`MainRng`], `install_fresh_process_main`).
    #[serde(skip, default = "deserialized_main_rng_placeholder")]
    pub(crate) main_rng: SimRng,
    /// Map-generator RNG — gamemd `g_MapGenRng` (0x00ABE890). VERA's fresh
    /// fixed-map construction uses `Random__Seed(0)`, matching the verified
    /// native fresh-process state; launch `.SED` generation installs its exact
    /// post-RMG continuation. Bridge repair consumes this stream; destruction
    /// remains Scenario-owned. Stock player loads retain the process cursor
    /// across in-scenario restore and fresh Scenario handoff.
    /// Network starts seed it from the agreed match seed and hash it, since
    /// bridge repair writes its chosen variant into authoritative overlays.
    /// Original Init_Random_Number_System52FC20 leaves this entire object
    /// unchanged; only random-map generation reseeds it at598996.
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
            None,
            &owner,
            &Command::Stop { entity_id: id },
            rules,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default(),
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
        if self.fps_controlled_entity != id {
            // Switching seats must neither carry the previous unit's reload to
            // a new shooter nor bypass it when switching back.
            let now = self.session.binary_frame();
            self.fps_parked_reloads.retain(|_, end| *end > now);
            if let Some(prev) = self.fps_controlled_entity
                && self.fps_fire_cooldown_ticks != 0
            {
                let end = now.saturating_add(u32::from(self.fps_fire_cooldown_ticks));
                self.fps_parked_reloads.insert(prev, end);
            }
            self.fps_fire_cooldown_ticks = id
                .and_then(|next| self.fps_parked_reloads.remove(&next))
                .map_or(0, |end| (end - now) as u16);
        }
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
            let hull = self.fps_hull_steering(uid);
            let now = self.session.binary_frame();
            if let Some(ent) = self.substrate.entities.get_mut(uid) {
                if hull {
                    let heading = ent.body_facing.current(now);
                    ent.body_facing.set(heading, now);
                }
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

    /// 0 = follow on W, 1 = tank, 2 = follow aim even at rest,
    /// 3 = steer under throttle, 4 = move relative to the camera.
    pub fn set_fps_drive_options(
        &mut self,
        damage_percent: u16,
        speed_percent: u16,
        reduction_percent: u16,
        turn_percent: u16,
        steering: u8,
    ) {
        self.fps_drive_options = FpsDriveOptions {
            damage_percent: damage_percent.clamp(25, 500),
            speed_percent: speed_percent.clamp(50, 300),
            reduction_percent: reduction_percent.min(90),
            turn_percent: turn_percent.clamp(50, 400),
            headshot_percent: self.fps_drive_options.headshot_percent,
            steering: match steering {
                1 => HullSteering::Manual,
                2 => HullSteering::FollowMouse,
                3 => HullSteering::Car,
                4 => HullSteering::Directional,
                _ => HullSteering::FollowOnForward,
            },
        };
    }

    pub fn set_fps_headshots(&mut self, enabled: bool, percent: u16) {
        self.fps_drive_options.headshot_percent = if enabled { percent.clamp(125, 500) } else { 100 };
    }

    fn pilot_drive_options(&self) -> FpsDriveOptions {
        if let Some(opts) = self.network_hero_settings() {
            return FpsDriveOptions {
                damage_percent: opts.damage_percent.clamp(25, 500),
                speed_percent: opts.speed_percent.clamp(50, 300),
                reduction_percent: opts.armor_percent.min(90),
                turn_percent: 100,
                headshot_percent: opts.headshot_percent.clamp(100, 500),
                steering: HullSteering::Directional,
            };
        }
        if !self.network_crew_active() && self.session.game_mode().is_single_player() {
            self.fps_drive_options
        } else {
            // Every peer consumes the same world-space Move vector, including
            // campaign pilots. Never read an individual client's steering here.
            FpsDriveOptions {
                steering: HullSteering::Directional,
                ..FpsDriveOptions::default()
            }
        }
    }

    pub fn fps_rof_mult(&self) -> f32 {
        let percent = self.network_hero_settings()
            .map_or(self.fps_rof_percent, |opts| opts.rof_percent);
        f32::from(percent.clamp(25, 1000)) / 100.0
    }

    pub fn fps_range_mult(&self) -> f32 {
        let percent = self.network_hero_settings()
            .map_or(self.fps_range_percent, |opts| opts.range_percent);
        f32::from(percent.clamp(50, 1000)) / 100.0
    }

    /// Fixed input gates are separate from a weapon's ordinary ROF
    /// and from the gap between rounds on a shared launcher.
    fn fps_network_gate(&self, ticks: u16) -> u16 {
        if self.network_crew_active() {
            ((f32::from(ticks) / self.fps_rof_mult()).round() as u16).max(1)
        } else {
            ticks
        }
    }

    pub fn fps_magnet_held(&self) -> Option<u64> {
        self.fps_magnet_held
    }

    pub fn is_magnet_airborne(&self, id: u64) -> bool {
        self.fps_magnet_held == Some(id) || self.fps_magnet_falling.contains(&id)
            || self.network_drivers.holding(id)
    }

    fn clear_fps_magnet_wave_for(&mut self, caster_id: u64) {
        if let Some(wid) = self.active_wave_links.remove(&caster_id) {
            let _ = self.unregister_non_entity_object(wid);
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

    pub fn fps_controlled_entity(&self) -> Option<u64> {
        self.fps_controlled_entity
    }

    pub fn fps_viewer_house_id(&self) -> Option<InternedId> {
        self.fps_viewer_house.or_else(|| self.session.current_house())
    }

    /// Only units belonging to the viewer's own house or an active allied (non-neutral/passive)
    /// house may be possessed or respawned into by FPS mode.
    pub fn house_is_friendly_possessable(
        &self,
        viewer: Option<InternedId>,
        owner: InternedId,
    ) -> bool {
        let Some(viewer_house) = viewer.or_else(|| self.fps_viewer_house_id()) else {
            return false;
        };
        if viewer_house == owner || self.control_projection().can_order(owner) {
            return true;
        }
        let Some(owner_house) = self.houses.get(&owner) else {
            return false;
        };
        if owner_house.multiplay_passive() {
            return false;
        }
        let owner_name = self.interner.resolve(owner);
        if owner_name.eq_ignore_ascii_case("Neutral")
            || owner_name.eq_ignore_ascii_case("Special")
            || owner_name.eq_ignore_ascii_case("Civilian")
        {
            return false;
        }
        self.house_alliances
            .is_allied(&self.interner, viewer_house, owner)
    }

    pub(crate) fn record_fps_possess(&mut self, source: i8, entity_id: Option<u64>) {
        let changed = match entity_id {
            Some(id) => self.fps_possessed_peers.insert(source, id) != Some(id),
            None => self.fps_possessed_peers.remove(&source).is_some(),
        };
        if changed {
            self.pending_fps_possess_notices.push((source, entity_id));
        }
    }

    /// Clear the local unsubmitted OutList (used when a mid-joiner restores a
    /// donor's snapshot so donor's unsubmitted commands never leak into the joiner).
    pub(crate) fn clear_local_commands(&mut self) {
        self.local_commands.clear();
    }

    /// Clear transient, host-local, non-hashed FPS/UI state after restoring a
    /// multiplayer mid-join snapshot.
    pub(crate) fn sanitize_local_state_after_mid_join_restore(&mut self) {
        self.clear_local_commands();
        self.fps_controlled_entity = None;
        self.fps_recent_target = None;
        self.fps_viewer_house = None;
        self.fps_direct_move = None;
        self.fps_moved_hull = None;
        self.fps_firing_held = false;
        self.fps_force_fire_held = false;
        self.fps_impact_events.clear();
        self.fps_impact_seq = 0;
        self.fps_damage_taken_events.clear();
        self.fps_damage_taken_seq = 0;
        self.fps_fire_cooldown_ticks = 0;
        self.fps_pending_infantry_fire = None;
        self.fps_air_landed = false;
        self.fps_aircraft_rtb = None;
        self.fps_aim_world_hint = None;
        self.fps_fire_feedback = None;
        self.fps_miner_auto_return = None;
        self.fps_magnet_beam = None;
        self.fps_magnet_held = None;
        self.fps_magnet_cooldown = 0;
        self.fps_entity_local_bounds.clear();
        self.fps_open_topped_last_aim = None;
        self.pending_fps_possess_notices.clear();
        self.pending_mid_join_notices.clear();
        self.pending_fps_human_kill_notices.clear();
        self.departed_senders.clear();
        self.executed_exit_owner = None;
        self.quit_requested = false;
        self.frame_command_admissions.clear();
        self.crew.clear_local_role_changed();
    }

    /// Capture a deep copy of all deterministic multiplayer `#[serde(skip)]` fields.
    pub(crate) fn capture_multiplayer_mid_join_state(&self) -> MultiplayerMidJoinSimState {
        MultiplayerMidJoinSimState {
            crew: self.crew.clone(),
            network_drivers: self.network_drivers.clone(),
            fps_possessed_peers: self.fps_possessed_peers.clone(),
            fps_bullets: self.fps_bullets.clone(),
            fps_salvos: self.fps_salvos.clone(),
            fps_parked_reloads: self.fps_parked_reloads.clone(),
            fps_drive_options: self.fps_drive_options,
            fps_rof_percent: self.fps_rof_percent,
            fps_range_percent: self.fps_range_percent,
            fps_magnet_falling: self.fps_magnet_falling.clone(),
            fps_magnet_casters: self.fps_magnet_casters.clone(),
            fps_sov_yuri_state: self.fps_sov_yuri_state.clone(),
            fps_passenger_cooldowns: self.fps_passenger_cooldowns.clone(),
            main_rng: self.main_rng.clone(),
            post_load_particle_system_constructed: self
                .post_load_particle_system_constructed
                .is_constructed(),
        }
    }

    /// Install restored deterministic multiplayer `#[serde(skip)]` fields.
    pub(crate) fn install_multiplayer_mid_join_state(&mut self, state: MultiplayerMidJoinSimState) {
        self.crew = state.crew;
        self.network_drivers = state.network_drivers;
        self.fps_possessed_peers = state.fps_possessed_peers;
        self.fps_bullets = state.fps_bullets;
        self.fps_salvos = state.fps_salvos;
        self.fps_parked_reloads = state.fps_parked_reloads;
        self.fps_drive_options = state.fps_drive_options;
        self.fps_rof_percent = state.fps_rof_percent;
        self.fps_range_percent = state.fps_range_percent;
        self.fps_magnet_falling = state.fps_magnet_falling;
        self.fps_magnet_casters = state.fps_magnet_casters;
        self.fps_sov_yuri_state = state.fps_sov_yuri_state;
        self.fps_passenger_cooldowns = state.fps_passenger_cooldowns;
        self.main_rng = state.main_rng;
        self.post_load_particle_system_constructed =
            crate::sim::ore_twinkle::PostLoadGasCloud::from_constructed(
                state.post_load_particle_system_constructed,
            );
    }

    pub(crate) fn crew_contains_source(&self, source: i8) -> bool {
        self.crew.has_seat(source)
    }

    /// Drain synchronized FPS possession notices `(sender_index, entity_id)` for HUD chat/banner output.
    pub fn take_fps_possess_notices(&mut self) -> Vec<(i8, Option<u64>)> {
        std::mem::take(&mut self.pending_fps_possess_notices)
    }

    pub fn has_mid_join_notices(&self) -> bool {
        !self.pending_mid_join_notices.is_empty()
    }

    /// Drain synchronized mid-join admission notices `(sender_index)` for HUD toasts.
    pub fn take_mid_join_notices(&mut self) -> Vec<i8> {
        std::mem::take(&mut self.pending_mid_join_notices)
    }

    pub fn has_fps_human_kill_notices(&self) -> bool {
        !self.pending_fps_human_kill_notices.is_empty()
    }

    /// Drain synchronized human-vs-human FPS kill notices for special broadcast & kill feed.
    pub fn take_fps_human_kill_notices(&mut self) -> Vec<FpsHumanKillNotice> {
        std::mem::take(&mut self.pending_fps_human_kill_notices)
    }

    /// Active FPS possessions `(optional sender index, entity_id)` without
    /// touching the entity store (safe on a detached presentation copy).
    pub fn fps_possessed_actor_ids(&self) -> Vec<(Option<i8>, u64)> {
        let mut out = Vec::with_capacity(self.fps_possessed_peers.len() + 1);
        for (&source, &id) in &self.fps_possessed_peers {
            out.push((Some(source), id));
        }
        if let Some(local_id) = self.fps_controlled_entity
            && !out.iter().any(|&(_, id)| id == local_id)
        {
            out.push((None, local_id));
        }
        out
    }

    /// Active FPS possessions `(optional sender index, entity_id)` for overhead markers/names.
    pub fn fps_possessed_actors(&self) -> Vec<(Option<i8>, u64)> {
        let mut out = Vec::with_capacity(self.fps_possessed_peers.len() + 1);
        for (&source, &id) in &self.fps_possessed_peers {
            if self
                .substrate
                .entities
                .get(id)
                .is_some_and(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo())
            {
                out.push((Some(source), id));
            }
        }
        if let Some(local_id) = self.fps_controlled_entity
            && !out.iter().any(|&(_, id)| id == local_id)
            && self
                .substrate
                .entities
                .get(local_id)
                .is_some_and(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo())
        {
            out.push((None, local_id));
        }
        out
    }

    pub fn set_fps_cover(&mut self, cover: std::sync::Arc<FpsCover>) {
        if !self.session.game_mode().is_network() {
            self.fps_cover = cover;
        }
    }

    /// Sync tight entity-local 3D model AABB offsets `(min_off, max_off)` from 3D presentation
    /// so FPS ray/bullet hit detection binds directly to actual rendered solid model content.
    pub fn update_fps_entity_local_bounds(&mut self, updates: &[(u64, [f32; 3], [f32; 3])]) {
        // Per-view meshes, LOD and local calibration are never lockstep input.
        if self.network_crew_active() {
            return;
        }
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
                && ent.category() == EntityCategory::Unit
                && let Some(disguise) = ent.seldom.disguise.as_mut()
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

    /// Only designation and control weapons get an aim cone or a moving
    /// target. Ordinary FPS weapons use the world point picked on the trigger.
    pub fn fps_uses_target_lock(&self, id: u64, rules: &RuleSet) -> bool {
        let Some(unit) = self.substrate.entities.get(id) else { return false };
        let kind = self.interner.resolve(unit.type_ref());
        match kind.to_ascii_uppercase().as_str() {
            "BORIS" => return self.fps_boris_is_airstrike_mode(id),
            // The exact hit selects the Boomer weapon. A nearby land target must not steal a water shot.
            "BSUB" => return false,
            "SPY" | "TELE" | "V3" | "DRED" | "DREAD" | "VLAD" | "CARRIER" | "ZEP" => return true,
            _ if unit.category() == EntityCategory::Aircraft => return true,
            _ => {}
        }
        self.fps_aim_weapon(id, rules)
            .and_then(|w| rules.weapon_warhead(w))
            .is_some_and(|wh| wh.mind_control)
    }

    /// The active IFV passenger selects the gunner slot. Retail CRMindControl
    /// and CRSuperMindBlast are psychic area weapons, despite their names.
    pub fn fps_gunner_psi_pulse(&self, id: u64, rules: &RuleSet) -> bool {
        self.substrate.entities.get(id)
            .and_then(|unit| self.object_type(unit.type_ref(), rules))
            .is_some_and(|obj| obj.gunner)
            && self.fps_aim_weapon(id, rules).is_some_and(|weapon|
                weapon.area_fire && rules.weapon_warhead(weapon).is_some_and(|wh| wh.psychic_damage))
    }

    pub fn fps_gunner_shot(&self, id: u64, rules: &RuleSet) -> Option<GunnerShot> {
        let unit = self.substrate.entities.get(id)?;
        if !self.object_type(unit.type_ref(), rules)?.gunner {
            return None;
        }
        self.fps_aim_weapon(id, rules).map(|w| GunnerShot::for_weapon(w, rules))
    }

    fn fps_aim_weapon<'r>(&self, id: u64, rules: &'r RuleSet) -> Option<&'r crate::rules::weapon_type::WeaponType> {
        let unit = self.substrate.entities.get(id)?;
        let obj = rules.object(self.interner.resolve(unit.type_ref()))?;
        if obj.gunner {
            return fps_specials_b::gunner_weapon(unit, obj, rules);
        }
        let slot = usize::from(unit.is_fully_deployed() && obj.weapon_at(1).is_some());
        let elite = unit.veterancy.rank_kind() == crate::sim::combat::veterancy::VeterancyRank::Elite;
        let weapon = if elite { obj.elite_weapon_at(slot) } else { None };
        weapon.or_else(|| obj.weapon_at(slot)).and_then(|name| rules.weapon(name))
    }

    /// Choose the same side of an alliance for convergence as for the swept
    /// projectile. A possessed campaign soldier can belong to an allied house.
    pub fn fps_shot_owner_filter(
        &self, actor: u64, force: bool, rules: &RuleSet,
    ) -> Option<(InternedId, bool)> {
        let unit = self.substrate.entities.get(actor)?;
        let repair = self.fps_aim_weapon(actor, rules).is_some_and(|w| w.damage < 0);
        if !repair && force {
            return None;
        }
        Some((self.fps_damage_owner(unit.owner()), repair))
    }

    /// Resolve while the entity store is attached. Drawing only needs the
    /// owning House and the immutable wall and terrain grids for its ray.
    pub fn fps_aim_wall_owner(&self, actor: u64, rules: &RuleSet) -> Option<InternedId> {
        let unit = self.substrate.entities.get(actor)?;
        if self.fps_aim_weapon(actor, rules)
            .and_then(|w| w.projectile.as_deref())
            .and_then(|p| rules.projectile(p))
            .is_some_and(|p| !p.subject_to_walls)
        {
            return None;
        }
        Some(self.fps_damage_owner(unit.owner()))
    }

    pub fn fps_aim_wall_t(&self, owner: InternedId, start: [f32; 3], delta: [f32; 3], rules: &RuleSet) -> Option<f32> {
        self.fps_wall_hit(start, delta, owner, rules, rules.overlay_registry())
            .map(|h| h.0)
    }

    /// Traverse the exact cells crossed by the segment in order, including
    /// short corner crossings between terrain samples. Shared by aim and fire.
    fn fps_wall_hit(
        &self, start: [f32; 3], delta: [f32; 3], owner: InternedId,
        rules: &RuleSet, registry: &crate::rules::overlay_types::OverlayTypeRegistry,
    ) -> Option<(f32, (u16, u16))> {
        let grid = self.overlay_grid.as_ref()?;
        let terrain = self.resolved_terrain.as_ref()?;
        let axis = |p: f32, d: f32| {
            let cell = p.floor();
            if d.abs() < 1e-6 {
                return (cell as i32, 0, f32::INFINITY, f32::INFINITY);
            }
            let boundary = if d > 0.0 { cell + 1.0 } else { cell };
            (cell as i32, d.signum() as i32, (boundary - p) / d, d.abs().recip())
        };
        let (mut x, sx, mut tx, dx) = axis(start[0], delta[0]);
        let (mut z, sz, mut tz, dz) = axis(start[2], delta[2]);
        let steps = (delta[0].abs() + delta[2].abs()).ceil().min(8192.0) as usize + 2;
        for _ in 0..steps {
            if let (Ok(rx), Ok(ry)) = (u16::try_from(x), u16::try_from(z))
                && let cell = grid.cell(rx, ry)
                && let Some(id) = cell.overlay_id
                && registry.flags(id).is_some_and(|f| f.wall)
                && !(rules.allied_wall_transparency && cell.wall_owner.is_some_and(|wall_owner|
                    self.house_alliances.is_allied(&self.interner, owner, wall_owner)))
                && let Some(ground) = terrain.cell(rx, ry)
            {
                let y = f32::from(ground.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD;
                let local = [start[0] - x as f32 - 0.5, start[1] - y, start[2] - z as f32 - 0.5];
                if let Some(t) = fps_wall_panel_t(registry.name(id).unwrap_or_default(), cell.overlay_data, local, delta) {
                    return Some((t, (rx, ry)));
                }
            }
            let next = tx.min(tz);
            if next > 1.0 { break; }
            if tx == next { x += sx; tx += dx; }
            if tz == next { z += sz; tz += dz; }
        }
        None
    }

    /// Whether the FPS player selected Boris's airstrike designator with R.
    pub fn fps_boris_is_airstrike_mode(&self, unit_id: u64) -> bool {
        self.fps_sov_yuri_state.boris_mode.get(&unit_id)
            == Some(&fps_units_sov_yuri::FpsBorisWeaponMode::LaserAirstrike)
    }

    /// Target an exposed water surface with a torpedo. The reticle can ask
    /// about a cell even while the simulation thread owns the entity store.
    pub fn fps_boomer_land_cell(&self, x: u16, y: u16) -> bool {
        use crate::sim::combat::combat_weapon::{TargetFacts, cell_target_facts};
        match cell_target_facts(x, y, self.resolved_terrain.as_ref()) {
            TargetFacts::Cell { land_type, tile_in_water_set, bridge_flag } =>
                bridge_flag || (land_type != crate::rules::terrain_rules::LandType::Water.as_index()
                    && !tile_in_water_set),
            _ => false,
        }
    }

    /// BSUB uses the same LandTargeting=2 / NavalTargeting=7 decision as RTS
    /// (TechnoClass::What_Weapon_Should_I_Use, 0x006F3671 and 0x006F3754).
    /// For a hull overlapping the coast use its occupied cell, not the terrain
    /// behind it. The HUD and both firing paths consume this same decision.
    pub fn fps_boomer_uses_cruise(
        &self, actor: u64, hit: Option<u64>, point: [f32; 3], rules: &RuleSet,
    ) -> bool {
        use crate::sim::combat::{TargetKind, combat_weapon};
        let Some(unit) = self.substrate.entities.get(actor) else { return false };
        let Some(obj) = self.object_type(unit.type_ref(), rules) else { return false };
        let target = hit.map(TargetKind::Entity).unwrap_or_else(||
            TargetKind::Cell(point[0].floor() as u16, point[2].floor() as u16));
        combat_weapon::select_weapon_against(
            rules, unit, obj, &combat_weapon::attacker_facts(unit, obj),
            Some(&target), self, &self.interner, self.resolved_terrain.as_ref(),
            Some(&self.house_alliances),
        ).is_some_and(|(slot, _)| slot == 1)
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
        effects: &mut FrameEffects<'_>,
    ) -> FpsInteractResult {
        if let Some(result) = fps_units_allied::fps_engineer_disarm(self, unit_id, target_id, rules) {
            return result;
        }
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
        effects: &mut FrameEffects<'_>,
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

    /// Whether a structure has live electrical power (online, not EMP'd, and
    /// either non-`Powered=` / zero-drain or its house has full power).
    pub fn fps_structure_has_power(
        &self,
        owner: crate::sim::intern::InternedId,
        type_ref: crate::sim::intern::InternedId,
        online: bool,
        emp_remaining: i32,
        rules: &RuleSet,
    ) -> bool {
        if !online || emp_remaining > 0 {
            return false;
        }
        let Some(obj) = self.object_type(type_ref, rules) else {
            return true;
        };
        if !obj.powered || crate::sim::power_system::native_building_power_drain(obj.power) <= 0 {
            return true;
        }
        self.power_states
            .get(&owner)
            .is_none_or(crate::sim::power_system::PowerState::has_full_power)
    }

    /// Drive units steer with their hull. Hovercraft, walkers, aircraft
    /// and swimming units retain directional movement.
    pub fn fps_hull_steering(&self, id: u64) -> bool {
        self.substrate.entities.get(id).is_some_and(|unit| {
            unit.category() == EntityCategory::Unit && unit.locomotor.as_ref().is_some_and(|loco|
                loco.active_kind() == crate::rules::locomotor_type::LocomotorKind::Drive
                    && matches!(loco.speed_type(), SpeedType::Track | SpeedType::Wheel))
        })
    }

    /// Same full-direction table as native locomotion. Sample about zero
    /// at extra precision so integer rounding stays symmetric in reverse.
    pub fn fps_hull_axis(facing: u16) -> [f32; 2] {
        crate::util::native_trig::facing_step_world_xy([0, 0], facing, 65536)
            .map(|v| v as f32 / 65536.)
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

    /// Keeps `substrate.raw_cell_occupation` aligned with `substrate.occupancy`
    /// on `(rx, ry)` for mobile categories moved directly by FPS controls.
    /// Without this sync, `Find_Nearby_Passable_Cell` (e.g. unit-crate fallback)
    /// sees the FPS actor's current cell as empty (`0x00`), returns that same
    /// cell, fails `foot_can_enter` against `occupancy`, and discards the crate
    /// unit into money while leaving stale raw bits on cells the actor left.
    fn sync_fps_raw_cell_occupation(
        &mut self,
        rx: u16,
        ry: u16,
        category: Option<EntityCategory>,
    ) {
        use crate::sim::movement::locomotor::MovementLayer;
        use crate::sim::occupancy::{
            OBJECT_OCCUPATION_BIT, RawCellKey, VEHICLE_OCCUPATION_BIT,
            infantry_raw_occupation_mask,
        };
        let sync_unit = category.is_none() || category == Some(EntityCategory::Unit);
        let sync_infantry = category.is_none() || category == Some(EntityCategory::Infantry);
        let sync_aircraft = category.is_none() || category == Some(EntityCategory::Aircraft);
        if !sync_unit && !sync_infantry && !sync_aircraft {
            return;
        }
        let has_terrain_prop = sync_aircraft
            && self
                .terrain_objects
                .id_at((rx, ry))
                .is_some_and(|tid| self.terrain_objects.get(tid).is_some_and(|o| o.is_live()));
        for layer in [MovementLayer::Ground, MovementLayer::Bridge] {
            let mut has_unit = false;
            let mut has_aircraft = false;
            let mut infantry_entries: Vec<(u8, InternedId)> = Vec::new();
            if let Some(occ) = self.substrate.occupancy.get(rx, ry) {
                for occupant in &occ.occupants {
                    if occupant.layer != layer {
                        continue;
                    }
                    let Some(ent) = self.substrate.entities.get(occupant.entity_id) else {
                        continue;
                    };
                    match ent.category() {
                        EntityCategory::Unit if sync_unit => has_unit = true,
                        EntityCategory::Aircraft if sync_aircraft => has_aircraft = true,
                        EntityCategory::Infantry if sync_infantry => {
                            let coord = crate::sim::movement::ground_pose::position_world_coord(
                                &ent.position,
                            );
                            let mask = infantry_raw_occupation_mask(
                                crate::util::fixed_math::SimFixed::from_num(
                                    coord.x.rem_euclid(256),
                                ),
                                crate::util::fixed_math::SimFixed::from_num(
                                    coord.y.rem_euclid(256),
                                ),
                            );
                            infantry_entries.push((mask, ent.owner()));
                        }
                        _ => {}
                    }
                }
            }
            let raw = &mut self.substrate.raw_cell_occupation;
            if sync_unit {
                match (has_unit, layer) {
                    (true, MovementLayer::Ground) => {
                        raw.mark_ground(rx, ry, VEHICLE_OCCUPATION_BIT)
                    }
                    (true, MovementLayer::Bridge) => raw.mark_deck(rx, ry, VEHICLE_OCCUPATION_BIT),
                    (false, MovementLayer::Ground) => {
                        raw.clear_ground(rx, ry, VEHICLE_OCCUPATION_BIT)
                    }
                    (false, MovementLayer::Bridge) => {
                        raw.clear_deck(rx, ry, VEHICLE_OCCUPATION_BIT)
                    }
                    _ => {}
                }
            }
            if sync_infantry {
                raw.write_occupant(RawCellKey::Real(rx, ry), layer, 0x1F, None, false);
                for (mask, owner) in infantry_entries {
                    raw.write_occupant(RawCellKey::Real(rx, ry), layer, mask, Some(owner), true);
                }
            }
            if sync_aircraft {
                match (has_aircraft, layer) {
                    (true, MovementLayer::Ground) => raw.mark_ground(rx, ry, OBJECT_OCCUPATION_BIT),
                    (true, MovementLayer::Bridge) => raw.mark_deck(rx, ry, OBJECT_OCCUPATION_BIT),
                    (false, MovementLayer::Ground) if !has_terrain_prop => {
                        raw.clear_ground(rx, ry, OBJECT_OCCUPATION_BIT)
                    }
                    (false, MovementLayer::Bridge) => {
                        raw.clear_deck(rx, ry, OBJECT_OCCUPATION_BIT)
                    }
                    _ => {}
                }
            }
        }
    }

    /// Keeps `substrate.occupancy`, `substrate.raw_cell_occupation`, and
    /// `entity.lifecycle.cell_marked` consistent after direct FPS position/layer
    /// changes (walk, takeoff, teleport, Magnetron lift).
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
            category,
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
                e.category(),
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
            self.sync_fps_raw_cell_occupation(old_rx, old_ry, None);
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
            self.sync_fps_raw_cell_occupation(old_rx, old_ry, Some(category));
            if (new_rx, new_ry) != (old_rx, old_ry) {
                self.sync_fps_raw_cell_occupation(new_rx, new_ry, Some(category));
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
            self.sync_fps_raw_cell_occupation(new_rx, new_ry, Some(category));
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
        self.sync_fps_raw_cell_occupation(old_rx, old_ry, Some(category));
        if (new_rx, new_ry) != (old_rx, old_ry) {
            self.sync_fps_raw_cell_occupation(new_rx, new_ry, Some(category));
        }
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
            &mut FrameEffects::default(),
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
        let effects = &mut FrameEffects::default();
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
        let effects = &mut FrameEffects::default();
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
                            ent.seldom.native_crush_immunity.revoke();
                        }
                    }
                    let _ = self.substrate.mission_assign_exact(
                        id,
                        crate::sim::mission::MissionId::from_known(
                            crate::sim::mission::MissionType::Guard,
                        ),
                        self.session.binary_frame(),
                    );
                    let _ = self.assign_destination_represented(id, None, rules, effects);
                    Ok(false)
                } else {
                    if !self.can_deploy_slash_unload(id, rules) {
                        return Err("当前位置或状态无法部署");
                    }
                    let _ = self.infantry_mission_unload(id, rules, effects);
                    let mut after_doing = self
                        .substrate
                        .entities
                        .get(id)
                        .and_then(|e| e.mission_leaf.as_infantry().map(|s| s.doing()))
                        .unwrap_or(0);
                    if !matches!(after_doing, 27..=30) {
                        if self.infantry_do_action(id, 28, true, rules, effects).unwrap_or(false) {
                            after_doing = self
                                .substrate
                                .entities
                                .get(id)
                                .and_then(|e| e.mission_leaf.as_infantry().map(|s| s.doing()))
                                .unwrap_or(0);
                            if matches!(after_doing, 27..=30)
                                && let Some(ent) = self.substrate.entities.get_mut(id)
                                && !object.deployed_crushable
                            {
                                ent.seldom.native_crush_immunity.grant();
                            }
                        }
                    }
                    if !matches!(after_doing, 27..=30) && !object.deploy_fire {
                        return Err("当前位置无法部署");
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
                let is_mcv = crate::sim::mcv_deploy::is_mcv(self, ent_ref, rules);
                let fires_on_deploy = crate::sim::deploy::unit_fires_on_deploy(self, ent_ref, rules);
                let is_simple = crate::sim::unit_simple_deploy::is_simple_deployer(self, ent_ref, rules);
                let is_transport =
                    crate::sim::transport_unload::is_vehicle_transport_type(self, ent_ref, rules);
                let deploy_to_land = rules.object(&raw_type).is_some_and(|o| o.deploy_to_land);

                if is_mcv {
                    if !self.can_deploy_slash_unload(id, rules) {
                        return Err("当前地形或状态无法展开基地车");
                    }
                    let can_place_here = {
                        let Some((yard, cell)) = self.substrate.entities.get(id).and_then(|e| {
                            Some((
                                crate::sim::mcv_deploy::deploys_into(self, e, rules)?,
                                (e.position.rx() as i16, e.position.ry() as i16),
                            ))
                        }) else {
                            return Err("当前地形或状态无法展开基地车");
                        };
                        let origin = (cell.0.wrapping_sub(1), cell.1.wrapping_sub(1));
                        self.foot_mark_remove(id, rules, overlay_registry, effects);
                        let ok = crate::sim::build_site::can_place_building_at(
                            self,
                            rules,
                            overlay_registry,
                            yard,
                            origin,
                            None,
                            None,
                            None,
                        );
                        self.foot_mark_put(id, rules, overlay_registry, effects);
                        ok
                    };
                    if !can_place_here {
                        return Err("当前地形或空间不足，无法展开基地车");
                    }
                    if !crate::sim::deploy::issue_order(self, id, rules, effects) {
                        return Err("当前地形或状态无法展开基地车");
                    }
                    self.substrate
                        .mission_commence_exact(id, self.session.binary_frame())
                        .map_err(|_| "无法开始展开")?;
                    self.fps_direct_move = None;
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
                        if !self.can_deploy_slash_unload(id, rules) {
                            return Err("当前位置或地形无法部署");
                        }
                        if deploy_to_land
                            && !self.substrate.entities.get(id).is_some_and(|e| {
                                self.can_deploy_to_land_at(
                                    id,
                                    (e.position.rx(), e.position.ry()),
                                    rules,
                                )
                            })
                        {
                            return Err("下面地形不够平，无法部署");
                        }
                        if self.unit_simple_mission_unload(id, rules, effects).is_err() {
                            return Err("当前位置无法部署");
                        }
                        let now_active = self.substrate.entities.get(id).is_some_and(|e| {
                            e.is_fully_deployed() || e.unit_deploying() || e.landing_for_deploy()
                        });
                        if !now_active {
                            return Err("当前位置无法部署");
                        }
                        if deploy_to_land {
                            self.fps_air_landed = true;
                        }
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
                        if !self.undeploy_building(id, false, rules, overlay_registry, effects) {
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
        let walking = if self.fps_controlled_entity == Some(entity_id)
            && !self.network_tactical_move(entity_id)
        {
            self.fps_direct_move.is_some_and(|(vx, vz, _)| vx.hypot(vz) > 1e-3)
        } else {
            self.network_drivers.moved(entity_id)
        };
        walking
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
        self.step_fps_direct_control_with_effects(rules, overlay_registry, &mut FrameEffects::default());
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
        effects: &mut FrameEffects<'_>,
    ) {
        self.step_pilot_motion(rules,overlay_registry,effects,self.fps_firing_held);
    }

    pub(super) fn step_pilot_motion(
        &mut self,
        rules: Option<&crate::rules::ruleset::RuleSet>,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
        turn_for_shot:bool,
    ) {
        let Some(id) = self.fps_controlled_entity else {
            return;
        };
        if rules.is_some_and(|r| crate::sim::mcv_deploy::deploying(self, id, r)) {
            return;
        }
        // A borrowed Jumpjet must finish its own approach, drop and restoration.
        // Do not clear its NavCom or drive it as player-controlled aircraft.
        if self.is_magnet_airborne(id) || self.substrate.entities.get(id)
            .is_some_and(|e| e.lift.swap_active() || e.is_falling_down())
        {
            // Input is sent only on change. Keep the last request for touchdown.
            return;
        }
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
        // An armed defense structure also stays stationary, while still letting
        // its gattling spool and its turret track the player's aim heading.
        if self
            .substrate
            .entities
            .get(id)
            .is_some_and(|e| !fps_specials_a::fps_direct_drive_allowed(e.category()))
        {
            let has_power = rules.is_none_or(|r| {
                self.substrate.entities.get(id).is_some_and(|e| {
                    self.fps_structure_has_power(
                        e.owner(),
                        e.type_ref(),
                        e.building_online(),
                        e.emp_remaining(),
                        r,
                    )
                })
            });
            if !has_power {
                return;
            }
            self.step_fps_gattling(id, rules, effects);
            if let Some((_, _, aim_facing)) = self.fps_direct_move {
                let binary_frame = self.session.binary_frame();
                let def_turret = rules.and_then(|r| {
                    let ent = self.substrate.entities.get(id)?;
                    let obj = self.object_type(ent.type_ref(), r)?;
                    ((obj.has_turret || obj.turret_anim_is_voxel)
                        && fps_specials_a::fps_is_defense_structure(obj, r))
                    .then(|| fps_turret_rot_from(Some(obj)))
                });
                if let (Some(rot), Some(ent)) = (def_turret, self.substrate.entities.get_mut(id)) {
                    // Building voxel turrets (`shp.rs:emit_building_turret_vxl`)
                    // read PrimaryFacing (`body_facing`), while the base SHP/3D
                    // mesh stays fixed. Keep both facing owners in sync.
                    ent.body_facing.set_rot(rot);
                    ent.body_facing.set(aim_facing, binary_frame);
                    if let Some(barrel) = ent.barrel_facing.as_mut() {
                        barrel.set_rot(rot);
                        barrel.set(aim_facing, binary_frame);
                    }
                }
            }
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
            is_amphibious_mover,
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
                "DRED" | "DREAD" | "VLAD" | "V3" | "BSUB" | "AEGIS" | "ZEP" | "CARRIER" | "CAOS" | "DISK"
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
            // Both infantry use the same JumpjetHeight as their RTS locomotor.
            // The aircraft FlightLevel floor used to raise just the piloted soldier.
            let target_fl = if ent.category() == EntityCategory::Infantry && loco_is_air {
                obj.map_or(default_fl, |o| o.jumpjet_params.height)
                    .max(2 * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS)
            } else {
                obj.map_or(default_fl, |o| o.flight_level(default_fl)).max(620)
            };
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
            let is_amphibious_mover = matches!(speed_type, SpeedType::Hover | SpeedType::Amphibious)
                || obj.is_some_and(|o| {
                    matches!(
                        o.movement_zone,
                        crate::rules::locomotor_type::MovementZone::AmphibiousDestroyer
                            | crate::rules::locomotor_type::MovementZone::Amphibious
                    )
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
                is_amphibious_mover,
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
                        ground_z_lep + target_flight_level.min(420)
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

        let hull_drive = self.fps_hull_steering(id);
        let fixed_attack = turn_for_shot && !steady_hull && !movement_locked
            && !effectively_airborne && cat==EntityCategory::Unit
            && self.substrate.entities.get(id).is_some_and(|unit|unit.barrel_facing.is_none()
                && !rules.and_then(|r|self.object_type(unit.type_ref(),r)).is_some_and(|o|o.has_turret));
        let drive = self.pilot_drive_options();
        // An idle look has zero movement. A miner or aircraft returning to
        // base supplies its own nonzero direction, which the mouse must not override.
        let mouse_steer = drive.steering == HullSteering::FollowMouse
            && (manual_moving || (vx == 0.0 && vz == 0.0));
        let steering = hull_drive && (manual_moving || fixed_attack || mouse_steer) && !movement_locked;
        let (vx, vz) = if steering {
            // The existing Move record is a vector in world space. Recover
            // signed throttle and steering in the transmitted aim frame.
            // Reconstruct travel from the simulated hull, never the camera.
            let [ax, az] = Self::fps_hull_axis(aim_facing);
            let throttle = vx * ax + vz * az;
            let steering_input = vz * ax - vx * az;
            let steer = match drive.steering {
                HullSteering::Car if throttle.abs() < 0.20 => 0.0,
                HullSteering::Car => steering_input * throttle.signum(),
                HullSteering::Directional => 0.0,
                _ => steering_input,
            };
            let unit = self.substrate.entities.get_mut(id).expect("live pilot");
            let heading = unit.body_facing.current(binary_frame);
            let follow_aim = matches!(drive.steering, HullSteering::FollowOnForward | HullSteering::FollowMouse)
                && throttle >= 0.20 && steer.abs() <= 0.20;
            let directional = drive.steering == HullSteering::Directional && manual_moving;
            let base = u32::from(body_rot) * if speed_type == SpeedType::Track { 224 } else { 144 };
            let scale = |v: u32| ((v * u32::from(drive.turn_percent) + 50) / 100) as u16;
            let increment = scale(base);
            let heading = if steer > 0.20 {
                heading.wrapping_add(increment)
            } else if steer < -0.20 {
                heading.wrapping_sub(increment)
            } else if follow_aim || mouse_steer || fixed_attack || directional {
                let goal = if directional && !fixed_attack {
                    Self::world_dir_to_ra2_facing(vx, vz)
                } else {
                    aim_facing
                };
                let delta = i32::from(goal.wrapping_sub(heading) as i16);
                let limit = i32::from(scale(base.max(768)));
                heading.wrapping_add(delta.clamp(-limit,limit) as u16)
            } else {
                heading
            };
            unit.body_facing.snap(heading, binary_frame);
            let [hx, hz] = Self::fps_hull_axis(heading);
            // Pivot first when the target is behind the vehicle. Ramp up
            // speed through a tight turn and always drive along the tracks.
            let throttle = if throttle.abs() < 0.20 {
                0.
            } else if follow_aim {
                throttle * ((hx * ax + hz * az) * 2.0).clamp(0.0, 1.0)
            } else {
                throttle
            };
            if directional { (vx, vz) } else { (hx * throttle, hz * throttle) }
        } else {
            (vx, vz)
        };
        let lep_per_tick =
            crate::util::fixed_math::ra2_speed_to_leptons_per_frame(raw_speed).max(10) as f32;
        let lep_per_tick = if manual_moving && drive.speed_percent != 100 {
            let scaled = lep_per_tick * f32::from(drive.speed_percent) / 100.0;
            // Crush effects run on the destination cell. A speed boost must
            // not let even a sprinting modded crusher skip an entire cell.
            if drive.speed_percent > 100 && !effectively_airborne
                && (crusher_cap.can_crush_units() || crusher_all_walls)
            {
                let limit = 255.0 / vx.hypot(vz).max(1.0);
                scaled.min(limit.max(lep_per_tick))
            } else {
                scaled
            }
        } else {
            lep_per_tick
        };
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
                if is_amphibious_mover {
                    // Amphibious / Hovercraft traverse both Water and normal land, blocked only by cliffs/walls unless on bridge.
                    if is_blocked_rock_wall && !cand_on_bridge && !on_low_bridge {
                        return false;
                    }
                } else {
                    match speed_type {
                        SpeedType::Float | SpeedType::FloatBeach => {
                            // Keep edge spawns movable within their current cell.
                            if (ux != old_rx || uy != old_ry)
                                && !fps_terrain::shore_admits_naval(cell, speed_type)
                            {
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

        let point_allowed = |xy: [i32; 2]| {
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
        let move_allowed = |xy: [i32; 2]| {
            if manual_moving && drive.speed_percent > 100 && !effectively_airborne {
                // Fast modded vehicles can travel several cells per tick at 3x.
                // Check intermediate ground, walls and units before taking a step.
                let dx = xy[0].saturating_sub(cur_xy[0]);
                let dy = xy[1].saturating_sub(cur_xy[1]);
                let steps = dx.unsigned_abs().max(dy.unsigned_abs()).div_ceil(64);
                // Even Speed=100 at 3x with sprint is under five cells.
                if steps > 20 {
                    return false;
                }
                let steps = steps as i32;
                for i in 1..steps {
                    if !point_allowed([cur_xy[0] + dx * i / steps, cur_xy[1] + dy * i / steps]) {
                        return false;
                    }
                }
            }
            point_allowed(xy)
        };
        let (mut best_x, mut best_y) = (cur_xy[0], cur_xy[1]);
        if moving {
            let cand_xy = [cur_xy[0].saturating_add(dx_lep), cur_xy[1].saturating_add(dy_lep)];
            if move_allowed(cand_xy) {
                best_x = cand_xy[0];
                best_y = cand_xy[1];
            } else if !hull_drive && dx_lep != 0 && move_allowed([cand_xy[0], cur_xy[1]]) {
                best_x = cand_xy[0];
            } else if !hull_drive && dy_lep != 0 && move_allowed([cur_xy[0], cand_xy[1]]) {
                best_y = cand_xy[1];
            }
        }

        // Rotation and blocked throttle cannot advance tracks or crush.
        let moving = [best_x, best_y] != cur_xy;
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
                if moving && !steering && !fixed_attack && (has_turret || !self.fps_firing_held || steady_hull) {
                    let move_facing = Self::world_dir_to_ra2_facing(vx, vz);
                    let reverse_angle = (move_facing.wrapping_sub(aim_facing)) as i16;
                    if has_turret && reverse_angle.unsigned_abs() > 24576 {
                        // Reversing a turreted vehicle with `S`: keep hull facing forward, reverse tracks cleanly.
                    } else {
                        // Native `ROT=`: the hull eases onto the travel heading
                        // over several ticks instead of snapping to it.
                        ent.body_facing.set_rot(body_rot);
                        ent.body_facing.set(move_facing, binary_frame);
                    }
                } else if !hull_drive && !has_turret && !steady_hull {
                    // Other turretless locomotors swing toward the pilot's aim
                    // while actually engaging, and only past a deadzone, so
                    // small idle mouse jitter never wiggles the whole vehicle.
                    let heading = ent.body_facing.current(binary_frame);
                    let aim_error = (aim_facing.wrapping_sub(heading)) as i16;
                    if fixed_attack && aim_error.unsigned_abs() > 512 {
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
                // Hover's altitude_step (0x00513D20) also runs while driving.
                // Carry its height over the new terrain instead of grounding the
                // hull each time WASD changes the horizontal position.
                let hover_height = if ent.locomotor.as_ref().is_some_and(|loco|
                    loco.active_kind() == crate::rules::locomotor_type::LocomotorKind::Hover)
                {
                    crate::sim::movement::air_movement::current_fly_height(ent, terrain_ref)
                } else { 0 };
                ent.position.put_world_xy([best_x, best_y]);
                if !is_airborne {
                    ent.on_bridge.store(new_on_bridge);
                    if let Some(loco) = ent.locomotor.as_mut() {
                        loco.store_ground_layer(new_on_bridge);
                    }
                    ent.position.set_height(new_on_bridge, hover_height, terrain_ref, path_ref);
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
                    air_ground_z_lep + target_flight_level.min(420)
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
        if cat == EntityCategory::Unit && (best_x != cur_xy[0] || best_y != cur_xy[1]) {
            self.fps_moved_hull = Some((id, binary_frame));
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
                if let Some(sound) = reg
                    .flags(oid)
                    .and_then(|f| f.crush_sound.as_deref())
                    .map(|name| r.sound_name(name))
                    && let Some(actor) = self.substrate.entities.get(id)
                {
                    self.sound_events
                        .emit(SimSoundEvent::wall_crushed(sound, &actor.position));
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
                        UninitContext::new(r).with_effects(effects),
                    );
                    self.apply_lifecycle_request(
                        crate::sim::lifecycle_request::LifecycleRequest::Uninit {
                            stable_id: victim,
                            reason: crate::sim::lifecycle_request::UninitReason::Crush,
                        },
                        r,
                        effects,
                    );
                    self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                    self.fps_impact_events.push(FpsImpactEvent {
                        headshot_kill: false,
                        gunner: None,
                        passenger: None,
                        launch_port: None,
                        shooter_id: self.fps_controlled_entity,
                        contact_only: false,
                        secondary_hit: false,
                        missile: false,
                        sonic: false,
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
        if let Some(r) = rules {
            let cell_changed = new_rx != old_rx || new_ry != old_ry;
            if !effectively_airborne && (moving || cell_changed) {
                let _ = self.pickup_crate_at(
                    id,
                    (new_rx as i16, new_ry as i16),
                    r,
                    overlay_registry,
                    effects,
                );
            }
            if !effectively_airborne && cell_changed {
                self.foot_per_cell_process(
                    id,
                    crate::sim::movement::PerCellReason::Arrival,
                    r,
                    overlay_registry,
                    effects,
                );
            } else if effectively_airborne {
                self.dispatch_airborne_cell_tag_event(
                    id,
                    UninitContext::new(r).with_effects(effects),
                );
                if cell_changed {
                    self.discover_on_open_ground_after_cell_entry(
                        id,
                        (new_rx, new_ry),
                        UninitContext::new(r).with_effects(effects),
                    );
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
        effects: &mut FrameEffects<'_>,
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
        self.fps_combat_capability(ent, in_garrison, rules)
    }

    /// A frame already knows each rider's host. Reuse that answer while
    /// projecting the ability to fire, without a per-rider world scan.
    pub fn fps_combat_capability(
        &self,
        ent: &crate::sim::game_entity::GameEntity,
        in_garrison: bool,
        rules: &RuleSet,
    ) -> bool {
        if !ent.lifecycle.object_alive()
            || (ent.lifecycle.in_limbo() && !in_garrison)
            || ent.health.current() <= 0
        {
            return false;
        }
        if ent.category() == EntityCategory::Structure
            && (ent.in_construction_bstate()
                || !self
                    .object_type(ent.type_ref(), rules)
                    .is_some_and(|o| fps_specials_a::fps_is_defense_structure(o, rules)))
        {
            return false;
        }
        let Some(obj) = self.object_type(ent.type_ref(), rules) else {
            return false;
        };
        let id = ent.stable_id();
        let type_name = self.interner.resolve(ent.type_ref());
        if obj.engineer || ["AMCV", "SMCV", "PCV", "ENGI", "SPY", "CMIN", "LCRF"]
            .iter().any(|name| type_name.eq_ignore_ascii_case(name))
        {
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
        // Only unarmed hulls need to check their embarked passengers.
        if obj.open_topped && fps_specials_b::armed_passenger(self, ent, rules) {
            return true;
        }
        if ["BORIS", "TELE", "CAOS"].iter().any(|name| type_name.eq_ignore_ascii_case(name)) {
            return true;
        }
        // C4 sabotage and warhead-driven click arms fire without a bullet.
        fps_specials_b::fps_special_profile(self, id, rules).is_some_and(|profile| {
            profile.c4 || profile.click != fps_specials_b::FpsClickAction::Fire
        })
    }

    // Use the same waterline from the first segment onward. The model's
    // muzzle can be submerged or high above a ship's hull in either view.
    fn fps_torpedo_at_surface(&self, mut pos: [f32; 3]) -> [f32; 3] {
        if let Some(terrain) = self.resolved_terrain.as_ref()
            && let Some(cell) = terrain.cell(pos[0].max(0.0) as u16, pos[2].max(0.0) as u16)
        {
            pos[1] = f32::from(cell.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD + 0.08;
        }
        pos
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
        self.spawn_fps_bullet_with_ports(
            shooter_id, target_id, origin_xyz, dir_xyz, rules, color, is_beam, None,
        )
    }

    /// Both mounted points come from the same drawn pose. Ports only apply
    /// to weapons with a paired rack, never to a replacement IFV turret.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_fps_bullet_with_ports(
        &mut self,
        shooter_id: u64,
        target_id: Option<u64>,
        origin_xyz: [f32; 3],
        dir_xyz: [f32; 3],
        rules: &RuleSet,
        color: [f32; 3],
        is_beam: bool,
        paired_port: Option<[f32; 3]>,
    ) -> Option<String> {
        // Unarmed / non-combatant hulls (MCV, Engineer, Spy, miner, deployed
        // refinery, empty BFRT) never invent a phantom round from the LMB.
        if !self.fps_entity_has_combat_weapon(shooter_id, rules)
            || self.is_magnet_airborne(shooter_id)
            || self.substrate.entities.get(shooter_id).is_some_and(|e| e.lift.swap_active())
        {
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
        let gunner_slot = ent.current_weapon_number();
        let is_gunner_unit = obj.is_some_and(|o| o.gunner);
        let is_gattling_unit = obj.is_some_and(|o| o.is_gattling);
        let gat_stage = ent.gattling.stage().clamp(0, 2);
        let gat_aa_aim = is_gattling_unit && dir[1] > 0.25;
        // A deployed miner building is an FPS view attachment only; it keeps
        // responding to G but never fires. Armed base defense structures may
        // fire when finished and powered. Stream-A types with no `Primary=`
        // (CMIN/SMIN) and dog bites the retail gates refuse must not invent a
        // 28-damage SA round.
        if cat == EntityCategory::Structure {
            let is_def =
                obj.is_some_and(|o| fps_specials_a::fps_is_defense_structure(o, rules));
            let has_power = self.fps_structure_has_power(
                shooter_owner,
                ent.type_ref(),
                ent.building_online(),
                ent.emp_remaining(),
                rules,
            );
            if !is_def || !has_power || ent.in_construction_bstate() {
                return None;
            }
        }
        if is_gunner_unit && self.fps_gunner_psi_pulse(shooter_id, rules) {
            // FireAt already resolves AreaFire to the firer's cell and owns
            // the projectile, armor falloff, allies, Report and RING1. Do not
            // also spawn a crosshair bullet or return a second sound.
            let (x, y) = self.own_map_cell(shooter_id)?;
            let before = self.fire_events().len();
            self.commit_fire_visit(
                crate::sim::combat::world_fire::FireVisit::Direct {
                    id: shooter_id,
                    target: crate::sim::combat::TargetKind::Cell(x, y),
                    weapon_index: gunner_slot,
                },
                rules,
                Some(rules.overlay_registry()),
                &mut FrameEffects::default(),
            );
            if !self.fire_events()[before..].iter().any(|ev| ev.attacker_id == shooter_id) {
                return None;
            }
            let now = self.session.binary_frame() as i32;
            let rate = self.fps_rof_mult();
            if let Some(unit) = self.substrate.entities.get_mut(shooter_id) {
                let remaining = unit.seldom.rearm_timer.remaining(now);
                let ticks = ((remaining as f32 / rate).round() as i32).max(1);
                unit.rearm_after_fire(now, ticks);
                self.fps_fire_cooldown_ticks = ticks.min(i32::from(u16::MAX)) as u16;
            }
            return Some(String::new());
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
            let rof = self.fps_aim_weapon(shooter_id, rules)
                .map_or(30.0, |w| w.rof.max(1) as f32);
            self.fps_fire_cooldown_ticks =
                ((rof / self.fps_rof_mult()).round() as u16).clamp(1, 240);
            let _ = self.fps_suicide_shot(shooter_id, rules, None, &mut FrameEffects::default());
            return Some(String::new());
        }
        // Per-unit FPS fire gates and special arms. These run before the
        // ordinary bullet is built so a refused shot spawns nothing and an arm
        // that owns its own projectile (spawn-manager missiles, Boris' MiG
        // strike) never duplicates a phantom ballistic bullet. Note Tanya / E7
        // plant C4 strictly via `F` — left click always fires her guns.
        let force_fire = self.fps_force_fire_held;
        if raw_type_upper == "ROBO"
            && fps_units_allied::fps_robot_tank_operational(self, shooter_id, rules).is_err()
        {
            return None;
        }
        if raw_type_upper == "CAOS" {
            fps_units_sov_yuri::fps_chaos_drone_gas(self, shooter_id, force_fire, rules);
            let ticks = obj.and_then(|o| o.primary()).and_then(|name| rules.weapon(name))
                .map_or(45, |w| w.rof.clamp(1, 240) as u16);
            self.fps_fire_cooldown_ticks = self.fps_network_gate(ticks);
            let report = obj.and_then(|o| crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16))
                .and_then(|name| rules.weapon(name))
                .and_then(|w| w.report_item(0));
            return Some(report.unwrap_or_default().to_owned());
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
            let mut sov_state = std::mem::take(&mut self.fps_sov_yuri_state);
            let boris = fps_units_sov_yuri::fps_boris_laser_airstrike(
                self,
                &mut sov_state,
                shooter_id,
                aim,
                rules,
                Some(rules.overlay_registry()),
                &mut FrameEffects::default(),
            );
            self.fps_sov_yuri_state = sov_state;
            if let Some(outcome) = boris.filter(|outcome| outcome.consumed) {
                self.fps_fire_cooldown_ticks = self.fps_network_gate(3);
                self.fps_fire_feedback = outcome.message;
                self.emit_fps_special_feedback(outcome.tracer, target_id, rules);
                return Some(String::new());
            }
        }
        // Carrier / Destroyer run their spawn-manager pool (Hornets / ASW
        // Ospreys) ahead of the deck cannon; a surface Destroyer target falls
        // through to the ordinary cannon, while Carrier never conjures fake rounds.
        if raw_type_upper == "CARRIER" || raw_type_upper == "DEST" {
            // ASW needs a submarine under the reticle. Empty water must not
            // pull a destroyer's shot onto a submarine several cells away.
            let eff_target_id = target_id;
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
                &mut FrameEffects::default(),
            ) && outcome.consumed
            {
                self.fps_fire_cooldown_ticks = self.fps_network_gate(30);
                self.fps_fire_feedback = None;
                self.emit_fps_special_feedback(outcome.tracer, eff_target_id, rules);
                return Some(String::new());
            }
            if raw_type_upper == "CARRIER" {
                return None;
            }
        }
        let boomer = raw_type_upper == "BSUB";
        let cruise = boomer && self.fps_boomer_uses_cruise(shooter_id, target_id, resolved_aim.1, rules);
        let is_torpedo = (boomer && !cruise) || raw_type_upper == "SUB";
        // Only a selected rack can launch. A reload or rejected launch must
        // not fall through to a torpedo or an unlinked ballistic projectile.
        if cruise || matches!(raw_type_upper.as_str(), "V3" | "DRED" | "DREAD" | "VLAD") {
            let volley = fps_units_sov_yuri::fps_try_fire_spawner_missiles(
                self,
                shooter_id,
                aim,
                rules,
                Some(rules.overlay_registry()),
                &mut FrameEffects::default(),
            );
            if let Some(outcome) = volley.filter(|outcome| outcome.consumed) {
                self.fps_fire_cooldown_ticks = self.fps_network_gate(30);
                // The launched rockets and the reticle hitmarker are the
                // feedback; never nag about reload state or "stop moving".
                self.fps_fire_feedback = None;
                self.emit_fps_special_feedback(outcome.tracer, target_id, rules);
                // A validated launch has no FPS bullet. Use its actual rack
                // weapon (including Boomer land strikes) for the firing cue.
                return Some(fps_units_sov_yuri::fps_launcher_weapon(self, shooter_id, rules)
                    .and_then(|weapon| weapon.report.into_iter().next()).unwrap_or_default());
            }
            return None;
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
                if o.gunner {
                    // TechnoClass::SetGunnerWeapon 0x0070DC70 selects the
                    // owner's IFVMode. Never fall back to the empty rocket rack.
                    return self.fps_aim_weapon(shooter_id, rules).map(|w| w.id.as_str());
                } else if o.is_gattling {
                    let slot = (gat_stage as usize) * 2 + usize::from(gat_aa_aim);
                    if vet_rank == crate::sim::combat::veterancy::VeterancyRank::Elite {
                        o.elite_weapon_at(slot).or_else(|| o.weapon_at(slot))
                    } else {
                        o.weapon_at(slot)
                    }
                    .or_else(|| crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16))
                    .or_else(|| o.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
                } else if boomer {
                    crate::sim::combat::combat_weapon::primary_for_tier(o, vet_u16)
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

        let gunner = if is_gunner_unit {
            Some(GunnerShot::for_weapon(weapon?, rules))
        } else {
            None
        };
        let (color, is_beam) = gunner.map_or((color, is_beam), GunnerShot::tracer);
        // Stream A: feed the native `What_Weapon_Should_I_Use` ladder the
        // aimed target so the Brute selects `Smash` against armor/buildings
        // instead of its anti-infantry punch; unarmed miners were rejected
        // above by the admission gate.
        if !is_gunner_unit && fps_admission == fps_specials_a::FpsFireAdmission::Allowed
            && let Some(choice) =
                fps_specials_a::fps_select_weapon(self, shooter_id, target_id, rules)
            && let Some(selected) = rules.weapon(&choice.weapon)
        {
            weapon = Some(selected);
        }

        // Keep target_id for designated/lock weapons AND genuine guided homing missiles
        // (deployed GGI AAHeatSeeker2 / MissileLauncher / MissileLauncherE, IFV/Aegis/Orca/SAM)
        // so moving tanks & aircraft are accurately tracked instead of missed by curving flares!
        let weapon_is_homing = weapon.is_some_and(|w| {
            fps_is_homing_projectile(w.projectile.as_deref().unwrap_or(""), &w.id)
        });
        let target_id = target_id.filter(|_| {
            aim_world_hint.is_none()
                || weapon_is_homing
                || self.fps_uses_target_lock(shooter_id, rules)
        });
        let is_repair = weapon.is_some_and(|w| w.damage < 0);
        let melee_kind = obj.and_then(|o| fps_specials_a::fps_melee_kind(o, &raw_type));
        let is_dog_bite = melee_kind == Some(fps_specials_a::FpsMeleeKind::DogBite);
        let is_melee = melee_kind.is_some();
        let sonic_weapon = weapon.filter(|w| w.is_sonic && !is_melee && !is_repair);
        let dir = if sonic_weapon.is_some() || is_torpedo {
            // Level=yes. Pitching the camera down at a nearby ship must not
            // shorten the shot or bury its far end beneath the water.
            let horizontal = dir[0].hypot(dir[2]);
            if !horizontal.is_finite() || horizontal < 1e-6 || !origin_xyz.into_iter().all(f32::is_finite) {
                return None;
            }
            [dir[0] / horizontal, 0.0, dir[2] / horizontal]
        } else {
            dir
        };
        if is_dog_bite {
            // A dog's bark rings the nearby spy detector before it bites.
            let _ = fps_specials_a::fps_dog_detect_spies_around(self, shooter_id, 3.2);
        }
        let is_prism = matches!(raw_type_upper.as_str(), "SREF" | "ATESLA");
        let is_mirage = raw_type_upper == "MGTK";
        let is_sniper = matches!(raw_type_upper.as_str(), "SNIPE" | "VIRUS")
            || matches!(gunner, Some(GunnerShot::Sniper | GunnerShot::Virus));
        let is_electric = matches!(raw_type_upper.as_str(), "SHK" | "TTNK" | "TESLA")
            || weapon.is_some_and(|w| w.is_electric_bolt);
        let is_kirov = raw_type_upper == "ZEP";
        let is_ballistic_missile =
            !is_torpedo && matches!(raw_type_upper.as_str(), "DRED" | "DREAD" | "VLAD" | "BSUB" | "V3");
        let is_missile_ship = !is_torpedo
            && !is_repair
            && (raw_type_upper == "AEGIS"
                || (raw_type_upper == "FV" && gunner_slot <= 0
                    && gunner.is_none_or(|kind| kind == GunnerShot::Missile)));

        let is_open_topped = obj.is_some_and(|object| object.open_topped);
        let bullet_origin_preview = origin_xyz;
        if is_open_topped && weapon.is_none() {
            // An unarmed `OpenTopped=` hull (such as retail `[BFRT]`) only
            // fires through its embarked passengers on their independent ROFs;
            // never invent a phantom 28-damage `SA` hull round.
            self.fps_open_topped_last_aim =
                Some((shooter_id, bullet_origin_preview, dir, aim_world_hint, target_id));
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
            && shooter.seldom.disguise.is_some()
            && let Some(disguise) = shooter.seldom.disguise.as_mut()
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
        } else if matches!(raw_type_upper.as_str(), "DRED" | "DREAD" | "VLAD") {
            "DMISL".to_string()
        } else if raw_type_upper == "BSUB" {
            "CMISL".to_string()
        } else {
            weapon
                .and_then(|w| w.projectile.clone())
                .unwrap_or_default()
        };
        let has_turret = obj.is_some_and(|o| o.has_turret);
        let direct_drive = self.fps_hull_steering(shooter_id);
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
                } else if cat == EntityCategory::Structure
                    && obj.is_some_and(|o| o.has_turret || o.turret_anim_is_voxel)
                {
                    ent.body_facing.set_rot(fps_turret_rot_from(obj));
                    ent.body_facing.set(shot_facing, binary_frame);
                } else if cat != EntityCategory::Structure && !direct_drive {
                    ent.body_facing.set_rot(fps_body_rot_from(obj));
                    ent.body_facing.set(shot_facing, binary_frame);
                }
            }
            ent.fire_voxel_recoil(has_turret);
            ent.last_fire_frame.record(binary_frame);
        }
        let effective_beam = !is_melee && (is_beam
            || is_prism
            || is_mirage
            || is_electric
            || is_repair
            || weapon.is_some_and(|w| {
                w.is_laser || w.is_big_laser || w.is_rad_beam || w.is_sonic || w.is_railgun
            }));
        // Guided flak/missile family. `HTK` fires a high-velocity AA flak
        // shell with an airburst fuse; `BEAG` drops unguided gravity bombs;
        // Orca/IFV/Aegis/Destroyer and `RedEye2`-class rounds climb off the
        // rail and then home on the aimed target.
        let is_flak =
            matches!(raw_type_upper.as_str(), "HTK" | "NAFLAK") || gunner == Some(GunnerShot::Flak);
        let is_beag_bomb = raw_type_upper == "BEAG"
            && (projectile_name.eq_ignore_ascii_case("Bomb")
                || rules.projectile(&projectile_name).is_some_and(|projectile| projectile.dropping));
        let homing_shot = !is_melee
            && !is_torpedo
            && !effective_beam
            && !is_ballistic_missile
            && !is_beag_bomb
            && (is_missile_ship
                || matches!(raw_type_upper.as_str(), "ORCA" | "BEAG" | "NASAM")
                || fps_is_homing_projectile(
                    &projectile_name,
                    weapon.map_or("", |w| w.id.as_str()),
                ));
        let is_explosive = !is_melee && !is_repair
            && (is_kirov
                || is_ballistic_missile
                || is_torpedo
                || is_missile_ship
                || is_flak
                || homing_shot
                || is_beag_bomb
                || cell_spread > 0.2
                || (gunner.is_none()
                    && cat != EntityCategory::Infantry
                    && !is_sniper
                    && raw_dmg >= 65)
                || gunner == Some(GunnerShot::Heavy));
        // WeaponType.speed has already undergone ReadSpeed (e.g. 40 -> 102 leptons/tick).
        let missile_speed = weapon.map_or(1.0, guided_speed);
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
                if kind == fps_specials_a::FpsMeleeKind::Contact {
                    weapon.map_or(1.5, |w| (w.range_leptons as f32 / 256.0).clamp(0.5, 2.0)) * range_mult + 0.35
                } else {
                    fps_specials_a::fps_melee_reach_cells(kind, range_mult) + 0.80
                };
            (
                [dir[0] * melee_reach, dir[1] * melee_reach, dir[2] * melee_reach],
                0.0_f32,
                1_u16,
                melee_reach * melee_reach,
                if is_dog_bite || melee_kind == Some(fps_specials_a::FpsMeleeKind::Contact) { raw_dmg } else { raw_dmg.max(65) },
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
            let t_speed = 1.15_f32;
            let ticks = (effective_range_cells / t_speed).ceil().clamp(1.0, 240.0) as u16;
            (
                [dir[0] * t_speed, 0.0_f32, dir[2] * t_speed],
                0.0_f32,
                ticks,
                effective_range_cells * effective_range_cells,
                if boomer { raw_dmg } else { raw_dmg.max(95) },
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
            let speed = missile_speed;
            // Account for oblique upward launch flare + curved turn arc so guided missiles
            // (including fast 3-star Elite missiles) never expire mid-air before reaching target.
            let ticks = ((effective_range_cells / speed) * 1.45 + 14.0)
                .ceil()
                .clamp(12.0, 240.0) as u16;
            let aim_dist = (resolved_aim.1[0] - origin_xyz[0])
                .hypot(resolved_aim.1[2] - origin_xyz[2])
                .hypot(resolved_aim.1[1] - origin_xyz[1]);
            // Oblique climbing launch off the rail for both locked and free-aimed
            // missile shots, scaled with distance so close shots still converge on crosshair.
            let flare = (speed * 0.45).min(0.40) * ((aim_dist - 1.5) / 7.0).clamp(0.0, 1.0);
            let range_cap = effective_range_cells + 0.75;
            (
                [dir[0] * speed, dir[1] * speed + flare, dir[2] * speed],
                0.0_f32,
                ticks,
                range_cap * range_cap,
                raw_dmg,
                cell_spread.max(0.75),
            )
        } else if homing_shot {
            // Orca / IFV missile / deployed GGI `MissileLauncher` & 3-star `MissileLauncherE`:
            // oblique pod flare + curving homing arc with generous lifetime & terminal range slack.
            let speed = missile_speed;
            let ticks = ((effective_range_cells / speed) * 1.45 + 14.0)
                .ceil()
                .clamp(12.0, 240.0) as u16;
            let aim_dist = (resolved_aim.1[0] - origin_xyz[0])
                .hypot(resolved_aim.1[2] - origin_xyz[2])
                .hypot(resolved_aim.1[1] - origin_xyz[1]);
            let dist_scale = ((aim_dist - 2.5) / 8.0).clamp(0.0, 1.0);
            let flare = if matches!(raw_type_upper.as_str(),"ORCA" | "BEAG") {
                -0.10 * dist_scale
            } else {
                (speed * 0.38).min(0.40) * dist_scale
            };
            let range_cap = effective_range_cells + 0.75;
            (
                [dir[0] * speed, dir[1] * speed + flare, dir[2] * speed],
                0.0_f32,
                ticks,
                range_cap * range_cap,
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
            let speed = SNIPER_SPEED;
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
            // WaveClass::DamageArea (0x0075F330) reads AmbientDamage for
            // occupants along the wave. Free aim has no separate end target.
            let damage = sonic_weapon
                .filter(|w| w.ambient_damage > 0)
                .map_or(raw_dmg, |w| w.ambient_damage);
            (
                [dir[0] * effective_range_cells, dir[1] * effective_range_cells, dir[2] * effective_range_cells],
                0.0_f32,
                1_u16,
                effective_range_cells * effective_range_cells,
                damage,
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
                INFANTRY_ROUND_SPEED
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
        } else if homing_shot {
            let aim_dist = (resolved_aim.1[0] - origin_xyz[0])
                .hypot(resolved_aim.1[2] - origin_xyz[2])
                .hypot(resolved_aim.1[1] - origin_xyz[1]);
            let climb_ticks = if raw_type_upper == "ORCA" {
                1
            } else if aim_dist > 9.5 {
                3
            } else if aim_dist > 5.5 {
                2
            } else {
                1
            };
            Some(FpsHomingSpec {
                turn_rad: if aim_dist > 9.0 { 0.36 } else { 0.52 },
                climb_ticks,
                cruise_speed: (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2])
                    .sqrt()
                    .max(0.5),
                proximity_fuse: 0.0,
            })
        } else {
            None
        };
        let logical_shooter_owner = if self.fps_controlled_entity == Some(shooter_id) {
            self.fps_damage_owner(shooter_owner)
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
        } else if is_torpedo {
            self.fps_torpedo_at_surface(origin_xyz)
        } else {
            origin_xyz
        };
        let mut primary = FpsBullet {
            gunner,
            passenger: None,
            launch_port: (!is_melee && !is_repair && !is_kirov && !is_beag_bomb
                && !is_ballistic_missile && !is_torpedo).then_some(0),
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
            is_sonic: sonic_weapon.is_some(),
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
        };
        // Authentic multi-barrel & `Burst=` volley firing:
        // - Boomer twin torpedo tubes & IFV twin missile rack fire side-by-side pairs
        //   (Elite IFV Burst=4 adds a 2-tick follow-up pair).
        // - Apocalypse Tank (`APOC`: 120mmx Burst=2, Elite 120mmxE Burst=4, MammothTusk Burst=2)
        //   fires twin side-by-side barrels simultaneously (and schedules a 2nd twin pair at
        //   3 ticks when Elite Burst=4!).
        // - All other non-ammo-limited weapons with `Burst >= 2` (e.g. Elite Destroyer `155mmE`
        //   Burst=2, Aegis `Medusa` Burst=2/4, Tanya `DoublePistols` Burst=2, SEAL `MP5` Burst=2,
        //   and modded Burst weapons) fire their full `Burst` count as rapid follow-up salvos.
        let ifv_rack = raw_type_upper == "FV" && homing_shot;
        let apoc_twin = raw_type_upper == "APOC";
        let paired = boomer || ifv_rack || apoc_twin;
        let ammo_limited = obj.is_some_and(|o| o.ammo > 0);
        let burst = if ammo_limited {
            1
        } else {
            weapon.map_or(1, |w| w.burst.clamp(1, 8))
        };
        if paired && burst >= 2 {
            let tip = glam::Vec3::from_array(bullet_origin);
            let other = paired_port.map(glam::Vec3::from_array)
                .filter(|p| p.is_finite() && (p.x - tip.x).hypot(p.z - tip.z) > 0.001)
                .unwrap_or_else(|| {
                    // Stock twin-barrel / rack lateral spacing when caller has no 2nd port.
                    let right = glam::Vec3::new(-dir[2], 0.0, dir[0]).normalize_or(glam::Vec3::Z);
                    let span = if is_torpedo {
                        -18.4
                    } else if apoc_twin {
                        14.0
                    } else {
                        11.6
                    };
                    tip + right * (span / (30.0 * std::f32::consts::SQRT_2))
                });
            let mut secondary = primary.clone();
            secondary.launch_port = primary.launch_port.map(|_| 1);
            secondary.start_pos = if is_torpedo {
                self.fps_torpedo_at_surface(other.to_array())
            } else {
                other.to_array()
            };
            secondary.pos = secondary.start_pos;
            let aim = target_id.and_then(|id| self.fps_guidance_point(id, rules))
                .unwrap_or(resolved_aim.1);
            if boomer || ifv_rack {
                for round in [&mut primary, &mut secondary] {
                    let mut offset = glam::Vec3::from_array(aim) - glam::Vec3::from_array(round.pos);
                    if is_torpedo {
                        offset.y = 0.0;
                    }
                    let normal = offset.normalize_or(glam::Vec3::from_array(dir));
                    let speed = if is_torpedo { 1.15 } else { missile_speed };
                    let flare = if is_torpedo { 0.0 } else { vel[1] - dir[1] * missile_speed };
                    let launch = normal * speed + glam::Vec3::Y * flare;
                    round.vel = launch.to_array();
                    round.target_pos = Some(aim);
                    if !is_torpedo {
                        round.cruise_speed = launch.length();
                    }
                }
            } else {
                // Twin-barrel tank cannon (APOC): preserve ballistic arc (vel.y / gravity)
                // while converging horizontal aim from both left & right barrels cleanly onto `aim`.
                let horiz_speed = primary.vel[0].hypot(primary.vel[2]).max(0.25);
                for round in [&mut primary, &mut secondary] {
                    let dx = aim[0] - round.pos[0];
                    let dz = aim[2] - round.pos[2];
                    let h = dx.hypot(dz);
                    if h > 0.05 {
                        round.vel[0] = (dx / h) * horiz_speed;
                        round.vel[2] = (dz / h) * horiz_speed;
                    }
                    round.target_pos = Some(aim);
                }
            }
            let extra_pairs = (burst.saturating_sub(2)) / 2;
            let allow_extra_pairs = if ifv_rack {
                gunner_slot <= 0 && vet_rank == crate::sim::combat::veterancy::VeterancyRank::Elite
            } else {
                !boomer
            };
            if allow_extra_pairs
                && extra_pairs > 0
                && let Some((center, facing)) = self.fps_rack_pose(&primary)
            {
                let step_delay: u8 = if ifv_rack { 2 } else { 3 };
                for pair_idx in 1..=extra_pairs {
                    self.fps_salvos.push(FpsSalvo {
                        delay: (pair_idx as u8).saturating_mul(step_delay),
                        center,
                        facing,
                        rounds: vec![primary.clone(), secondary.clone()],
                    });
                }
            }
            self.fps_bullets.extend([primary, secondary]);
        } else if burst >= 2 {
            // Single-barrel / infantry / ship multi-burst weapons (e.g. Elite Destroyer `155mmE`
            // Burst=2, Aegis `Medusa` Burst=2/4, Tanya `DoublePistols` Burst=2, SEAL `MP5` Burst=2).
            if let Some((center, facing)) = self.fps_rack_pose(&primary) {
                let step_delay: u8 = if is_beam || !is_explosive { 2 } else { 3 };
                for k in 1..burst {
                    let mut follow = primary.clone();
                    follow.launch_port = primary.launch_port.map(|_| (k & 1) as u8);
                    self.fps_salvos.push(FpsSalvo {
                        delay: (k as u8).saturating_mul(step_delay),
                        center,
                        facing,
                        rounds: vec![follow],
                    });
                }
            }
            self.fps_bullets.push(primary);
        } else {
            self.fps_bullets.push(primary);
        }
        // `OpenTopped=yes` transports with a hull weapon also fire any ready
        // passengers on each passenger's own independent ROF cooldown.
        if obj.is_some_and(|object| object.open_topped) {
            self.fps_open_topped_last_aim =
                Some((shooter_id, bullet_origin, dir, aim_world_hint, target_id));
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
        let lock = self.fps_open_topped_last_aim
            .filter(|(hull, ..)| *hull == shooter_id && aim_world_hint.is_none())
            .and_then(|(_, _, _, _, id)| id);
        let shots = fps_specials_b::fps_open_topped_passenger_shots(
            self,
            shooter_id,
            dir[1] > 0.25,
            rules,
        );
        if shots.is_empty() {
            return 0;
        }
        let converge_pt = aim_world_hint.unwrap_or([
            origin_xyz[0] + dir[0] * 24.0,
            origin_xyz[1] + dir[1] * 24.0,
            origin_xyz[2] + dir[2] * 24.0,
        ]);
        let mut fired = 0;
        for shot in shots {
            if self.fps_passenger_cooldowns.get(&shot.passenger_id).copied().unwrap_or(0) == 0
                && self.fire_passenger_round(shooter_id, shooter_owner, shot, converge_pt, lock, force_fire, rules)
            {
                fired += 1;
            }
        }
        fired
    }

    /// Both trigger and guard fire use the rider's weapon. Re-sample each port
    /// at launch; a moving hull must never drag a round already in flight.
    fn fire_passenger_round(
        &mut self,
        shooter_id: u64,
        shooter_owner: InternedId,
        shot: fps_specials_b::FpsOpenToppedShot,
        aim: [f32; 3],
        target: Option<u64>,
        force_fire: bool,
        rules: &RuleSet,
    ) -> bool {
        use crate::sim::combat::veterancy::VeterancyRank;
        use glam::Vec3;
        let Some(rider) = self.substrate.entities.get(shot.passenger_id) else { return false };
        let Some(weapon) = rules.weapon(&shot.weapon_name) else { return false };
        let passenger = PassengerMuzzle { id: shot.passenger_id, infantry_type: rider.type_ref() };
        let pax_vet = rider.veterancy.rank_kind();
        let sniper = matches!(self.interner.resolve(passenger.infantry_type), "SNIPE" | "VIRUS");
        let delta = Vec3::from_array(aim) - Vec3::from_array(shot.origin);
        let Some(direction) = delta.try_normalize() else { return false };
        let distance = delta.length();
        let range_bonus = f32::from(rules.garrison_rules.open_topped_range_bonus.max(0) as i16);
        let range = ((shot.range_cells.max(2.0) + range_bonus) * self.fps_range_mult()).clamp(2., 160.);
        let guided = !shot.is_beam && fps_is_homing_projectile(&shot.projectile_name, &shot.weapon_name);
        let speed = if shot.is_beam { range } else if guided {
            guided_speed(weapon)
        } else if sniper { SNIPER_SPEED } else { INFANTRY_ROUND_SPEED };
        let mut vel = direction * speed;
        // Unlocked shots must intersect the exact reticle point. Only a tracked
        // missile gets the oblique launch of a deployed infantry launcher.
        if guided && target.is_some() {
            vel.y += (speed * 0.38).min(0.40) * ((distance - 2.5) / 8.).clamp(0., 1.);
        }
        let ticks = if guided {
            ((range / speed) * 1.45 + 14.0).ceil()
        } else {
            (range / speed).ceil()
        };
        let damage = match pax_vet {
            VeterancyRank::Elite => shot.damage * 145 / 100,
            VeterancyRank::Veteran => shot.damage * 120 / 100,
            VeterancyRank::Rookie => shot.damage,
        };
        let rof_mult = self.fps_rof_mult();
        let base_cd = ((f32::from(shot.rof_ticks.max(1))) / rof_mult)
            .round()
            .clamp(1.0, 240.0);
        let pax_cd = match pax_vet {
            VeterancyRank::Elite => {
                (base_cd * 0.65).round().clamp(1.0, 240.0) as u16
            }
            VeterancyRank::Veteran => {
                (base_cd * 0.80).round().clamp(1.0, 240.0) as u16
            }
            VeterancyRank::Rookie => base_cd as u16,
        };
        self.fps_passenger_cooldowns
            .insert(shot.passenger_id, pax_cd.max(1));

        if self.is_network_hero(shooter_id) && let Some(report) = weapon.report_item(0) {
            self.pilot_report_at(report, shot.origin, rules);
        }
        let warhead_id = self.interner.intern(&shot.warhead_name);
        self.fps_bullets.push(FpsBullet {
            passenger: Some(passenger),
            gunner: None,
            launch_port: None,
            shooter_id,
            shooter_house: Some(shooter_owner),
            shooter_owner,
            logical_shooter_owner: if self.fps_controlled_entity == Some(shooter_id) {
                self.fps_damage_owner(shooter_owner)
            } else { shooter_owner },
            start_pos: shot.origin,
            pos: shot.origin,
            vel: vel.to_array(),
            projectile_name: shot.projectile_name,
            damage,
            warhead_name: shot.warhead_name,
            warhead_id,
            color: shot.color,
            is_beam: shot.is_beam,
            is_sonic: weapon.is_sonic,
            is_electric: shot.is_electric,
            is_prism: false,
            is_dog_bite: false,
            melee_kind: None,
            is_repair: false,
            is_explosive: guided || (!shot.is_beam && !sniper && shot.cell_spread > 0.2),
            force_fire,
            cell_spread: if sniper { 0.0 } else { shot.cell_spread },
            gravity: 0.0,
            ticks_left: ticks.clamp(1., 240.) as u16,
            max_range_sq: range * range,
            target_id: target,
            target_pos: Some(aim),
            homing_turn_rad: if !guided { 0. } else if distance > 9. { 0.36 } else { 0.52 },
            climb_ticks: if !guided { 0 } else if distance > 9.5 { 3 } else if distance > 5.5 { 2 } else { 1 },
            cruise_speed: if guided { vel.length().max(0.5) } else { 0. },
            age_ticks: 0,
            proximity_fuse: 0.0,
        });
        true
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
        let t_loc = crate::sim::movement::ground_pose::object_location(
            transport,
            self.resolved_terrain.as_ref(),
        );
        let hull_x = t_loc.x as f32 / 256.0;
        let hull_z = t_loc.y as f32 / 256.0;
        let ground_shots =
            fps_specials_b::fps_open_topped_passenger_shots(self, transport_id, false, rules);
        let air_shots =
            fps_specials_b::fps_open_topped_passenger_shots(self, transport_id, true, rules);
        let range_mult = self.fps_range_mult();
        let range_bonus = f32::from(rules.garrison_rules.open_topped_range_bonus.max(0) as i16);
        for g_shot in ground_shots {
            let pid = g_shot.passenger_id;
            if self.fps_passenger_cooldowns.get(&pid).copied().unwrap_or(0) > 0 {
                continue;
            }
            let a_shot = air_shots.iter().find(|s| s.passenger_id == pid)
                .filter(|s| rules.projectile(&s.projectile_name).is_some_and(|p| p.aa))
                .cloned();
            let ground_capable = rules.projectile(&g_shot.projectile_name).is_none_or(|p| p.ag);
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
                let dist = (tx - hull_x).hypot(tz - hull_z);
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
                } else if ground_capable && dist <= g_range {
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
            self.fire_passenger_round(
                transport_id, shooter_owner, shot, target_pt, Some(target_uid), false, rules,
            );
        }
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
            headshot_kill: false,
            gunner: None,
            passenger: None,
            launch_port: None,
            shooter_id: self.fps_controlled_entity,
            contact_only: false,
            secondary_hit: false,
            missile: false,
            sonic: false,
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
        effects: &mut FrameEffects<'_>,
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
                            (e.seldom.weapon_burst.index() & 1) as u8,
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
            self.admit_fired_wave(caster_id, wave, rules);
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
            self.fps_damage_owner(caster_owner)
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
                let mut pings = Vec::new();
                let (death, _dmg) =
                    crate::sim::combat::world_receiver::commit_receiver(
                        self,
                        &mut run,
                        crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
                        rules,
                        overlay_registry,
                        &mut pings,
                    );
                let navigation = run.finish();
                let _ = self.absorb_noncombat_damage_effects(
                    rules,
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
                let effective_caster_owner = if !self.network_crew_active() && self.fps_controlled_entity == Some(caster_id) {
                    self.fps_damage_owner(caster_owner)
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
                    headshot_kill: false,
                    gunner: None,
                    passenger: None,
                    launch_port: None,
                    shooter_id: self.fps_controlled_entity,
                    contact_only: false,
                    secondary_hit: false,
                    missile: false,
                    sonic: false,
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
        effects: &mut FrameEffects<'_>,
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
                    if let Some(loco) = ent.locomotor.as_mut() {
                        loco.store_ground_layer(on_bridge);
                    }
                }
                Self::submit_object_display(
                    &mut self.substrate,
                    fid,
                    crate::sim::world::display_layers::DisplayLayer::GROUND,
                );
                self.sync_fps_entity_occupancy(fid, rx, ry);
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
                self.apply_fps_entity_damage(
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
                    headshot_kill: false,
                    gunner: None,
                    passenger: None,
                    launch_port: None,
                    shooter_id: self.fps_controlled_entity,
                    contact_only: false,
                    secondary_hit: false,
                    missile: false,
                    sonic: false,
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
                    self.apply_fps_entity_damage(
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
                        headshot_kill: false,
                        gunner: None,
                        passenger: None,
                        launch_port: None,
                        shooter_id: self.fps_controlled_entity,
                        contact_only: false,
                        secondary_hit: false,
                        missile: false,
                        sonic: false,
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
                    self.apply_fps_entity_damage(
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
                        headshot_kill: false,
                        gunner: None,
                        passenger: None,
                        launch_port: None,
                        shooter_id: self.fps_controlled_entity,
                        contact_only: false,
                        secondary_hit: false,
                        missile: false,
                        sonic: false,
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
    fn step_fps_world_effects(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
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
    }

    fn step_fps_special_unit_steps(
        &mut self,
        pilot_moved: Option<bool>,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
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
        let displaced = pilot_moved.unwrap_or_else(|| {
            if self.fps_hull_steering(pilot) {
                self.fps_moved_hull == Some((pilot, self.session.binary_frame()))
            } else {
                moving
            }
        });
        if category == EntityCategory::Unit {
            fps_units_allied::fps_step_mirage_disguise(
                self, pilot, displaced, firing, rules,
            );
        }
        if category == EntityCategory::Unit && displaced {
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
                let valid = self.substrate.entities.get(pilot).is_some_and(|e| {
                    self.can_deploy_to_land_at(pilot, (e.position.rx(), e.position.ry()), rules)
                });
                if let Some(e) = self.substrate.entities.get_mut(pilot) {
                    e.clear_landing_for_deploy();
                }
                if valid {
                    let _ = self.update_unit_simple_deploy(pilot, true, rules, effects);
                } else {
                    self.fps_air_landed = false;
                }
            } else if is_deploying {
                let _ = self.update_unit_simple_deploy(pilot, !is_deployed, rules, effects);
            }
        }
        if matches!(
            type_upper.as_str(),
            "V3" | "DRED" | "DREAD" | "VLAD" | "BSUB" | "CARRIER" | "DEST"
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
                effects,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_fps_entity_damage(
        &mut self,
        target_eid: u64,
        dmg_amount: i32,
        caster_id: u64,
        shooter_house: Option<InternedId>,
        wh_id: InternedId,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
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
        let mut pings = Vec::new();
        let (death, _dmg) = crate::sim::combat::world_receiver::commit_receiver(
            self,
            &mut run,
            crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
            rules,
            overlay_registry,
            &mut pings,
        );
        let navigation = run.finish();
        let _ = self.absorb_noncombat_damage_effects(
            rules,
            death,
            pings,
            navigation,
            effects,
        );
    }

    // Aim inside the same live bounds used for swept hit testing below. A
    // fixed infantry chest height lies completely above a dog or prone unit.
    fn fps_guidance_point(&self, id: u64, rules: &RuleSet) -> Option<[f32; 3]> {
        let e = self.substrate.entities.get(id).filter(|e| {
            e.lifecycle.object_alive() && !e.lifecycle.in_limbo() && e.health.current() > 0
        })?;
        let loc = crate::sim::movement::ground_pose::object_location(e, self.resolved_terrain.as_ref());
        let name = self.interner.resolve(e.type_ref());
        let (x, z) = if e.category() == EntityCategory::Structure {
            let (w, h) = rules.object(name).map_or((1, 1), |o| o.foundation.dimensions());
            (f32::from(e.position.rx()) + f32::from(w) * 0.5,
             f32::from(e.position.ry()) + f32::from(h) * 0.5)
        } else {
            (loc.x as f32 / 256.0, loc.y as f32 / 256.0)
        };
        let ground = self.resolved_terrain.as_ref()
            .and_then(|t| t.cell(x.max(0.) as u16, z.max(0.) as u16))
            .map_or(0.0, |c| f32::from(c.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD);
        let y = (loc.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32
            * crate::map::terrain::ELEVATION_TO_WORLD).max(ground);
        let mut center = glam::Vec3::new(x, y, z);
        if let Some(&(min, max)) = self.fps_entity_local_bounds.get(&id) {
            center += (glam::Vec3::from_array(min) + glam::Vec3::from_array(max)) * 0.5;
        } else {
            center.y += if matches!(name, "ADOG" | "DOG" | "YDOG" | "YADOG") {
                0.19
            } else if e.category() == EntityCategory::Infantry && e.air_spatial_bucket().is_some() {
                0.0
            } else {
                0.45
            };
        }
        center.y = center.y.max(ground + 0.06);
        Some(center.to_array())
    }

    fn fps_rack_pose(&self, shot: &FpsBullet) -> Option<(glam::Vec3, u16)> {
        let id = shot.shooter_id;
        let hull = self.substrate.entities.get(id)?;
        if !hull.is_live_on_map() || hull.owner() != shot.shooter_owner || hull.lift.swap_active()
            || self.is_magnet_airborne(id)
        {
            return None;
        }
        let is_ifv = self
            .interner
            .resolve(hull.type_ref())
            .eq_ignore_ascii_case("FV");
        if is_ifv && hull.current_weapon_number() > 0 {
            return None;
        }
        let frame = self.session.binary_frame();
        let facing = hull.barrel_facing.as_ref().unwrap_or(&hull.body_facing).current(frame);
        let loc = crate::sim::movement::ground_pose::object_location(hull, self.resolved_terrain.as_ref());
        Some((glam::Vec3::new(
            loc.x as f32 / 256.0,
            loc.z as f32 / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32
                * crate::map::terrain::ELEVATION_TO_WORLD,
            loc.y as f32 / 256.0,
        ), facing))
    }

    fn step_fps_salvos(&mut self, rules: &RuleSet) {
        for salvo in &mut self.fps_salvos {
            salvo.delay = salvo.delay.saturating_sub(1);
        }
        while let Some(i) = self.fps_salvos.iter().position(|s| s.delay == 0) {
            let salvo = self.fps_salvos.remove(i);
            let Some(shot) = salvo.rounds.first() else {
                continue;
            };
            let Some((center, facing)) = self.fps_rack_pose(shot) else { continue };
            let delta = facing.wrapping_sub(salvo.facing) as i16;
            let turn = glam::Quat::from_rotation_y(-(delta as f32) * std::f32::consts::TAU / 65536.0);
            let live = shot.target_id.and_then(|id| self.fps_guidance_point(id, rules));
            for mut round in salvo.rounds {
                let origin = center + turn * (glam::Vec3::from_array(round.start_pos) - salvo.center);
                round.start_pos = origin.to_array();
                round.pos = round.start_pos;
                if let Some(point) = live.or(round.target_pos) {
                    let offset = glam::Vec3::from_array(point) - glam::Vec3::from_array(round.pos);
                    let old = glam::Vec3::from_array(round.vel);
                    if round.gravity > 0.0 {
                        // Preserve ballistic arc height (old.y) while keeping horizontal aim converged.
                        let horiz_speed = old.x.hypot(old.z);
                        let h = offset.x.hypot(offset.z);
                        if h > 0.05 && horiz_speed > 0.01 {
                            round.vel[0] = (offset.x / h) * horiz_speed;
                            round.vel[2] = (offset.z / h) * horiz_speed;
                        }
                    } else if let Some(direction) = offset.try_normalize() {
                        round.vel = (direction * old.length()).to_array();
                    }
                    round.target_pos = Some(point);
                }
                self.fps_bullets.push(round);
            }
        }
    }

    /// Advance active FPS 3D projectiles, resolve exact ray-segment collisions against units,
    /// structures, and terrain, and apply authentic warhead/armor damage on impact.
    pub(super) fn step_fps_bullets(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        self.step_fps_driver(rules, overlay_registry, effects, true, None);
        self.step_fps_projectiles(rules, overlay_registry, effects);
    }

    fn step_fps_driver(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
        step_world: bool,
        pilot_moved: Option<bool>,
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
                let moving = pilot_moved.unwrap_or_else(|| self.fps_direct_move
                    .is_some_and(|(vx, vz, _)| vx * vx + vz * vz > 1e-6));
                let amph_in_water = rules
                    .object(self.interner.resolve(ent.type_ref()))
                    .is_some_and(|o| {
                        matches!(
                            o.movement_zone,
                            crate::rules::locomotor_type::MovementZone::AmphibiousDestroyer
                                | crate::rules::locomotor_type::MovementZone::Amphibious
                        )
                    })
                    && self.resolved_terrain.as_ref().is_some_and(|rt| {
                        rt.cell(ent.position.rx(), ent.position.ry()).is_some_and(|c| {
                            matches!(c.land_type, 2 | 6) && !c.bridge_facts.has_structural_bridge()
                        })
                    });
                if is_jumpjet && !self.fps_air_landed {
                    if moving && cur_doing != 24 && cur_doing != fire_fly {
                        let _ = self.infantry_do_action(fps_id, 24, false, rules, effects);
                    } else if !moving && cur_doing != 23 && cur_doing != fire_fly {
                        let _ = self.infantry_do_action(fps_id, 23, false, rules, effects);
                    }
                } else if moving {
                    let want_move = if amph_in_water { 17 } else { 3 };
                    if cur_doing != want_move && !matches!(cur_doing, 4 | 22) {
                        let _ = self.infantry_do_action(fps_id, 3, false, rules, effects);
                    }
                } else if (amph_in_water && !matches!(cur_doing, 16 | 22))
                    || (!amph_in_water && matches!(cur_doing, 3 | 6 | 16 | 17 | 37))
                {
                    let idle = if cur_doing == 6 { 2 } else if amph_in_water { 16 } else { 0 };
                    let _ = self.infantry_do_action(fps_id, idle, pilot_moved.is_some(), rules, effects);
                }
            }
        }
        self.fps_fire_cooldown_ticks = self.fps_fire_cooldown_ticks.saturating_sub(1);
        if step_world {
            self.fps_passenger_cooldowns.retain(|_, cd| {
                *cd = cd.saturating_sub(1);
                *cd > 0
            });
        }
        if self.fps_firing_held
            && let Some((tid, orig, d, aim_hint, _)) = self.fps_open_topped_last_aim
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
        if step_world {
            self.step_fps_magnet_falling(rules, overlay_registry, effects);
            self.step_fps_world_effects(rules, overlay_registry, effects);
        }
        self.step_fps_special_unit_steps(pilot_moved, rules, overlay_registry, effects);
    }

    fn step_fps_projectiles(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        if self.fps_bullets.is_empty() {
            self.step_fps_salvos(rules);
            return;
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
            let is_torpedo = b.projectile_name == "TORP";
            // Guided flight: resolve the live target, fly the launch flare
            // for `climb_ticks`, then steer the velocity toward it. The
            // proximity fuse (flak) detonates when the step ends near it.
            b.age_ticks = b.age_ticks.saturating_add(1);
            let mut tracked_target: Option<[f32; 3]> = None;
            let mut airburst = false;
            let mut reached_aim = false;
            if b.homing_turn_rad > 0.0 || b.proximity_fuse > 0.0 {
                let live_target = b.target_id.and_then(|tid| self.fps_guidance_point(tid, rules));
                if let Some(point) = live_target {
                    b.target_pos = Some(point);
                } else {
                    b.target_id = None;
                }
                tracked_target = b.target_pos;
                if b.homing_turn_rad > 0.0 && let Some(target) = tracked_target {
                    let to_target = glam::Vec3::from_array(target) - glam::Vec3::from_array(b.pos);
                    let distance = to_target.length();
                    let speed = if b.cruise_speed > 0.0 {
                        b.cruise_speed
                    } else {
                        glam::Vec3::from_array(b.vel).length().max(0.5)
                    };
                    // At terminal range a fixed turn circle can enclose the
                    // whole target. Skip any remaining climb, clamp the last
                    // segment to the moving center, and still sweep it against
                    // terrain, walls and intervening objects in normal order.
                    if distance <= speed {
                        // The camera stores the first face, not the object center.
                        // Float rounding (or a network coordinate quantized to 1/256
                        // cell) can leave a missile just outside it. Sweep one extra
                        // lepton along the incoming line, still clipped to weapon
                        // range. This cannot pull a sideways miss onto a target.
                        let forward = to_target.normalize_or_zero();
                        b.vel = (to_target + forward * (1.0 / 256.0)).to_array();
                        reached_aim = true;
                    } else if distance <= speed * 2.5 {
                        b.vel = (to_target * (speed / distance)).to_array();
                    } else if b.age_ticks > b.climb_ticks {
                        steer_toward(&mut b.vel, b.pos, target, b.homing_turn_rad, speed);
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
            if !b.is_sonic
                && let Some(terrain) = self.resolved_terrain.as_ref()
            {
                // Same projectile policy as the RTS obstacle walk (0x004CC360).
                // PsychicControl, InvisibleHigh and guided AA rounds ignore walls.
                // Melee and synthetic rounds without a projectile still hit cover.
                let check_walls = b.melee_kind.is_some() || is_torpedo
                    || rules.projectile(&b.projectile_name).is_none_or(|p| p.subject_to_walls);
                let registry = overlay_registry.unwrap_or_else(|| rules.overlay_registry());
                if check_walls && let Some((t, cell)) = self.fps_wall_hit(
                    p0, delta, b.logical_shooter_owner, rules, registry,
                ) {
                    best_t = t;
                    hit_terrain = true;
                    hit_wall_cell = Some(cell);
                }
                let elev_scale = crate::map::terrain::ELEVATION_TO_WORLD;
                let steps = (delta_len * 3.0).ceil().clamp(16.0, 96.0) as usize;
                for s in 1..=steps {
                    let t = s as f32 / steps as f32;
                    if t >= best_t { break; }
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
                    let rx = px.floor() as u16;
                    let ry = pz.floor() as u16;
                    if let Some(cell) = terrain.cell(rx, ry) {
                        let ground_y = f32::from(cell.level as i8) * elev_scale;
                        if !is_torpedo
                            && (b.is_explosive || b.vel[1] > 0.05)
                            && dist_from_start_sq < 0.90 * 0.90
                        {
                            continue;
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
                        // A torpedo follows water instead of colliding with the
                        // terrain floor. Check shore even on a short final step.
                        let hits_ground = if is_torpedo {
                            cell.land_type != crate::rules::terrain_rules::LandType::Water as u8
                        } else {
                            // Melee starts at body height and ignores the floor.
                            b.melee_kind.is_none() && dist >= 0.35 && py <= ground_y + 0.04
                        };
                        if hits_ground {
                            best_t = t;
                            hit_terrain = true;
                            hit_wall_cell = None;
                            break;
                        }
                    }
                }
            }

            let effective_shooter_owner = b.logical_shooter_owner;

            // 2. Sonic sweeps the entire strip. Other shots stop at first contact.
            let mut sonic_hits = Vec::new();
            let mut hit_entity_id: Option<u64> = None;
            let mut hit_infantry_bounds = None;
            let terrain_ref = self.resolved_terrain.as_ref();
            // A live free shooter cannot be in a garrison or cargo
            // (both require Limbo). Bunker occupants own a separate link.
            // Keep the original scan for riders and stale shooter IDs.
            let unembarked = self.substrate.entities.get(b.shooter_id).is_some_and(|e| {
                e.is_live_on_map()
                    && !e.passenger_role().is_inside_transport()
                    && e.bunker.link().installed_in().is_none()
            });
            let shooter_host_id = if unembarked {
                None
            } else {
                self.fps_embarked_host(b.shooter_id).map(|(h, _)| h)
            };
            // Lockstep has no renderer-supplied bounds. Reject distant
            // candidates before alliance, terrain-height and art lookups.
            // All fallback hulls fit within a one-cell margin plus half
            // a structure's foundation; sonic strips have their own width.
            let use_footprints = !b.is_sonic && self.fps_entity_local_bounds.is_empty();
            let min_x = p0[0].min(p1[0]) - 1.0;
            let max_x = p0[0].max(p1[0]) + 1.0;
            let min_z = p0[2].min(p1[2]) - 1.0;
            let max_z = p0[2].max(p1[2]) + 1.0;
            for ent in self.substrate.entities.values() {
                let eid = ent.stable_id();
                if eid == b.shooter_id || shooter_host_id == Some(eid) {
                    continue;
                }
                if !ent.lifecycle.object_alive() || ent.lifecycle.in_limbo() || ent.health.current() <= 0 {
                    continue;
                }
                let cat = ent.category();
                let obj = self.object_type(ent.type_ref(), rules);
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
                if use_footprints
                    && (cx + f32::from(fw) * 0.5 < min_x
                        || cx - f32::from(fw) * 0.5 > max_x
                        || cz + f32::from(fh) * 0.5 < min_z
                        || cz - f32::from(fh) * 0.5 > max_z)
                {
                    continue;
                }
                if obj.is_some_and(|kind| fps_hidden_object(kind, cat)) {
                    continue;
                }
                let is_ally = ent.owner() == effective_shooter_owner
                    || self
                        .house_alliances
                        .is_allied(&self.interner, effective_shooter_owner, ent.owner());
                if b.is_repair {
                    if !is_ally {
                        continue;
                    }
                } else if is_ally && !b.force_fire {
                    continue;
                }
                if b.is_sonic {
                    if cat != EntityCategory::Aircraft
                        && ent.air_spatial_bucket().is_none()
                        && !self.is_magnet_airborne(eid)
                        && let Some(distance) = fps_sonic_intersection(
                            p0,
                            delta,
                            delta_len,
                            [cx, cz],
                            [f32::from(fw), f32::from(fh)],
                        )
                    {
                        sonic_hits.push((distance, eid, [cx, p0[1], cz], !is_ally));
                    }
                    continue;
                }
                let raw_name = self.interner.resolve(ent.type_ref());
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
                            fps_structure_extents(raw_name, fw, fh, art_h).into()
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
                    } else if cat == EntityCategory::Aircraft && base_y > ground_y + 0.15 {
                        (
                            [cx - hx, base_y - 0.34, cz - hz],
                            [cx + hx, base_y + 0.56, cz + hz],
                        )
                    } else {
                        ([cx - hx, base_y - 0.06, cz - hz], [cx + hx, base_y + h, cz + hz])
                    }
                };
                if let Some(box_t) = ray_seg_aabb_t(p0, delta, bmin, bmax)
                    && box_t < best_t
                {
                    let Some(t) = self.fps_cover.refine(
                        eid, glam::Vec3::from_array(p0), glam::Vec3::from_array(delta),
                        best_t.min(1.0), box_t, Some(glam::Vec3::new(cx, base_y, cz)),
                    ) else { continue };
                    if t >= best_t { continue; }
                    best_t = t;
                    hit_entity_id = Some(eid);
                    hit_infantry_bounds = (cat == EntityCategory::Infantry
                        && obj.is_some_and(|o| !o.not_human && !o.natural)
                        && !matches!(raw_name, "DOG" | "ADOG" | "YDOG" | "YADOG"))
                        .then_some((bmin, bmax));
                    hit_terrain = false;
                    hit_wall_cell = None;
                    hit_tree_cell = None;
                }
            }

            // A single manual pulse has no tracked target. Resolve every
            // receiver once, near to far, then let the unobstructed beam
            // expiry below emit one full-length visual even on a miss.
            sonic_hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            for (_, tid, hit_pos, hit_enemy) in sonic_hits {
                let Some(target) = self.substrate.entities.get(tid).filter(|e| e.is_live_on_map())
                else {
                    continue;
                };
                let before = target.health.current();
                let (target_value, target_kind) = self.fps_target_meta(tid, rules);
                self.apply_fps_entity_damage(
                    tid,
                    b.damage,
                    b.shooter_id,
                    b.shooter_house,
                    b.warhead_id,
                    rules,
                    overlay_registry,
                    effects,
                );
                let after = self
                    .substrate
                    .entities
                    .get(tid)
                    .filter(|e| e.lifecycle.object_alive())
                    .map_or(0, |e| e.health.current().max(0));
                self.fps_impact_seq = self.fps_impact_seq.wrapping_add(1);
                self.fps_impact_events.push(FpsImpactEvent {
                    headshot_kill: false,
                    gunner: None,
                    passenger: None,
                    launch_port: None,
                    shooter_id: Some(b.shooter_id),
                    contact_only: false,
                    secondary_hit: true,
                    missile: false,
                    sonic: true,
                    seq: self.fps_impact_seq,
                    start_pos: p0,
                    hit_pos,
                    target_id: Some(tid),
                    target_value,
                    target_kind,
                    hit_enemy,
                    killed: after == 0,
                    damage_dealt: (before - after).max(0),
                    color: b.color,
                    is_beam: false,
                    is_electric: false,
                    is_explosive: false,
                });
            }

            // Terminal detonation for guided homing missiles (including deployed GGI / 3-star GGI):
            // 1) Even if `reached_max_range` tripped on the same terminal tick as `reached_aim`,
            //    NEVER silently swallow the detonation!
            // 2) If a locked homing missile arrives right at its live tracked entity (`b.target_id`)
            //    and narrowly passed through a sub-voxel gap, resolve the direct hit cleanly.
            let homing_near_target = b.homing_turn_rad > 0.0
                && (reached_aim || reached_max_range || b.ticks_left <= 1)
                && tracked_target.is_some_and(|tp| {
                    let dx = p1[0] - tp[0];
                    let dy = p1[1] - tp[1];
                    let dz = p1[2] - tp[2];
                    dx * dx + dy * dy + dz * dz <= 0.95 * 0.95
                });
            if (reached_aim || homing_near_target) && best_t > 1.0 {
                best_t = if reached_aim && delta_len > 0.0 {
                    (1.0 - (1.0 / 256.0) / delta_len).max(0.0)
                } else {
                    1.0
                };
                if let Some(tid) = b.target_id.filter(|&tid| {
                    tid != b.shooter_id
                        && self.substrate.entities.get(tid).is_some_and(|e| {
                            e.lifecycle.object_alive() && !e.lifecycle.in_limbo() && e.health.current() > 0
                        })
                }) {
                    hit_entity_id = Some(tid);
                    hit_terrain = false;
                } else {
                    hit_terrain = true;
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

            let mind_control = b.is_mind_control(rules);
            let sonic_visual = b.is_sonic || b.projectile_name.eq_ignore_ascii_case("Sonic");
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

                let mut headshot = false;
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
                        let mut pings = Vec::new();
                        let (death, _dmg) =
                            crate::sim::combat::world_receiver::commit_receiver(
                                self,
                                &mut run,
                                crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
                                rules,
                                overlay_registry,
                                &mut pings,
                            );
                        let navigation = run.finish();
                        let _ = self.absorb_noncombat_damage_effects(
                            rules,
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
                            // ElectricBoltE / TankBoltE: SpawnShrapnel (0x0046A310)
                            // runs before the victim can die. The 3D ray hits the
                            // hull surface, sometimes in the cell next to its owner.
                            if b.is_electric
                                && target_cat != EntityCategory::Structure
                                && let Some(parent) = rules.projectile(&b.projectile_name)
                                && parent.shrapnel_weapon.is_some()
                                && let Some(target) = self.substrate.entities.get(tid)
                            {
                                let center = crate::sim::movement::ground_pose::object_get_coords(
                                    target, self.resolved_terrain.as_ref(),
                                );
                                let mut origin = Self::world_xyz_to_proj_coord(hit_pos);
                                origin.x = center.x;
                                origin.y = center.y;
                                crate::sim::combat::emit_shrapnel_at(
                                    self, rules, b.shooter_id, parent, origin,
                                );
                            }
                            // Stream A melee shapes: a dog's retail bite is
                            // lethal only to infantry (0 otherwise), replacing
                            // the old unconditional 4; the Brute and Terror
                            // Drone keep their weapon damage with the FPS floor.
                            let multiplier = self.pilot_drive_options().headshot_percent;
                            let applied_dmg = if let Some(kind) = b.melee_kind {
                                fps_specials_a::fps_melee_hit_damage(kind, target_cat, b.damage)
                            } else if multiplier > 100 && hit_enemy && b.damage > 0
                                && self.fps_controlled_entity == Some(b.shooter_id)
                                && (b.launch_port.is_some() || b.passenger.is_some())
                                && !b.is_beam && !b.is_electric && !b.is_prism && !sonic_visual
                                && !b.is_repair && b.homing_turn_rad == 0.0 && b.proximity_fuse == 0.0
                                && !rules.projectile(&b.projectile_name).is_some_and(|p|
                                    p.rot > 0 || p.dropping || p.airburst || p.flak_scatter || p.very_high)
                                && let Some(bounds) = hit_infantry_bounds
                                && let Some(unit) = self.substrate.entities.get(tid)
                                && infantry_head_contact(p0, delta, t_clamped, bounds,
                                    unit.infantry_sprite_pose()
                                        .filter(|(pose, _)| matches!(pose, 2 | 6 | 8))
                                        .map(|_| Self::fps_hull_axis(unit.body_facing.current(self.session.binary_frame()))))
                            {
                                // Only scale this receiver. Splash and secondary shots retain b.damage.
                                headshot = true;
                                ((i64::from(b.damage) * i64::from(multiplier) + 50) / 100)
                                    .min(i64::from(i32::MAX)) as i32
                            } else {
                                b.damage
                            };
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
                            let mut pings = Vec::new();
                            let (death, _dmg) =
                                crate::sim::combat::world_receiver::commit_receiver(
                                    self,
                                    &mut run,
                                    crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(
                                        event,
                                    ),
                                    rules,
                                    overlay_registry,
                                    &mut pings,
                                );
                            let navigation = run.finish();
                            let _ = self.absorb_noncombat_damage_effects(
                                rules,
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

                // Trigger authentic area/splash damage for explosive shells, rockets, Kirov bombs, or ground hits.
                // Note: `apply_area_damage_filtered` already excludes `b.shooter_id` (and allies unless force-fire),
                // so never suppress splash near the shooter's horizontal XY (which previously broke Kirov bombs
                // dropped straight beneath the airship!).
                if b.melee_kind.is_none()
                    && !b.is_repair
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
                    // Ground/building/ground-unit impacts must project splash Z onto the ground/bridge plane
                    // so hitting a building roof or upper tank hull never adds 300+ leptons of vertical error
                    // that kills horizontal splash damage to surrounding units!
                    let hit_is_airborne = airburst
                        || hit_entity_id.is_some_and(|tid| {
                            self.substrate.entities.get(tid).is_some_and(|e| {
                                e.category() == EntityCategory::Aircraft
                                    || crate::sim::movement::air_movement::current_fly_height(
                                        e,
                                        self.resolved_terrain.as_ref(),
                                    ) > 128
                            })
                        });
                    let raw_z_lep = ((hit_pos[1] / crate::map::terrain::ELEVATION_TO_WORLD)
                        * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32)
                        .round() as i32;
                    let z_lep = if hit_is_airborne {
                        raw_z_lep
                    } else {
                        let rx = hit_pos[0].max(0.0).floor() as u16;
                        let ry = hit_pos[2].max(0.0).floor() as u16;
                        self.resolved_terrain
                            .as_ref()
                            .and_then(|t| t.cell(rx, ry))
                            .map_or(raw_z_lep, |c| {
                                let gz = i32::from(c.level as i8)
                                    * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS;
                                if let Some(deck_lvl) = c.high_bridge_deck_level() {
                                    let dz = i32::from(deck_lvl)
                                        * crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS;
                                    if (raw_z_lep - dz).abs() < (raw_z_lep - gz).abs() {
                                        dz
                                    } else {
                                        gz
                                    }
                                } else {
                                    gz
                                }
                            })
                    };
                    let impact = ProjectileCoord::new(
                        (hit_pos[0] * 256.0).round() as i32,
                        (hit_pos[2] * 256.0).round() as i32,
                        z_lep,
                    );
                    let exclude_owner = (!b.force_fire).then_some(effective_shooter_owner);
                    let _ = crate::sim::combat::world_receiver::apply_area_damage_filtered(
                        self,
                        rules,
                        overlay_registry,
                        impact,
                        b.damage,
                        warhead,
                        true,
                        (b.shooter_id, b.shooter_house, b.warhead_id),
                        exclude_owner,
                        hit_entity_id,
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
                                headshot_kill: false,
                                gunner: None,
                                passenger: None,
                                launch_port: None,
                                shooter_id: Some(b.shooter_id),
                                contact_only: b.melee_kind.is_some(),
                                secondary_hit: true,
                                missile: b.homing_turn_rad > 0.0 && !b.projectile_name.eq_ignore_ascii_case("TORP"),
                                sonic: sonic_visual,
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
                    let mut pings = Vec::new();
                    let (death, _dmg) = crate::sim::combat::world_receiver::commit_receiver(
                        self,
                        &mut run,
                        crate::sim::combat::combat_aoe::AreaDamageReceiver::Terrain(event),
                        rules,
                        overlay_registry,
                        &mut pings,
                    );
                    let navigation = run.finish();
                    let _ = self.absorb_noncombat_damage_effects(
                        rules,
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
                    self.lifecycle_outputs.emit(LifecycleOutput::PilotBoltCreated(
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
                } else if b.is_beam && !mind_control && !sonic_visual {
                    let col_u8 = if b.is_prism {
                        [150_u8, 232, 255]
                    } else {
                        [
                            (b.color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        ]
                    };
                    self.lifecycle_outputs.emit(LifecycleOutput::PilotLaserCreated(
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
                } else if b.melee_kind.is_none() && !b.is_beam && !mind_control
                    && rules.projectile(&b.projectile_name).is_some_and(|p| p.inviso)
                {
                    self.lifecycle_outputs.emit(LifecycleOutput::PilotLaserCreated(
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
                if b.melee_kind.is_none()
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
                    headshot_kill: headshot && killed && hit_enemy,
                    gunner: b.gunner,
                    passenger: b.passenger,
                    launch_port: b.launch_port.or(b.passenger.map(|_| 0)).filter(|_| b.age_ticks <= 1),
                    shooter_id: Some(b.shooter_id),
                    contact_only: b.melee_kind.is_some(),
                    secondary_hit: mind_control,
                    missile: b.homing_turn_rad > 0.0 && !b.projectile_name.eq_ignore_ascii_case("TORP"),
                    sonic: sonic_visual,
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
                        if self.houses.get(&owner).is_some_and(|h| h.multiplay_passive())
                            || self.object_type(ent.type_ref(), rules)
                                .is_some_and(|kind| fps_hidden_object(kind, ent.category()))
                        {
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
                        let mut pings = Vec::new();
                        let (death, _dmg) = crate::sim::combat::world_receiver::commit_receiver(
                            self,
                            &mut run,
                            crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
                            rules,
                            overlay_registry,
                            &mut pings,
                        );
                        let navigation = run.finish();
                        let _ = self.absorb_noncombat_damage_effects(
                            rules,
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
                        self.lifecycle_outputs.emit(LifecycleOutput::PilotLaserCreated(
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
                            headshot_kill: false,
                            gunner: None,
                            passenger: None,
                            launch_port: None,
                            shooter_id: Some(b.shooter_id),
                            contact_only: false,
                            secondary_hit: false,
                            missile: false,
                            sonic: false,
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
                b.pos = if is_torpedo {
                    self.fps_torpedo_at_surface(p1)
                } else {
                    p1
                };
                b.vel[1] -= b.gravity;
                b.ticks_left = b.ticks_left.saturating_sub(1);
                if !reached_max_range && b.ticks_left > 0 {
                    surviving.push(b);
                } else if b.is_beam {
                    let bf = self.session.binary_frame() as i32;
                    let from_c = Self::world_xyz_to_proj_coord(b.start_pos);
                    let to_c = Self::world_xyz_to_proj_coord(p1);
                    if b.is_electric {
                        self.lifecycle_outputs.emit(LifecycleOutput::PilotBoltCreated(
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
                    } else if !mind_control && !sonic_visual {
                        let col_u8 = [
                            (b.color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        ];
                        self.lifecycle_outputs.emit(LifecycleOutput::PilotLaserCreated(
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
                        headshot_kill: false,
                        gunner: b.gunner,
                        passenger: b.passenger,
                        launch_port: b.launch_port.or(b.passenger.map(|_| 0)).filter(|_| b.age_ticks <= 1),
                        shooter_id: Some(b.shooter_id),
                        contact_only: b.melee_kind.is_some(),
                        secondary_hit: mind_control,
                        missile: b.homing_turn_rad > 0.0 && !b.projectile_name.eq_ignore_ascii_case("TORP"),
                        sonic: sonic_visual,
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
        // Newborn rounds remain at their launch points until the next tick.
        self.step_fps_salvos(rules);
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
    wake_anchor_after_motion(entity, rules, underwater, terrain, binary_frame, false)
}

fn wake_anchor_after_motion(
    entity: &crate::sim::game_entity::GameEntity,
    rules: crate::sim::movement::SpeedRules<'_>,
    underwater: bool,
    terrain: Option<&ResolvedTerrainGrid>,
    binary_frame: u32,
    direct_motion: bool,
) -> Option<crate::sim::anim_class::AnimWorldCoord> {
    // Foot4DA81A bypasses the locomotor (and its movement-wake producer)
    // while sinking. Unit AI owns that hull's separate jittered wake.
    if entity.sinking.is_active() {
        return None;
    }
    let on_cadence = match entity.locomotor.as_ref().map(|loco| loco.active_kind()) {
        Some(crate::rules::locomotor_type::LocomotorKind::Drive) => binary_frame.is_multiple_of(10),
        // Hover Process 514705..514717 exits before its wake on entering
        // a tube. The Drive/Ship tails have no such check.
        Some(crate::rules::locomotor_type::LocomotorKind::Hover) => {
            binary_frame.is_multiple_of(10) && entity.active_tube().is_none()
        }
        Some(crate::rules::locomotor_type::LocomotorKind::Ship) => {
            binary_frame.is_multiple_of(8) && !underwater
        }
        _ => false,
    };
    if !on_cadence
        || !(direct_motion || crate::sim::movement::motion_query::is_moving_now(entity, rules, binary_frame))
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
