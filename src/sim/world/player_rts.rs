//! Local RTS delegation uses the same House queues and movement orders as
//! manual play. The controller is independent of House identity and FPS input.
//!
//! The six player orders are separate squad tasks, not one global mode:
//! - [`RtsDirective::Normal`] is the default: AI develops, keeps home and
//!   mining-line guards, and stages small waves before pushing out.
//! - [`RtsDirective::ActiveDefense`] keeps the army home-side: mobile units
//!   answer threats inside [`ACTIVE_DEFENSE_RADIUS`], intercept raiders and
//!   scouts, then return to the approach chokes. It never marches across the
//!   map at the enemy main base.
//! - [`RtsDirective::PlannedAttack`] stages a full wave at a forward rally
//!   cell and only pushes once it has enough strength; attackers with
//!   `AttackMove` travel under arms instead of walking blind.
//! - [`RtsDirective::PrecisionStrike`] attacks one entity or cell, filtered by
//!   each unit's anti-air/ground capability, and hands a dead named target
//!   off to its last known cell before returning to [`RtsDirective::Normal`].
//! - [`RtsDirective::Occupy`] merges area defense into a single zone-hold
//!   order wired into the defense geometry: hold [`OCCUPY_HOLD_RADIUS`],
//!   counterattack only inside [`AREA_DEFENSE_ENGAGE_RADIUS`], then guard.
//! - [`RtsDirective::RallyForce`] only detaches up to `RALLY_SQUAD_MAX`
//!   mobile units nearest the player's FPS unit (or chosen leader); the rest
//!   keep attacking. Escorts focus the player's recent FPS fire target and
//!   spread into flank/rear posts instead of crowding one cell.
//!
//! [`Simulation::fps_controlled_entity`] is never ordered, never assigned a
//! squad and never admitted as an attack/rally recipient; releasing it through
//! `restore_rts_unit_control` only drops its stale bookkeeping, so the next
//! pass may schedule it normally.
//!
//! Economy handoff: [`Simulation::delegated_economy_expansion`] reads the
//! reservation `ai_economy_expansion` set for this pass, so
//! [`Simulation::delegated_production`] saves for a replacement harvester,
//! refinery, war factory or expansion MCV before it queues anything else.
//! Refineries ready for placement first use the expansion's planned ore site.
//! [`Simulation::rts_economy_support_points`] is the read side: refineries and
//! miners, with a miner flagged when it is idle, damaged, or standing off ore,
//! plus the ore cell of a `RouteBlocked` economy, so the guard planner puts its
//! post on the mining line and clears the blocked route.

use std::collections::{BTreeMap, BTreeSet};

use crate::map::entities::EntityCategory;
use crate::rules::object_type::{FactoryType, ObjectType};
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::ai_base_building::expansion::{self, BudgetPlan, ExpansionPhase};
use crate::sim::ai_base_site::{SiteKey, find_base_building_site};
use crate::sim::ai_unit_choice::UnitChoiceKind;
use crate::sim::combat::TargetKind;
use crate::sim::command::{Command, CommandEnvelope};
use crate::sim::game_entity::GameEntity;
use crate::sim::intern::InternedId;
use crate::sim::miner::MinerState;
use crate::sim::mission::MissionType;
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::occupancy::CellObjectMember;
use crate::sim::production::{self, ProductionCategory};
use crate::sim::scenario_session::ScenarioGameMode;

use super::{FrameEffects, Simulation};

#[path = "player_rts_squads.rs"]
mod squads;

use squads::{MobileMode, SquadAssignment, SquadRole, UnitFacts};

/// Frames between delegation passes (8 frames ≈ 2 passes/sec at 15 FPS for crisp PvP micro).
const RTS_PASS_FRAMES: u64 = 8;
/// Commands one pass may emit, shared round-robin across the active tasks.
const RTS_ORDERS_PER_PASS: usize = 48;
/// An enemy this close to a defended asset, the base anchor, or an owned
/// object it is attacking is a defend threat.
const DEFEND_RADIUS: u32 = 14;
/// Active defense widens the alert ring: raids, scouts and saboteurs are
/// intercepted well outside the ordinary guard radius, but the army still
/// stays home-side instead of crossing the map.
const ACTIVE_DEFENSE_RADIUS: u32 = 24;
/// A guard or patrol unit engages a threat this close to its post.
const INTERCEPT_RADIUS: u32 = 10;
/// Precision strike cell assault zone radius.
const STRIKE_ZONE_RADIUS: u32 = 12;
/// Once a strike zone is clear, exposed enemies this close are cleaned up
/// before the squad settles.
const PRECISION_CLEAR_RADIUS: u32 = 20;
/// Occupy / area-defense zone hold and counterattack radii.
const OCCUPY_HOLD_RADIUS: u32 = 6;
const AREA_DEFENSE_ENGAGE_RADIUS: u32 = 16;
/// Rally escorts assist the player's recent FPS fire target inside this range.
const RALLY_FPS_TARGET_RADIUS: u32 = 26;
/// Minimum wave sizes for Normal strike teams vs full Planned assaults.
const AUTO_STRIKE_MIN: usize = 4;
const PLANNED_WAVE_MIN: usize = 6;
/// Defenders per threat, before the available-capability limit.
const DEFENDERS_PER_THREAT: usize = 4;
/// Threats and free-hunt objectives considered per pass; nearest first, so a
/// 20,000-unit map does not turn one pass into an all-pairs scan.
const MAX_THREATS: usize = 16;
const MAX_ATTACK_OBJECTIVES: usize = 32;
/// A following unit re-issues its move once the escorted unit moves this far.
const FOLLOW_REISSUE_CELLS: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RtsTarget {
    Entity(u64),
    Cell { rx: u16, ry: u16 },
}

/// Three selectable skill tiers for the delegated/tactical AI:
/// - [`RtsAiTier::Novice`] (新手): slower command cadence, basic AttackMove waves,
///   no focus-fire pile-on, no wounded rotation/kiting, no Magnetron/Engineer micro.
/// - [`RtsAiTier::Standard`] (普通): medium cadence, concave formation, warhead
///   counter focus fire, multi-building garrison, Tank Bunkers, Superweapons.
/// - [`RtsAiTier::Pro`] (专业 / 冰天王级): high-APM cadence, full squad focus fire
///   with overkill prevention, wounded disengage rotation, long-range & anti-MC
///   kiting, Kirov bomb dodge, Magnetron lift-drop crush, full Engineer steals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum RtsAiTier {
    Novice,
    Standard,
    #[default]
    Pro,
}

impl RtsAiTier {
    pub const fn pass_frames(self) -> u64 {
        match self {
            Self::Novice => 24,
            Self::Standard => 14,
            Self::Pro => RTS_PASS_FRAMES,
        }
    }

    pub const fn orders_per_pass(self) -> usize {
        match self {
            Self::Novice => 12,
            Self::Standard => 24,
            Self::Pro => RTS_ORDERS_PER_PASS,
        }
    }

    pub const fn use_focus_fire(self) -> bool {
        !matches!(self, Self::Novice)
    }

    pub const fn use_advanced_micro(self) -> bool {
        matches!(self, Self::Pro)
    }

    pub const fn use_support_tactics(self) -> bool {
        !matches!(self, Self::Novice)
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Novice => Self::Standard,
            Self::Standard => Self::Pro,
            Self::Pro => Self::Novice,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Novice => "新手",
            Self::Standard => "普通",
            Self::Pro => "专业",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RtsDirective {
    /// Alt+1: 正常 — AI 自主发展、常规留守与分波进攻。
    Normal,
    /// Alt+2: 积极防御 — 扩大警戒与主动拦截半径，不跨图强攻敌方主基地。
    ActiveDefense,
    /// Alt+3: 计划攻击 — 集结足够规模与战力后稳步推进。
    PlannedAttack,
    /// Alt+4: 指定攻击 — 精确打击指定实体或区域。
    PrecisionStrike(RtsTarget),
    /// Alt+5: 区域驻守 — 前往指定区域，占领、驻守并经营防区。
    Occupy(RtsTarget),
    /// Alt+6: 集结部队 — 抽调最近的机动单位跟随并协同玩家作战（Observer 不开启）。
    RallyForce(Option<u64>),
}

/// Map-visualization radii `(inner/hold, outer/engage)` for a directive.
///
/// `Normal` and `PlannedAttack` have no player-placed marker, so they return
/// `None`. The app draws the same circles the controller uses, so the two
/// cannot drift apart.
pub fn player_rts_zone_radii(directive: RtsDirective) -> Option<(f32, f32)> {
    match directive {
        RtsDirective::Normal | RtsDirective::PlannedAttack => None,
        RtsDirective::ActiveDefense => {
            Some((DEFEND_RADIUS as f32, ACTIVE_DEFENSE_RADIUS as f32))
        }
        RtsDirective::PrecisionStrike(_) => Some((2.0, STRIKE_ZONE_RADIUS as f32)),
        RtsDirective::Occupy(_) => {
            Some((OCCUPY_HOLD_RADIUS as f32, AREA_DEFENSE_ENGAGE_RADIUS as f32))
        }
        RtsDirective::RallyForce(_) => Some((4.0, 14.0)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
enum AttackMode {
    /// Normal: stage a small strike group before pushing exposed enemy targets.
    Hunt { launched: bool, target: Option<u64> },
    /// PrecisionStrike: strike the specific named target or coordinate.
    Precision(RtsTarget),
    /// PlannedAttack: stage attack squads into a full wave before pushing out.
    Planned { launched: bool, target: Option<u64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
enum ReserveMode {
    /// ActiveDefense: intercept anything inside the widened alert ring, then
    /// hold the approach chokes.
    ActiveDefense,
    /// Occupy: assault into and guard the specified zone.
    Occupy(RtsTarget),
    /// RallyForce: follow and fight alongside the player unit (`None` tracks `fps_controlled_entity`).
    RallyForce(Option<u64>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
enum IssuedTask {
    Evacuate,
    RetreatHarvester,
    MagnetronDrop,
    CaptureEngineer,
    EnterBunker,
    Grind,
    RepairUnit,
    DeployInfantry,
    Garrison,
    Guard,
    Intercept,
    Crush,
    Attack,
    Defend,
    Occupy,
    Rally,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
struct IssuedOrder {
    task: IssuedTask,
    objective: Option<u64>,
    post: Option<(u16, u16)>,
}

/// One order selected for this pass, before the shared 16-command budget.
struct PlannedOrder {
    unit: u64,
    task: IssuedTask,
    objective: Option<u64>,
    post: Option<(u16, u16)>,
    command: Command,
}

/// A live enemy that threatens the base, a refinery, a miner, or an owned
/// object it is already attacking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RtsThreat {
    id: u64,
    rx: u16,
    ry: u16,
    airborne: bool,
    infiltrator: bool,
    health: i32,
    /// `0` = high-priority base infiltrator (Engineer/Spy/Commando) or heavy
    /// bomber (Kirov/Disc); `1` = ordinary threat.
    priority: u8,
}

/// A free-hunt candidate sorted outer-perimeter threat first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RtsObjective {
    id: u64,
    rx: u16,
    ry: u16,
    airborne: bool,
    mobile: bool,
    outer_threat: bool,
}

/// Positions the squad planner covers, derived from the live roster each pass.
struct SquadGeometry {
    anchor: (u16, u16),
    defensive: Vec<(u16, u16)>,
    patrol: Vec<(u16, u16)>,
}

/// One refinery or miner the economy agent (or the guard planner) can ask
/// about. `needs_escort` marks a miner that is idle/holding, off ore, or
/// damaged, so guard posts prefer the mining line over a static choke point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RtsEconomySupportPoint {
    pub entity_id: u64,
    pub rx: u16,
    pub ry: u16,
    pub refinery: bool,
    pub needs_escort: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct PlayerRts {
    owner: InternedId,
    /// Campaign quick orders leave the base and support units under manual control.
    tactical_only: bool,
    /// Selected AI skill tier (Novice / Standard / Pro). Defaults to `Pro`.
    tier: RtsAiTier,
    /// The last player-visible tactical mode. It drives both HUD state and how
    /// the autonomous, attack, escort, occupy, and area-defense squads run.
    directive: Option<RtsDirective>,
    attack: Option<AttackMode>,
    defend: bool,
    reserve: Option<ReserveMode>,
    /// Deterministic role/post of every owned mobile combat unit this pass.
    squads: BTreeMap<u64, SquadAssignment>,
    /// Defender -> threat assignments retained between passes.
    defenders: BTreeMap<u64, u64>,
    /// What each unit was last ordered to do, used to avoid re-issuing the
    /// same order every 15 frames.
    ordered: BTreeMap<u64, IssuedOrder>,
    /// Last live cell of a `PrecisionStrike(Entity)` target. When the named
    /// target dies the squad finishes clearing that cell before falling back.
    precision_last_known: Option<(u16, u16)>,
    /// A player issued an explicit directive since delegation began. Before
    /// that, only idle guards are retasked, so auto play never interrupts a
    /// manual order the player issued before delegating.
    explicit: bool,
    next_visit: u64,
    /// Consecutive passes where a finished ready building had no placeable cell
    /// (`[0]` = Building tab, `[1]` = Defense tab).
    building_place_stalls: [u8; 2],
    /// `(mcv_id, first_seen_tick)` for an extra expansion MCV so it falls back
    /// to deploying locally if the outer ore field is unreachable or blocked.
    expansion_mcv_seen: Option<(u64, u64)>,
    /// Periodic harvester stall watchdog: `entity_id -> (last_cell, stuck_visits, retries)`.
    harvester_watch: BTreeMap<u64, ((u16, u16), u8, u8)>,
    /// Units manually ordered by the player while Cooperative delegation is
    /// active; AI avoids overriding them until an explicit directive reclaims
    /// control.
    manual_claims: BTreeSet<u64>,
}

impl PlayerRts {
    pub(super) fn reserve_walk(&mut self, id: u64) {
        self.manual_claims.insert(id);
        self.ordered.remove(&id);
        self.defenders.remove(&id);
    }

    pub(super) fn release_walk(&mut self, id: u64) {
        self.manual_claims.remove(&id);
    }

    pub(super) fn walking_for_player(&self, id: u64) -> bool {
        self.manual_claims.contains(&id)
    }

    pub(super) fn hash_network_operator(&self, state: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        (self.tier as u8).hash(state);
        self.next_visit.hash(state);
        self.building_place_stalls.hash(state);
        self.expansion_mcv_seen.hash(state);
        self.harvester_watch.hash(state);
        self.defenders.hash(state);
        self.attack.hash(state);
        self.reserve.hash(state);
        self.defend.hash(state);
        self.explicit.hash(state);
        self.directive.hash(state);
        self.ordered.hash(state);
        for (actor, assignment) in &self.squads {
            actor.hash(state);
            (assignment.role as u8).hash(state);
            assignment.post.hash(state);
        }
        self.precision_last_known.hash(state);
        self.manual_claims.hash(state);
    }

    pub(super) fn network_operator(owner: InternedId, difficulty: crate::skirmish_launch::AiDifficulty) -> Self {
        use crate::skirmish_launch::AiDifficulty;
        let tier = match difficulty {
            AiDifficulty::Easy => RtsAiTier::Novice,
            AiDifficulty::Normal => RtsAiTier::Standard,
            AiDifficulty::Hard => RtsAiTier::Pro,
        };
        Self::new(owner, false, tier, 0)
    }

    pub(super) fn difficulty(&self) -> crate::skirmish_launch::AiDifficulty {
        use crate::skirmish_launch::AiDifficulty;
        match self.tier {
            RtsAiTier::Novice => AiDifficulty::Easy,
            RtsAiTier::Standard => AiDifficulty::Normal,
            RtsAiTier::Pro => AiDifficulty::Hard,
        }
    }

    fn new(owner: InternedId, tactical_only: bool, tier: RtsAiTier, next_visit: u64) -> Self {
        Self {
            owner,
            tactical_only,
            tier,
            directive: None,
            attack: None,
            defend: false,
            reserve: None,
            squads: BTreeMap::new(),
            defenders: BTreeMap::new(),
            ordered: BTreeMap::new(),
            precision_last_known: None,
            explicit: false,
            next_visit,
            building_place_stalls: [0, 0],
            expansion_mcv_seen: None,
            harvester_watch: BTreeMap::new(),
            manual_claims: BTreeSet::new(),
        }
    }
}

impl Simulation {
    fn delegable_rts_owner(&self) -> Option<InternedId> {
        if !matches!(
            self.session.game_mode(),
            ScenarioGameMode::Skirmish | ScenarioGameMode::Campaign
        ) || self.session.watcher()
            || self.replaying_recorded_commands
        {
            return None;
        }
        let owner = self.session.current_house()?;
        let house = self.houses.get(&owner)?;
        (house.is_controlled_by_human(self.session.rule_policy())
            && !house.multiplay_passive()
            && !house.is_defeated()
            && !house.has_lost()
            && !house.has_won()
            && !house.is_to_die()
            && !self.session.is_observer_house(owner))
        .then_some(owner)
    }

    pub fn player_rts_delegation_available(&self) -> bool {
        self.delegable_rts_owner().is_some()
    }

    pub fn player_rts_delegated(&self) -> bool {
        self.player_rts
            .as_ref()
            .is_some_and(|rts| !rts.tactical_only && self.delegable_rts_owner() == Some(rts.owner))
    }

    pub(crate) fn player_rts_owns(&self, owner: InternedId) -> bool {
        self.network_ai_operator(owner) || self.player_rts_delegated()
            && self
                .player_rts
                .as_ref()
                .is_some_and(|controller| controller.owner == owner)
    }

    pub fn player_rts_ai_tier(&self) -> RtsAiTier {
        self.player_rts
            .as_ref()
            .map_or(self.player_rts_tier, |controller| controller.tier)
    }

    pub fn set_player_rts_ai_tier(&mut self, tier: RtsAiTier) -> bool {
        let Some(owner) = self.delegable_rts_owner() else {
            return false;
        };
        self.player_rts_tier = tier;
        if let Some(controller) = self.player_rts.as_mut().filter(|rts| rts.owner == owner) {
            controller.tier = tier;
        }
        true
    }

    pub fn cycle_player_rts_ai_tier(&mut self) -> Option<RtsAiTier> {
        let next = self.player_rts_ai_tier().next();
        self.set_player_rts_ai_tier(next).then_some(next)
    }

    #[cfg(test)]
    pub(super) fn player_rts_debug_summary(&self, owner: InternedId) -> String {
        let (pwr_out, pwr_drain) = self
            .power_states
            .get(&owner)
            .map_or((0, 0), |p| (p.total_output(), p.total_drain()));
        let Some(rts) = self.player_rts.as_ref() else {
            return format!("pwr={pwr_out}/{pwr_drain} rts=None");
        };
        let mut roles: BTreeMap<String, usize> = BTreeMap::new();
        for a in rts.squads.values() {
            *roles.entry(format!("{:?}", a.role)).or_default() += 1;
        }
        let mut tasks: BTreeMap<String, usize> = BTreeMap::new();
        for o in rts.ordered.values() {
            *tasks.entry(format!("{:?}", o.task)).or_default() += 1;
        }
        let mut missions: BTreeMap<String, usize> = BTreeMap::new();
        for e in self.substrate.entities.values() {
            if e.owner() == owner
                && matches!(e.category(), EntityCategory::Unit | EntityCategory::Infantry)
                && !e.is_harvester()
                && self.order_actor_admits(e.stable_id())
            {
                *missions
                    .entry(format!("{:?}", e.mission.effective().known()))
                    .or_default() += 1;
            }
        }
        let target_dbg = match rts.attack {
            Some(AttackMode::Hunt { target: Some(tid), .. } | AttackMode::Planned { target: Some(tid), .. }) => {
                if let Some(t) = self.substrate.entities.get(tid) {
                    format!(
                        "tgt={}({}@{},{},hp={})",
                        tid,
                        self.interner.resolve(t.type_ref()),
                        t.position.rx(),
                        t.position.ry(),
                        t.health.current()
                    )
                } else {
                    format!("tgt={tid}(GONE)")
                }
            }
            _ => "tgt=None".to_string(),
        };
        let sample_tanks: Vec<String> = self
            .substrate
            .entities
            .values()
            .filter(|e| {
                e.owner() == owner
                    && e.category() == EntityCategory::Unit
                    && !e.is_harvester()
                    && self.order_actor_admits(e.stable_id())
            })
            .take(4)
            .map(|e| {
                format!(
                    "{}({}@{},{},m={:?},nav={:?},at={:?})",
                    e.stable_id(),
                    self.interner.resolve(e.type_ref()),
                    e.position.rx(),
                    e.position.ry(),
                    e.mission.effective().known(),
                    e.navigation.nav_com(),
                    e.attack_target.target()
                )
            })
            .collect();
        format!(
            "pwr={pwr_out}/{pwr_drain} atk={:?} {target_dbg} stalls={:?} roles={roles:?} tasks={tasks:?} missions={missions:?}\n    tanks={sample_tanks:?}",
            rts.attack, rts.building_place_stalls
        )
    }

    pub fn active_player_rts_directive(&self) -> Option<RtsDirective> {
        let rts = self.player_rts.as_ref()?;
        let directive = if rts.tactical_only {
            rts.directive?
        } else {
            rts.directive.unwrap_or(RtsDirective::Normal)
        };
        (self.delegable_rts_owner() == Some(rts.owner)
            && self.rts_directive_target_is_valid(rts.owner, directive))
        .then_some(directive)
    }

    /// Resolve the active directive to `(directive, live cell, target entity)`
    /// for 2D/3D/minimap markers. `cell` is the strike/hold/leader cell; the
    /// optional entity id lets the map follow a live target. Named precision
    /// targets fall back to their last known cell once destroyed.
    pub fn player_rts_effective_target(
        &self,
    ) -> Option<(RtsDirective, Option<(u16, u16)>, Option<u64>)> {
        let directive = self.active_player_rts_directive()?;
        let mut entity = None;
        let cell = match directive {
            RtsDirective::Normal | RtsDirective::ActiveDefense | RtsDirective::PlannedAttack => None,
            RtsDirective::PrecisionStrike(target) => {
                if let RtsTarget::Entity(id) = target {
                    entity = Some(id);
                }
                let fallback = if matches!(target, RtsTarget::Entity(_)) {
                    self.player_rts
                        .as_ref()
                        .and_then(|rts| rts.precision_last_known)
                } else {
                    None
                };
                self.resolve_rts_target_cell(target).or(fallback)
            }
            RtsDirective::Occupy(target) => {
                if let RtsTarget::Entity(id) = target {
                    entity = Some(id);
                }
                self.resolve_rts_target_cell(target)
            }
            RtsDirective::RallyForce(leader) => {
                let id = leader.or(self.fps_controlled_entity);
                entity = id;
                id.and_then(|id| {
                    self.substrate
                        .entities
                        .get(id)
                        .map(|actor| (actor.position.rx(), actor.position.ry()))
                })
            }
        };
        Some((directive, cell, entity))
    }

    /// Changing the controller only changes who may issue new orders.
    pub fn set_player_rts_delegated(&mut self, delegated: bool) -> bool {
        if !delegated {
            self.player_rts = None;
            return true;
        }
        self.install_rts_controller(false)
    }

    /// Arm the campaign order bar without delegating the house. No tasks run
    /// until an order (including its target, if needed) has been accepted.
    pub fn enable_campaign_quick_orders(&mut self) -> bool {
        self.session.game_mode() == ScenarioGameMode::Campaign && self.install_rts_controller(true)
    }

    fn install_rts_controller(&mut self, tactical_only: bool) -> bool {
        let Some(owner) = self.delegable_rts_owner() else {
            return false;
        };
        if self
            .player_rts
            .as_ref()
            .is_none_or(|rts| rts.owner != owner || rts.tactical_only != tactical_only)
        {
            self.player_rts = Some(PlayerRts::new(owner, tactical_only, self.player_rts_tier, self.session.tick()));
        }
        true
    }

    /// Set the player-visible tactical mode and reset conflicting squad tasks.
    pub fn set_player_rts_directive(&mut self, directive: RtsDirective) -> bool {
        if !self.player_rts_directive_admits(directive) {
            return false;
        }
        let is_campaign = self.is_campaign_mode();
        let Some(controller) = self.player_rts.as_mut() else {
            return false;
        };
        controller.directive = Some(directive);
        controller.explicit = true;
        controller.ordered.clear();
        controller.defenders.clear();
        controller.manual_claims.clear();
        match directive {
            RtsDirective::Normal => {
                if is_campaign {
                    // Campaign Normal develops economy/base and defends nearby
                    // assets without launching autonomous map-wide hunts.
                    controller.attack = None;
                } else {
                    controller.attack = Some(AttackMode::Hunt {
                        launched: false,
                        target: None,
                    });
                }
                controller.defend = true;
                controller.reserve = None;
            }
            RtsDirective::ActiveDefense => {
                controller.attack = None;
                controller.defend = true;
                controller.reserve = Some(ReserveMode::ActiveDefense);
            }
            RtsDirective::PlannedAttack => {
                controller.attack = Some(AttackMode::Planned {
                    launched: false,
                    target: None,
                });
                controller.defend = true;
                controller.reserve = None;
            }
            RtsDirective::PrecisionStrike(target) => {
                controller.attack = Some(AttackMode::Precision(target));
                controller.defend = true;
                controller.reserve = None;
                controller.precision_last_known = None;
            }
            RtsDirective::Occupy(target) => {
                controller.attack = None;
                controller.defend = true;
                controller.reserve = Some(ReserveMode::Occupy(target));
            }
            RtsDirective::RallyForce(unit) => {
                if is_campaign {
                    // Campaign RallyForce gathers the entire available combat force
                    // around the player/target instead of holding half back or
                    // sending the rest off on an autonomous hunt.
                    controller.attack = None;
                    controller.defend = false;
                } else {
                    // Skirmish: the rest of the mobile half keeps attacking; only the
                    // nearest `RALLY_SQUAD_MAX` units detach to follow the player.
                    controller.attack = Some(AttackMode::Hunt {
                        launched: false,
                        target: None,
                    });
                    controller.defend = true;
                }
                controller.reserve = Some(ReserveMode::RallyForce(unit));
            }
        }
        controller.next_visit = self.session.tick();
        true
    }

    /// Return to autonomous play: clears explicit overrides so
    /// [`Self::active_player_rts_directive`] reports [`RtsDirective::Normal`].
    pub fn clear_player_rts_directive(&mut self) {
        if let Some(controller) = &mut self.player_rts {
            controller.directive = None;
            controller.attack = None;
            controller.defend = false;
            controller.reserve = None;
            controller.precision_last_known = None;
            controller.defenders.clear();
            controller.ordered.clear();
            controller.manual_claims.clear();
            controller.next_visit = self.session.tick();
        }
    }

    /// Record manual unit orders issued while Cooperative delegation is active so
    /// the AI does not overwrite player-controlled units.
    pub fn claim_manual_rts_units(&mut self, ids: &[u64]) {
        let Some(owner) = self.player_rts.as_ref().map(|rts| rts.owner) else {
            return;
        };
        let admitted: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|&id| {
                self.substrate.entities.get(id).is_some_and(|e| e.owner() == owner)
                    && self.order_actor_admits(id)
            })
            .collect();
        let Some(controller) = &mut self.player_rts else {
            return;
        };
        for id in admitted {
            controller.manual_claims.insert(id);
            controller.ordered.remove(&id);
            controller.defenders.remove(&id);
        }
    }

    /// The FPS unit is released; drop only our bookkeeping. The next pass
    /// reclassifies the unit from the live roster unless it is still piloted.
    pub(super) fn restore_rts_unit_control(&mut self, id: u64) {
        if let Some(controller) = &mut self.player_rts {
            controller.ordered.remove(&id);
            controller.squads.remove(&id);
            controller.defenders.remove(&id);
        }
    }

    fn player_rts_order_owner(&self) -> Option<InternedId> {
        let rts = self.player_rts.as_ref()?;
        if rts.tactical_only
            && (self.session.game_mode() != ScenarioGameMode::Campaign
                || self.session.input_locked()
                || self.session.scenario_paused())
        {
            return None;
        }
        self.delegable_rts_owner().filter(|&owner| owner == rts.owner)
    }

    pub fn player_rts_orders_available(&self) -> bool {
        self.player_rts_order_owner().is_some()
    }

    /// Order-issuing house without touching the entity store (safe on detached
    /// presentation copies; validate entity targets against `PresentationFrame`).
    pub fn player_rts_order_owner_for_preview(&self) -> Option<InternedId> {
        self.player_rts_order_owner()
    }

    /// Whether [`Self::set_player_rts_directive`] would take `directive` now.
    pub fn player_rts_directive_admits(&self, directive: RtsDirective) -> bool {
        self.player_rts_order_owner()
            .is_some_and(|owner| self.rts_directive_target_is_valid(owner, directive))
    }

    fn rts_directive_target_is_valid(&self, owner: InternedId, directive: RtsDirective) -> bool {
        match directive {
            RtsDirective::Normal | RtsDirective::ActiveDefense | RtsDirective::PlannedAttack => true,
            RtsDirective::PrecisionStrike(RtsTarget::Entity(id)) => {
                self.substrate.entities.get(id).is_some_and(|actor| {
                    self.order_actor_admits(id)
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, owner, actor.owner())
                        && self
                            .houses
                            .get(&actor.owner())
                            .is_none_or(|house| !house.multiplay_passive())
                })
            }
            RtsDirective::PrecisionStrike(RtsTarget::Cell { rx, ry })
            | RtsDirective::Occupy(RtsTarget::Cell { rx, ry }) => {
                self.map_cell_in_bounds((rx as i16, ry as i16))
            }
            RtsDirective::Occupy(RtsTarget::Entity(id)) => {
                self.substrate.entities.get(id).is_some_and(|actor| {
                    self.order_actor_admits(id)
                        && self.map_cell_in_bounds((actor.position.rx() as i16, actor.position.ry() as i16))
                })
            }
            RtsDirective::RallyForce(unit) => {
                let target_id = unit.or(self.fps_controlled_entity);
                target_id.is_some_and(|id| {
                    self.substrate.entities.get(id).is_some_and(|actor| {
                        actor.lifecycle.object_alive()
                            && actor.health.current() > 0
                            && (actor.owner() == owner || self.fps_controlled_entity == Some(id))
                    })
                })
            }
        }
    }

    pub(super) fn update_player_rts(
        &mut self,
        rules: &RuleSet,
        owner: InternedId,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
        generated: &mut Vec<CommandEnvelope>,
    ) {
        // Campaign scripts can lock input for a cinematic or reinforcement
        // sequence. Do not issue new orders while that lock is held.
        if self.player_rts.as_ref().is_some_and(|rts| {
            rts.owner == owner
                && rts.tactical_only
                && (rts.directive.is_none() || !self.player_rts_orders_available())
        }) {
            return;
        }
        let network = self.network_ai_operator(owner);
        let Some(mut rts) = (if network {
            self.crew.operators.remove(&owner)
        } else {
            self.player_rts.take_if(|rts| rts.owner == owner)
        }) else {
            return;
        };
        if network {
            if !self.houses.get(&owner).is_some_and(|h| !h.is_defeated() && !h.has_lost() && !h.is_to_die()) {
                self.crew.operators.insert(owner, rts);
                return;
            }
        } else if self.delegable_rts_owner() != Some(owner) {
            return;
        }
        let now = self.session.tick();
        let before = generated.len();
        self.crew.planning_for = network.then_some(owner);
        if rts.next_visit <= now {
            rts.next_visit = now.saturating_add(rts.tier.pass_frames());
            let execute = now.saturating_add(1);
            let mut send = |payload| generated.push(CommandEnvelope::new(owner, execute, payload));
            let has_campaign_base = !self.is_campaign_mode()
                || !self.houses[&owner].build_const_order().is_empty()
                || self
                    .substrate
                    .entities
                    .values_of_category(EntityCategory::Structure)
                    .any(|actor| {
                        actor.owner() == owner
                            && self.order_actor_admits(actor.stable_id())
                            && self
                                .entity_object_type(actor, rules)
                                .is_some_and(|ty| ty.factory_type().is_some())
                    });
            if !rts.tactical_only && has_campaign_base {
                let occupy_owns_mcv = matches!(rts.reserve, Some(ReserveMode::Occupy(_)))
                    && self.find_available_mcv(&rts, rules).is_some();
                let mut stalls = rts.building_place_stalls;
                let mut exp_mcv_seen = rts.expansion_mcv_seen;
                self.delegated_production(
                    owner,
                    rules,
                    registry,
                    effects,
                    occupy_owns_mcv,
                    &mut stalls,
                    &mut exp_mcv_seen,
                    &mut send,
                );
                rts.building_place_stalls = stalls;
                rts.expansion_mcv_seen = exp_mcv_seen;
            } else if !rts.tactical_only
                && network
                && !matches!(rts.reserve, Some(ReserveMode::Occupy(_)))
                && let Some((id, _, _, ox, oy, w, h, yard)) = self.find_available_mcv(&rts, rules)
                && self.classify_mcv_site_blockers(owner, id, (ox, oy, w, h), yard, rules, registry)
                    == (false, false)
            {
                // All-pilot campaigns have no human commander to issue Occupy.
                // Unfold the first yard in place without scouting for another site.
                send(Command::DeployMcv { entity_id: id });
            }
            if !rts.tactical_only
                && let Some(ReserveMode::Occupy(target)) = rts.reserve
                && let Some(order) = self.plan_occupy_mcv(&rts, rules, registry, target)
            {
                rts.ordered.insert(
                    order.unit,
                    IssuedOrder {
                        task: order.task,
                        objective: order.objective,
                        post: order.post,
                    },
                );
                send(order.command);
            }
            self.delegated_combat(&mut rts, rules, &mut send);
        }
        if network {
            self.crew.planning_for = None;
            self.crew.orders.extend(generated.drain(before..));
            self.crew.operators.insert(owner, rts);
        } else {
            self.player_rts = Some(rts);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn delegated_production(
        &mut self,
        owner: InternedId,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
        occupy_owns_mcv: bool,
        building_place_stalls: &mut [u8; 2],
        expansion_mcv_seen: &mut Option<(u64, u64)>,
        mut send: impl FnMut(Command),
    ) {
        let expansion_owns_mcv = matches!(
            expansion::phase(self, owner),
            ExpansionPhase::AwaitMcv { .. }
                | ExpansionPhase::McvOutbound { .. }
                | ExpansionPhase::NewBase { .. }
        );
        let house = &self.houses[&owner];
        let has_conyard = !house.build_const_order().is_empty();
        if !has_conyard {
            if occupy_owns_mcv {
                // Player-issued Occupy(target) drives and deploys the idle MCV
                // at a buildable site near the target zone first.
            } else if expansion_owns_mcv {
                // The expansion state machine produces, moves and deploys its
                // own MCV. Deploying it here as the base maker would fight
                // that state machine; still run the director so it can drive
                // the MCV to its site when no yard remains.
                expansion::delegated_economy_tick(self, rules, owner, registry);
            } else if let Some((mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, yard)) =
                self.pending_deploy_mcv_site(owner, rules)
            {
                let (has_movable_blocker, has_immovable_blocker) = self.classify_mcv_site_blockers(
                    owner,
                    mcv_id,
                    (ox, oy, w, h),
                    yard,
                    rules,
                    registry,
                );
                if has_immovable_blocker {
                    let already_moving = self
                        .substrate
                        .entities
                        .get(mcv_id)
                        .and_then(|actor| actor.navigation.nav_com())
                        .is_some();
                    if !already_moving
                        && let Some((tx, ty)) = self.find_nearby_deployable_mcv_cell(
                            mcv_id,
                            (mcv_rx, mcv_ry),
                            yard,
                            rules,
                            registry,
                        )
                    {
                        send(Command::Move {
                            entity_id: mcv_id,
                            target_rx: tx,
                            target_ry: ty,
                        });
                    }
                } else if !has_movable_blocker {
                    send(Command::DeployMcv { entity_id: mcv_id });
                }
            }
        } else {
            if house.base_plan().nodes().is_empty() {
                self.initialize_house_base_from_build_const(owner, rules, registry, effects);
            }
            let is_campaign = self.is_campaign_mode();
            // Drive and deploy any extra expansion MCV toward an unserved outer
            // ore field (or a nearby open site if no outer ore is reachable)
            // so a 2nd MCV ALWAYS deploys and expands instead of sitting idle!
            // In Campaign mode, keep extra MCVs under player control so they
            // never trek blindly across shrouded mission triggers.
            if !is_campaign
                && !occupy_owns_mcv
                && !expansion_owns_mcv
                && let Some((mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, yard)) =
                    self.find_mobile_mcv_site(owner, rules, true)
            {
                let now_tick = self.session.tick();
                let first_tick = match *expansion_mcv_seen {
                    Some((prev_id, t)) if prev_id == mcv_id => t,
                    _ => {
                        *expansion_mcv_seen = Some((mcv_id, now_tick));
                        now_tick
                    }
                };
                let timed_out = now_tick.saturating_sub(first_tick) >= 1800;
                let deploy_pending = self
                    .substrate
                    .entities
                    .get(mcv_id)
                    .is_some_and(|actor| actor.seldom.mcv_deploy_pending.is_pending());
                let conyard_cells: Vec<(u16, u16)> = self.houses[&owner]
                    .build_const_order()
                    .iter()
                    .filter_map(|&cid| self.substrate.entities.get(cid))
                    .map(|e| (e.position.rx(), e.position.ry()))
                    .collect();
                let dist_to_nearest_yard = conyard_cells
                    .iter()
                    .map(|&c| squads::cell_distance((mcv_rx, mcv_ry), c))
                    .min()
                    .unwrap_or(0);
                let target_ore = if timed_out {
                    None
                } else {
                    self.find_best_ore_target(owner, rules, 14, 96)
                };
                let ore_deploy_cell = target_ore.and_then(|ore| {
                    self.find_nearby_deployable_mcv_cell(mcv_id, ore, yard, rules, registry)
                });
                let arrived_at_expansion = if timed_out {
                    true
                } else if let Some(ore) = target_ore {
                    let near_ore = squads::cell_distance((mcv_rx, mcv_ry), ore) <= 10
                        && dist_to_nearest_yard >= 10;
                    let near_dest = ore_deploy_cell.is_some_and(|dest| {
                        squads::cell_distance((mcv_rx, mcv_ry), dest) <= 2
                    });
                    near_ore || near_dest
                } else {
                    // No outer ore field: deploy as a 2nd ConYard once clear of
                    // the main ConYard (or immediately if already >= 6 cells away).
                    dist_to_nearest_yard >= 6
                };
                let already_moving = self
                    .substrate
                    .entities
                    .get(mcv_id)
                    .and_then(|actor| actor.navigation.nav_com())
                    .is_some();
                if deploy_pending {
                    // MCV is rotating onto deploy facing; do not interrupt with Move.
                } else if arrived_at_expansion {
                    let (has_movable_blocker, has_immovable_blocker) = self
                        .classify_mcv_site_blockers(
                            owner,
                            mcv_id,
                            (ox, oy, w, h),
                            yard,
                            rules,
                            registry,
                        );
                    if has_immovable_blocker {
                        if !already_moving
                            && let Some((tx, ty)) = self.find_nearby_deployable_mcv_cell(
                                mcv_id,
                                (mcv_rx, mcv_ry),
                                yard,
                                rules,
                                registry,
                            )
                        {
                            send(Command::Move {
                                entity_id: mcv_id,
                                target_rx: tx,
                                target_ry: ty,
                            });
                        }
                    } else if !has_movable_blocker {
                        send(Command::DeployMcv { entity_id: mcv_id });
                    }
                } else if !already_moving {
                    if let Some(dest) = ore_deploy_cell {
                        send(Command::Move {
                            entity_id: mcv_id,
                            target_rx: dest.0,
                            target_ry: dest.1,
                        });
                    } else if let Some((tx, ty)) = self.find_nearby_deployable_mcv_cell(
                        mcv_id,
                        (mcv_rx, mcv_ry),
                        yard,
                        rules,
                        registry,
                    ) {
                        send(Command::Move {
                            entity_id: mcv_id,
                            target_rx: tx,
                            target_ry: ty,
                        });
                    } else if let Some(ore) = target_ore {
                        send(Command::Move {
                            entity_id: mcv_id,
                            target_rx: ore.0,
                            target_ry: ore.1,
                        });
                    }
                }
            } else {
                *expansion_mcv_seen = None;
            }
        }
        let owner_name = self.interner.resolve(owner).to_owned();
        // Auto-repair damaged structures when credits are healthy, capped per pass.
        if production::credits_for_owner(self, &owner_name) >= 600 {
            let mut repaired = 0usize;
            for actor in self.substrate.entities.values() {
                if actor.owner() != owner
                    || actor.category() != EntityCategory::Structure
                    || actor.building.repairing.is_on()
                    || !self.order_actor_admits(actor.stable_id())
                {
                    continue;
                }
                if let Some(ty) = self.entity_object_type(actor, rules)
                    && actor.health.current() * 10 < ty.strength * 9
                {
                    send(Command::ToggleRepair {
                        entity_id: actor.stable_id(),
                    });
                    repaired += 1;
                    if repaired >= 2 {
                        break;
                    }
                }
            }
        }
        // Flush any completed mobile production waiting at a factory door so
        // headless simulations and busy factory doors never stall at stage 54.
        for category in [
            ProductionCategory::Infantry,
            ProductionCategory::Vehicle,
            ProductionCategory::Aircraft,
            ProductionCategory::Ship,
        ] {
            if self
                .production
                .factories()
                .view(owner, category)
                .and_then(|slot| slot.complete_object())
                .is_some()
            {
                send(Command::PlaceProducedMobile { category });
            }
        }
        let ready_buildings = production::ready_buildings_for_owner(self, rules, &owner_name);
        let has_ready_main = ready_buildings
            .iter()
            .any(|b| b.queue_category != ProductionCategory::Defense);
        let has_ready_def = ready_buildings
            .iter()
            .any(|b| b.queue_category == ProductionCategory::Defense);
        if !has_ready_main {
            building_place_stalls[0] = 0;
        }
        if !has_ready_def {
            building_place_stalls[1] = 0;
        }
        if !ready_buildings.is_empty() {
            for building in ready_buildings {
                let stall_idx = usize::from(building.queue_category == ProductionCategory::Defense);
                let name = self.interner.resolve(building.type_id);
                let Some(ty) = rules.object(name) else {
                    continue;
                };
                // A refinery the expansion director queued goes to its planned
                // ore site first. The ordinary plan site remains the fallback when
                // the expansion site is out of bounds or out of the build area.
                let planned = (ty.resource_destination || is_refinery_building(rules, ty))
                    .then(|| expansion::planned_refinery_site(self, owner))
                    .flatten()
                    .filter(|&(x, y)| {
                        self.map_cell_in_bounds((x as i16, y as i16))
                            && production::is_within_build_area(self, rules, &owner_name, ty, x, y)
                    });
                let primary_site = match planned {
                    Some((x, y)) => (x as i16, y as i16),
                    None => find_base_building_site(self, rules, owner, ty, SiteKey::Ordinary),
                };
                let valid_site = |site: (i16, i16)| {
                    site != (0, 0)
                        && self.map_cell_in_bounds(site)
                        && production::is_within_build_area(
                            self,
                            rules,
                            &owner_name,
                            ty,
                            site.0 as u16,
                            site.1 as u16,
                        )
                        && crate::sim::build_site::can_place_building_at(
                            self, rules, registry, ty, site, None, None, None,
                        )
                };
                let is_refinery = ty.resource_destination || is_refinery_building(rules, ty);
                let ore_creep_target = if is_refinery {
                    // Always place refineries as close as possible to rich live ore
                    // to shorten harvester round-trip paths.
                    self.find_best_ore_target(owner, rules, 0, 36)
                } else if ty.power > 0
                    || ty.factory_type() == Some(FactoryType::InfantryType)
                    || ty.radar
                    || ty.unit_repair
                {
                    // Base-creep toward the nearest unserved rich ore patch (>= 10
                    // cells from existing refineries) so build radius extends right
                    // onto new ore fields.
                    self.find_best_ore_target(owner, rules, 10, 34)
                } else {
                    None
                };
                let ore_directed_site = ore_creep_target.and_then(|ore| {
                    self.find_ore_directed_building_site(
                        owner,
                        &owner_name,
                        ty,
                        rules,
                        registry,
                        ore,
                    )
                });
                let chosen_site = if is_refinery {
                    planned
                        .map(|(x, y)| (x as i16, y as i16))
                        .filter(|&s| valid_site(s))
                        .or(ore_directed_site)
                        .or_else(|| valid_site(primary_site).then_some(primary_site))
                        .or_else(|| {
                            self.find_fallback_building_site(
                                owner,
                                &owner_name,
                                ty,
                                rules,
                                registry,
                                false,
                            )
                        })
                } else if is_defense_turret(rules, ty) || ty.grinding {
                    // Place forward turrets & Yuri's Grinder on the perimeter, while
                    // every 3rd turret anchors near the ConYard/War Factory core to
                    // shred flanking Engineers and drops.
                    let existing_defenses = self
                        .substrate
                        .entities
                        .values_of_category(EntityCategory::Structure)
                        .filter(|actor| {
                            actor.owner() == owner
                                && self.order_actor_admits(actor.stable_id())
                                && self
                                    .entity_object_type(actor, rules)
                                    .is_some_and(|bty| is_defense_turret(rules, bty))
                        })
                        .count();
                    let forward_perimeter = ty.grinding || existing_defenses % 2 == 0;
                    self.find_fallback_building_site(
                        owner,
                        &owner_name,
                        ty,
                        rules,
                        registry,
                        forward_perimeter,
                    )
                        .or_else(|| valid_site(primary_site).then_some(primary_site))
                } else if (self.houses.get(&owner).is_some_and(|h| h.tracking().war_factories() >= 1)
                    || is_tech_center(rules, ty)
                    || ty.weapons_factory
                    || ty.unit_repair)
                    && valid_site(primary_site)
                {
                    Some(primary_site)
                } else if let Some(creep_site) = ore_directed_site {
                    Some(creep_site)
                } else if valid_site(primary_site) {
                    Some(primary_site)
                } else {
                    self.find_fallback_building_site(owner, &owner_name, ty, rules, registry, false)
                };
                if let Some((x, y)) = chosen_site {
                    building_place_stalls[stall_idx] = 0;
                    // Match the placed building to its native plan node. The
                    // actual PLACE receiver still validates the foundation.
                    if let Some(index) = rules.building_type_index(name)
                        && let Some(node) =
                            crate::sim::ai_base_building::find_node(self, rules, owner, index, registry)
                    {
                        self.houses
                            .get_mut(&owner)
                            .unwrap()
                            .base_plan_mut()
                            .assign_site(
                                node,
                                crate::sim::base_plan::pack_base_plan_cell(i32::from(x), i32::from(y)),
                            );
                    }
                    send(Command::PlaceReadyBuilding {
                        type_id: building.type_id,
                        rx: x as u16,
                        ry: y as u16,
                    });
                } else {
                    building_place_stalls[stall_idx] =
                        building_place_stalls[stall_idx].saturating_add(1);
                    if building_place_stalls[stall_idx] >= 3 {
                        building_place_stalls[stall_idx] = 0;
                        send(Command::CancelProductionByType {
                            type_id: building.type_id,
                            all: false,
                        });
                    }
                }
            }
        }

        // Pull from stock AI choices, but supersede wall clutter with a clean
        // RTS build order (Power -> Refinery -> Barracks -> War Factory ->
        // Radar -> Battle Lab -> Expansion), while building turret defenses in
        // parallel on the `ProductionCategory::Defense` factory slot.
        crate::sim::ai_base_building::choose_building(self, rules, owner, registry);
        let economy_budget = self.delegated_economy_expansion(owner, rules);
        let house = &self.houses[&owner];
        let tracking = house.tracking();
        let war_factories = tracking.war_factories();
        // Deployed Yuri Slave Miners (`YAREFN`, `enslaves.is_some()`) are
        // self-harvesting structures; count them as active gatherers so Yuri
        // never permanently locks an urgent harvester reserve after deploying.
        let deployed_slave_miners = i32::try_from(
            self.substrate
                .entities
                .values_of_category(EntityCategory::Structure)
                .filter(|actor| {
                    actor.owner() == owner
                        && self.order_actor_admits(actor.stable_id())
                        && self
                            .entity_object_type(actor, rules)
                            .is_some_and(|ty| ty.enslaves.is_some())
                })
                .count(),
        )
        .unwrap_or(0);
        let gatherers = tracking
            .resource_gatherers()
            .saturating_add(deployed_slave_miners);
        let (power_out, power_drain, blackout) = self
            .power_states
            .get(&owner)
            .map_or((0, 0, false), |power| {
                (
                    power.total_output(),
                    power.total_drain(),
                    power.blackout_remaining(self.session.binary_frame()) > 0,
                )
            });
        let power_short = power_drain > power_out || blackout;
        let bld_counts = self.delegated_building_snapshot(owner, rules);
        let mobile_slave_miners = i32::try_from(
            self.substrate
                .entities
                .values_of_category(EntityCategory::Unit)
                .filter(|actor| {
                    actor.owner() == owner
                        && self.order_actor_admits(actor.stable_id())
                        && self.entity_object_type(actor, rules).is_some_and(|ty| {
                            ty.deploys_into
                                .as_deref()
                                .and_then(|d| rules.object(d))
                                .is_some_and(|d| is_refinery_building(rules, d))
                        })
                })
                .count(),
        )
        .unwrap_or(0);
        let refineries = tracking
            .resource_destinations()
            .max(i32::try_from(bld_counts.refineries).unwrap_or(i32::MAX))
            .saturating_add(mobile_slave_miners);
        let queued_power_drain: i32 = [ProductionCategory::Building, ProductionCategory::Defense]
            .into_iter()
            .filter_map(|cat| {
                self.production
                    .factories()
                    .view(owner, cat)
                    .and_then(|s| s.object.as_ref().map(|o| o.type_id))
                    .and_then(|type_id| rules.object(self.interner.resolve(type_id)))
            })
            .map(|ty| (-ty.power).max(0))
            .sum();
        let power_headroom = power_out - power_drain - queued_power_drain;
        let (
            infantry_count,
            vehicle_count,
            aircraft_count,
            aa_count,
            mobile_aa_count,
            heavy_armor_count,
            owned_type_counts,
        ) = self.delegated_force_snapshot(owner, rules);
        let min_headroom = if bld_counts.tech_centers >= 1 {
            // NASAM drains 50 power and needs `power_headroom >= 75` (`pwr_safe`).
            // Keep 80 headroom until 2 AA turrets are up so we never deadlock at 60-74.
            if bld_counts.aa_defenses < 2 { 80 } else { 60 }
        } else if bld_counts.radars >= 1
            || refineries >= 2
            || (bld_counts.power_plants == 1 && (heavy_armor_count >= 1 || vehicle_count >= 1))
        {
            105
        } else {
            50
        };
        let power_low_headroom = refineries >= 1 && power_headroom < min_headroom;
        let building_type = house.ai_production().building_choice();
        let building_name = rules
            .building_type_at(building_type)
            .map(|ty| ty.id.as_str());
        let choices = production::build_options_for_owner(self, rules, &owner_name);
        let money = production::credits_for_owner(self, &owner_name);
        let unpaid_queued_cost: i32 = [
            ProductionCategory::Building,
            ProductionCategory::Defense,
            ProductionCategory::Vehicle,
            ProductionCategory::Infantry,
            ProductionCategory::Aircraft,
            ProductionCategory::Ship,
        ]
        .into_iter()
        .filter_map(|cat| {
            let slot = self.production.factories().view(owner, cat)?;
            let obj = slot.object.as_ref()?;
            let ty = rules.object(self.interner.resolve(obj.type_id))?;
            let rem = ((54_i32 - i32::from(slot.progress).clamp(0, 54)) * ty.cost.max(0)) / 54;
            Some(rem.max(0))
        })
        .sum();
        let mut spendable = money.saturating_sub(unpaid_queued_cost);
        let can_queue = |sim: &Self, category| {
            sim.production
                .factories()
                .view(owner, category)
                .is_none_or(|slot| slot.object.is_none())
        };
        let building_slot_idle = has_conyard && can_queue(self, ProductionCategory::Building);
        let defense_slot_idle = has_conyard && can_queue(self, ProductionCategory::Defense);
        let non_wall_building = |option: &&production::BuildOption| {
            option.queue_category == ProductionCategory::Building
                && option.enabled
                && !option.at_build_limit
                && rules
                    .object(self.interner.resolve(option.type_id))
                    .is_some_and(|ty| !ty.wall && !ty.gate && !ty.naval)
        };
        let eligible_defense_option = |option: &&production::BuildOption| {
            matches!(
                option.queue_category,
                ProductionCategory::Defense | ProductionCategory::Building
            ) && option.enabled
                && !option.at_build_limit
                && rules
                    .object(self.interner.resolve(option.type_id))
                    .is_some_and(|ty| is_defense_turret(rules, ty))
        };
        let eligible_building = choices
            .iter()
            .filter(non_wall_building)
            .find(|option| building_name == Some(self.interner.resolve(option.type_id)));
        let can_place_any_site = |ty: &ObjectType| {
            let planned = (ty.resource_destination || is_refinery_building(rules, ty))
                .then(|| expansion::planned_refinery_site(self, owner))
                .flatten()
                .filter(|&(x, y)| {
                    self.map_cell_in_bounds((x as i16, y as i16))
                        && production::is_within_build_area(self, rules, &owner_name, ty, x, y)
                        && crate::sim::build_site::can_place_building_at(
                            self,
                            rules,
                            registry,
                            ty,
                            (x as i16, y as i16),
                            None,
                            None,
                            None,
                        )
                });
            if planned.is_some() {
                return true;
            }
            let primary_site =
                find_base_building_site(self, rules, owner, ty, SiteKey::Ordinary);
            if primary_site != (0, 0)
                && self.map_cell_in_bounds(primary_site)
                && production::is_within_build_area(
                    self,
                    rules,
                    &owner_name,
                    ty,
                    primary_site.0 as u16,
                    primary_site.1 as u16,
                )
                && crate::sim::build_site::can_place_building_at(
                    self,
                    rules,
                    registry,
                    ty,
                    primary_site,
                    None,
                    None,
                    None,
                )
            {
                return true;
            }
            self.find_fallback_building_site(
                owner,
                &owner_name,
                ty,
                rules,
                registry,
                is_defense_turret(rules, ty),
            )
            .is_some()
        };
        let best_placeable_building = |pred: &dyn Fn(&ObjectType) -> i32| {
            choices
                .iter()
                .filter(non_wall_building)
                .filter_map(|option| {
                    let ty = rules.object(self.interner.resolve(option.type_id))?;
                    let score = pred(ty);
                    (score > 0 && can_place_any_site(ty)).then_some((score, option))
                })
                .max_by_key(|&(score, opt)| (score, -opt.cost, opt.type_id))
                .map(|(_, opt)| opt)
        };
        let best_building = |pred: &dyn Fn(&ObjectType) -> i32| {
            choices
                .iter()
                .filter(non_wall_building)
                .filter_map(|option| {
                    let ty = rules.object(self.interner.resolve(option.type_id))?;
                    let score = pred(ty);
                    (score > 0).then_some((score, option))
                })
                .max_by_key(|&(score, opt)| (score, -opt.cost, opt.type_id))
                .map(|(_, opt)| opt)
        };
        let power_opt = best_building(&|ty| ty.power);
        let refinery_opt = best_building(&|ty| i32::from(is_refinery_building(rules, ty)));
        let barracks_opt = best_building(&|ty| {
            i32::from(ty.factory_type() == Some(FactoryType::InfantryType))
        });
        let war_factory_opt = best_building(&|ty| i32::from(ty.weapons_factory));
        let war_factory_placeable_opt =
            best_placeable_building(&|ty| i32::from(ty.weapons_factory));
        let radar_opt = best_building(&|ty| {
            if ty.radar && ty.factory_type() == Some(FactoryType::AircraftType) {
                3
            } else if ty.radar {
                2
            } else if ty.factory_type() == Some(FactoryType::AircraftType) {
                1
            } else {
                0
            }
        });
        let airfield_opt = best_placeable_building(&|ty| {
            i32::from(ty.factory_type() == Some(FactoryType::AircraftType))
        });
        let service_depot_opt = best_placeable_building(&|ty| {
            if ty.grinding {
                3
            } else if ty.unit_repair {
                2
            } else {
                0
            }
        });
        let conyard_count = house.build_const_order().len().max(1);
        let unserved_ore_in_reach = self
            .find_best_ore_target(owner, rules, 10, 32)
            .is_some_and(|ore| {
                self.substrate
                    .entities
                    .values_of_category(EntityCategory::Structure)
                    .any(|actor| {
                        actor.owner() == owner
                            && self.order_actor_admits(actor.stable_id())
                            && squads::cell_distance(
                                (actor.position.rx(), actor.position.ry()),
                                ore,
                            ) <= 10
                    })
            });

        // Excess or depleted redundant stationary refineries are sold back
        // conservatively: NEVER sell a refinery that still sits near live ore
        // (within 18 cells), NEVER sell below 2 refineries, and sell at most
        // one dry surplus refinery per pass.
        let base_center = Some(house.base_plan_center())
            .filter(|&c| c != (0, 0))
            .unwrap_or_else(|| self.rts_defense_anchor(owner, &[]));
        let mut live_refineries: Vec<(bool, std::cmp::Reverse<u32>, u32, u64)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter(|actor| {
                let id = actor.stable_id();
                actor.owner() == owner
                    && self.order_actor_admits(id)
                    && !actor.building_down()
                    && !actor.in_construction_bstate()
                    && self
                        .entity_object_type(actor, rules)
                        .is_some_and(|ty| {
                            is_refinery_building(rules, ty) && ty.undeploys_into.is_none()
                        })
            })
            .map(|actor| {
                let pt = (actor.position.rx(), actor.position.ry());
                let nearby_ore = self.count_live_ore_near(rules, pt, 18);
                (
                    nearby_ore == 0,
                    std::cmp::Reverse(nearby_ore),
                    squads::cell_distance(base_center, pt),
                    actor.stable_id(),
                )
            })
            .collect();
        live_refineries.sort();
        let all_live_refs_dry = !live_refineries.is_empty()
            && live_refineries.iter().all(|&(dry, _, _, _)| dry);
        // Scale stationary refineries with Construction Yards so each newly
        // deployed expansion MCV develops its own refinery + production cluster!
        let uses_slave_miners = deployed_slave_miners > 0 || mobile_slave_miners > 0;
        let max_refineries_usize = if conyard_count >= 3 {
            5
        } else if conyard_count == 2 {
            4
        } else if (uses_slave_miners && bld_counts.service_depots >= 1)
            || (unserved_ore_in_reach && all_live_refs_dry)
        {
            3
        } else {
            2
        };
        let max_refineries = i32::try_from(max_refineries_usize).unwrap_or(2);
        let any_building_selling = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .any(|actor| {
                actor.owner() == owner
                    && self.order_actor_admits(actor.stable_id())
                    && actor.building_down()
            });
        let is_campaign_prod = self.is_campaign_mode();
        let allow_dry_sell = self.overlay_grid.is_none();
        if !is_campaign_prod && !any_building_selling && live_refineries.len() > max_refineries_usize {
            if let Some(&(_, _, _, surplus_id)) = live_refineries[max_refineries_usize..]
                .iter()
                .rev()
                .find(|&&(dry, _, _, _)| dry || allow_dry_sell || live_refineries.len() > 4)
            {
                send(Command::SellBuilding {
                    entity_id: surplus_id,
                });
            }
        } else if !is_campaign_prod
            && !any_building_selling
            && live_refineries.len() >= 3
            && live_refineries.iter().any(|&(dry, _, _, _)| !dry)
        {
            // Keep at least 2 active refineries; recycle at most 1 completely
            // dry 3rd+ refinery whose surrounding 18-cell patch is empty.
            if let Some(&(_, _, _, depleted_id)) = live_refineries[2..]
                .iter()
                .rev()
                .find(|&&(dry, _, _, _)| dry)
            {
                send(Command::SellBuilding {
                    entity_id: depleted_id,
                });
            }
        }
        // Emergency 0-refinery recovery: if all refineries were destroyed and
        // cash is trapped below $2000 while harvesters sit full with nowhere to
        // dump, liquidate at most ONE genuinely redundant non-defense structure
        // (never turrets, radar, or essential power plants — selling them in a
        // rapid burst turns a recoverable raid into an instant base suicide).
        // Never auto-sell buildings in Campaign mode (may break mission triggers).
        if !is_campaign_prod
            && !any_building_selling
            && refineries == 0
            && has_conyard
            && building_slot_idle
            && refinery_opt.is_some_and(|r| money < r.cost)
        {
            let liquidatable = self
                .substrate
                .entities
                .values_of_category(EntityCategory::Structure)
                .filter(|actor| {
                    let id = actor.stable_id();
                    actor.owner() == owner
                        && self.order_actor_admits(id)
                        && !actor.building_down()
                        && !actor.in_construction_bstate()
                })
                .filter_map(|actor| {
                    let ty = self.entity_object_type(actor, rules)?;
                    if ty.construction_yard
                        || is_refinery_building(rules, ty)
                        || is_defense_turret(rules, ty)
                    {
                        return None;
                    }
                    let tier = if ty.weapons_factory && war_factories >= 2 {
                        0_u8
                    } else if ty.factory_type() == Some(FactoryType::InfantryType)
                        && bld_counts.barracks >= 2
                    {
                        1
                    } else if ty.factory_type() == Some(FactoryType::AircraftType)
                        && bld_counts.airfields >= 2
                    {
                        2
                    } else if (ty.unit_repair || ty.grinding) && bld_counts.service_depots >= 1 {
                        3
                    } else if ty.power > 0
                        && bld_counts.power_plants >= 3
                        && power_out - power_drain >= ty.power + 25
                    {
                        4
                    } else {
                        return None;
                    };
                    Some((tier, actor.stable_id()))
                })
                .min();
            if let Some((_, sell_id)) = liquidatable {
                send(Command::SellBuilding { entity_id: sell_id });
            }
        }

        let tech_opt = best_building(&|ty| i32::from(is_tech_center(rules, ty)));
        let ore_purifier_opt =
            best_placeable_building(&|ty| i32::from(ty.ore_purifier));
        let industrial_plant_opt =
            best_placeable_building(&|ty| i32::from(ty.factory_plant));
        let superweapon_opt =
            best_placeable_building(&|ty| i32::from(ty.super_weapon.is_some()));

        // Reuse the existing pass. Keep one weight per armor class, not an
        // enemy list per production candidate. Distant sightings count less.
        let mut pressure = BTreeMap::<usize, i32>::new();
        let (enemy_near_base, enemy_air_exists, enemy_heavy_air_exists) = {
            let mut near_base = false;
            let mut air_exists = false;
            let mut heavy_air_exists = false;
            for actor in self.substrate.entities.values() {
                if actor.owner() == owner
                    || !self.order_actor_admits(actor.stable_id())
                    || self
                        .house_alliances
                        .is_allied(&self.interner, owner, actor.owner())
                    || self.houses.get(&actor.owner()).is_none_or(|h| {
                        h.is_defeated() || h.multiplay_passive() || h.is_to_die() || h.has_lost()
                    })
                {
                    continue;
                }
                let enemy_ty = self.entity_object_type(actor, rules);
                if enemy_ty.is_some_and(is_transient_script_aircraft) {
                    continue;
                }
                if self.is_airborne_entity(actor, rules)
                    && enemy_ty.is_some_and(combat_type)
                {
                    air_exists = true;
                    if actor.health.current() >= 500
                        || enemy_ty.is_some_and(|t| {
                            t.id.eq_ignore_ascii_case("DISK") || t.id.eq_ignore_ascii_case("ZEP")
                        })
                    {
                        heavy_air_exists = true;
                    }
                }
                let pos = (actor.position.rx(), actor.position.ry());
                if matches!(actor.category(), EntityCategory::Infantry | EntityCategory::Unit)
                    && !self.is_airborne_entity(actor, rules)
                    && self.fog.is_cell_visible(owner, pos.0, pos.1)
                    && !self.fog.is_cell_gap_covered(owner, pos.0, pos.1)
                    && let Some(enemy) = enemy_ty
                    && combat_type(enemy)
                {
                    let weight = if squads::cell_distance(base_center, pos) <= DEFEND_RADIUS { 3 } else { 1 };
                    let bucket = pressure.entry(enemy.armor_id().index()).or_default();
                    *bucket = (*bucket + weight).min(60);
                }
                if matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                ) && enemy_ty.is_some_and(|t| !t.agent)
                    && base_center != (0, 0)
                    && squads::cell_distance(base_center, (actor.position.rx(), actor.position.ry()))
                        <= DEFEND_RADIUS + 4
                {
                    near_base = true;
                }
            }
            (near_base, air_exists, heavy_air_exists)
        };

        // Defenses live on `ProductionCategory::Defense` (BuildCat=Combat) in
        // retail rules, or `Building` in minimal test rules. Put cheap ground
        // turrets down first, scale to Prism/Tesla/Psychic Towers post-Tech,
        // and mix 1 AA turret per 3 ground turrets (or when enemy air exists).
        // Pre-Tech, hold at 1 AA turret against light air (`ORCA`/`JUMPJET`) so
        // `GATECH` isn't delayed by `$1800` on `GAPOWR #3 + NASAM #2`; allow 2
        // immediately against heavy air (`DISK`/`ZEP`).
        let aa_defense_cap = if bld_counts.tech_centers >= 1
            && bld_counts.ground_defenses >= 4
            && war_factories >= 2
        {
            3
        } else if bld_counts.tech_centers >= 1 || enemy_heavy_air_exists {
            2
        } else {
            1
        };
        let want_aa_defense = (bld_counts.tech_centers >= 1
            && ((bld_counts.ground_defenses >= 3 && bld_counts.aa_defenses == 0)
                || (bld_counts.ground_defenses >= 2 && bld_counts.aa_defenses < 2 && aa_defense_cap >= 2)))
            || (enemy_air_exists
                && bld_counts.ground_defenses >= 1
                && bld_counts.aa_defenses < aa_defense_cap);
        let defense_opt = choices
            .iter()
            .filter(eligible_defense_option)
            .filter_map(|option| {
                let ty = rules.object(self.interner.resolve(option.type_id))?;
                let aa = ty.anti_air_value > 0;
                let ground =
                    ty.anti_armor_value > 0 || ty.anti_infantry_value > 0 || (ty.primary().is_some() && !aa);
                let base_val = ty.anti_armor_value + ty.anti_air_value + ty.anti_infantry_value + 100;
                let tech_heavy_turret = if bld_counts.tech_centers >= 1 && ground && option.cost >= 1000 {
                    if bld_counts.ground_defenses >= 1
                        && (war_factories >= 2
                            || heavy_armor_count >= 4
                            || enemy_near_base)
                    {
                        1500
                    } else {
                        -2000
                    }
                } else {
                    0
                };
                let score = if want_aa_defense && aa {
                    base_val + 6000
                } else if !want_aa_defense && ground {
                    base_val + 4000 + tech_heavy_turret
                } else {
                    base_val + tech_heavy_turret
                };
                Some((score, option))
            })
            .max_by_key(|&(score, opt)| (score, -opt.cost, opt.type_id))
            .map(|(_, opt)| opt);

        let economy_reserve = economy_budget.map_or(0, |plan| plan.reserve);
        let economy_building_opt = economy_budget.and_then(|plan| {
            choices
                .iter()
                .filter(non_wall_building)
                .find(|option| {
                    let name = self.interner.resolve(option.type_id);
                    let blocked_extra_ref = refineries >= max_refineries
                        && rules
                            .object(name)
                            .is_some_and(|ty| is_refinery_building(rules, ty));
                    !blocked_extra_ref && plan.protects_building(rules, name)
                })
        });

        let combat_total = infantry_count + vehicle_count + aircraft_count;
        let t3_armor_count: usize = owned_type_counts
            .iter()
            .filter_map(|(&tid, &cnt)| {
                let ty = rules.object(self.interner.resolve(tid))?;
                (matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle)
                    && delegated_combat_unit_eligible(rules, ty)
                    && ty.strength >= 140
                    && (ty.tech_level >= 6 || ty.cost >= 1000))
                    .then_some(cnt)
            })
            .sum();
        // Guard critical miner/refinery recovery AND allow mid-game MCV
        // expansion to rich outer ore fields once 6+ combat vehicles stand.
        let effective_econ_reserve = if gatherers == 0
            || refineries == 0
            || (gatherers < refineries && vehicle_count >= 2)
            || (economy_building_opt.is_some() && !enemy_near_base)
            || (vehicle_count >= 6
                && bld_counts.tech_centers >= 1
                && war_factories >= 2
                && t3_armor_count >= 2
                && !enemy_near_base
                && economy_budget.is_some_and(|p| p.unit_choice.is_some()))
        {
            economy_reserve
        } else {
            0
        };

        // Fund the next income unit before parallel queues consume the balance.
        // Scale harvesters with War Factories in classic RA2 pro ratios:
        // 1 WF -> 3-4 miners, 2 WF -> 5 miners ("五牛两重"), 3 WF -> 6 miners ("六牛三重").
        let midgame_scaled =
            bld_counts.tech_centers >= 1 || heavy_armor_count >= 5 || conyard_count >= 2;
        let harvester_wanted = delegated_harvester_target(
            refineries,
            war_factories,
            vehicle_count,
            enemy_near_base && !midgame_scaled,
            uses_slave_miners,
        )
        .max(if conyard_count >= 2 {
            (refineries * 2).min(9)
        } else {
            0
        });
        let target_base_miners = if war_factories >= 2 && heavy_armor_count >= 5 {
            4
        } else if refineries >= 2
            && heavy_armor_count >= 5
            && (bld_counts.tech_centers == 0 || t3_armor_count >= 3 || war_factories >= 2)
        {
            3
        } else {
            refineries.max(2)
        };
        let grow_income = gatherers < harvester_wanted
            && (gatherers == 0
                || ((gatherers < target_base_miners
                    || (heavy_armor_count >= 6
                        && (bld_counts.tech_centers == 0
                            || t3_armor_count >= 2
                            || war_factories >= 2))
                    || spendable >= 2400)
                    && ((war_factories >= 1
                        && (refineries >= 2 || uses_slave_miners || money >= 3600)
                        && (heavy_armor_count >= 3 || vehicle_count >= 4)
                        && !enemy_near_base)
                        || (refineries >= 2
                            && (vehicle_count >= 5 || (gatherers < 3 && heavy_armor_count >= 3))))));
        let miner_reserve = if has_conyard
            && war_factories > 0
            && grow_income
            && (gatherers == 0
                || ((heavy_armor_count >= 3 || vehicle_count >= 4) && gatherers < refineries)
                || (uses_slave_miners && gatherers < 3 && vehicle_count >= 3 && !enemy_near_base)
                || (refineries >= 2
                    && gatherers < 3
                    && heavy_armor_count >= 3
                    && (bld_counts.tech_centers == 0 || t3_armor_count >= 3 || war_factories >= 2))
                || (!enemy_near_base
                    && war_factories >= 2
                    && gatherers < 4
                    && heavy_armor_count >= 5)
                || (heavy_armor_count >= 6 && !enemy_near_base && spendable >= 900))
            && can_queue(self, ProductionCategory::Vehicle)
        {
            choices.iter().filter(|option| {
                option.queue_category == ProductionCategory::Vehicle
                    && option.enabled && !option.at_build_limit
                    && rules.object(self.interner.resolve(option.type_id))
                        .is_some_and(|ty| ty.resource_gatherer && !ty.naval)
            }).map(|option| option.cost).min().unwrap_or(0)
        } else {
            0
        };
        let effective_econ_reserve = effective_econ_reserve.max(miner_reserve);

        let need_tech_power = bld_counts.radars >= 1
            && bld_counts.tech_centers == 0
            && tech_opt
                .and_then(|opt| rules.object(self.interner.resolve(opt.type_id)))
                .is_some_and(|ty| ty.power < 0 && power_headroom < (-ty.power) + 40);

        // Strategic RTS Base Architect (main Building tab):
        // 1) Critical power & economy recovery;
        // 2) Core opening: Power -> Refinery -> Barracks -> War Factory;
        // 3) 2nd Power Plant -> 2nd Refinery -> Radar -> War Factory #2 -> Battle Lab;
        // 4) Post-Lab economy multipliers (Ore Purifier & Industrial Plant) ->
        //    Airfield -> 3rd War Factory ("六牛三重") / Superweapons (lean 2-3 refineries).
        let econ_power_needed = if bld_counts.tech_centers >= 1
            && gatherers >= 4
            && t3_armor_count >= 2
            && !enemy_near_base
        {
            ore_purifier_opt
                .filter(|_| bld_counts.ore_purifiers == 0)
                .or_else(|| industrial_plant_opt.filter(|_| bld_counts.industrial_plants == 0))
                .and_then(|opt| rules.object(self.interner.resolve(opt.type_id)))
                .is_some_and(|ty| ty.power < 0 && power_headroom < (-ty.power) + 30)
        } else {
            false
        };
        let need_econ_tech = bld_counts.tech_centers >= 1
            && war_factories >= 2
            && heavy_armor_count >= 5
            && !econ_power_needed
            && (!enemy_air_exists || aa_count >= 4)
            && ((bld_counts.ore_purifiers == 0 && ore_purifier_opt.is_some())
                || (bld_counts.industrial_plants == 0 && industrial_plant_opt.is_some()));
        let wf_target = if conyard_count >= 3 && gatherers >= 7 {
            5
        } else if conyard_count >= 2 && gatherers >= 5 {
            4
        } else if bld_counts.tech_centers >= 1 && gatherers >= 5 {
            3
        } else {
            2
        };
        let desired_building = if building_slot_idle {
            let wf_usize = usize::try_from(war_factories.max(0)).unwrap_or(0);
            let ref_usize = usize::try_from(refineries.max(0)).unwrap_or(0);
            if (power_short || bld_counts.power_plants == 0) && power_opt.is_some() {
                power_opt
            } else if let Some(protected_bldg) = economy_building_opt && effective_econ_reserve > 0 {
                Some(protected_bldg)
            } else if refineries == 0 && refinery_opt.is_some() {
                refinery_opt
            } else if bld_counts.barracks == 0 && barracks_opt.is_some() {
                barracks_opt
            } else if war_factories == 0 && war_factory_opt.is_some() {
                war_factory_opt
            } else if power_low_headroom && power_opt.is_some() {
                power_opt
            } else if refineries < 2
                && (heavy_armor_count >= 3 || vehicle_count >= 4 || money >= 3600)
                && refinery_opt.is_some()
            {
                refinery_opt
            } else if bld_counts.radars == 0
                && (heavy_armor_count >= 6
                    || (heavy_armor_count >= 5 && !enemy_near_base)
                    || money >= 3600)
                && (gatherers >= 2 || money >= 3600)
                && radar_opt.is_some()
            {
                radar_opt
            } else if bld_counts.service_depots == 0
                && uses_slave_miners
                && refineries >= 2
                && (vehicle_count >= 3 || bld_counts.radars >= 1)
                && service_depot_opt.is_some()
            {
                // Yuri Grinder refunds 100% cash from mind-controlled enemies.
                service_depot_opt
            } else if need_tech_power && power_opt.is_some() {
                power_opt
            } else if bld_counts.tech_centers == 0
                && gatherers >= 2
                && (heavy_armor_count >= 8
                    || (heavy_armor_count >= 7 && !enemy_near_base)
                    || (heavy_armor_count >= 5 && spendable >= 2000)
                    || spendable >= 2600)
                && tech_opt.is_some()
            {
                // Unlock Battle Lab once economy + core armor line stand so
                // Range-10 Prism/Siege armor (`SREF`/`MGTK`/`APOC`) arrives without starving base defense.
                tech_opt
            } else if refineries < 2
                && (bld_counts.tech_centers >= 1 || tech_opt.is_none() || money >= 4200)
                && (heavy_armor_count >= 3 || vehicle_count >= 4 || money >= 4200)
                && refinery_opt.is_some()
            {
                refinery_opt
            } else if war_factories < 2
                && ((bld_counts.tech_centers >= 1
                    && (t3_armor_count >= 2 || spendable >= 2200))
                    || spendable >= 2800)
                && (heavy_armor_count >= 3 || vehicle_count >= 4 || spendable >= 2200)
                && (!enemy_near_base
                    || (bld_counts.tech_centers >= 1
                        && (heavy_armor_count >= 5 || vehicle_count >= 6)))
                && gatherers >= 2
                && war_factory_placeable_opt.is_some()
            {
                war_factory_placeable_opt
            } else if bld_counts.service_depots == 0
                && bld_counts.tech_centers >= 1
                && war_factories >= 2
                && refineries >= 2
                && (t3_armor_count >= 3 || spendable >= 2200)
                && (heavy_armor_count >= 5 || spendable >= 1400)
                && service_depot_opt.is_some()
            {
                service_depot_opt
            } else if econ_power_needed
                && heavy_armor_count >= 5
                && power_opt.is_some()
            {
                power_opt
            } else if bld_counts.tech_centers >= 1
                && bld_counts.ore_purifiers == 0
                && !econ_power_needed
                && ore_purifier_opt.is_some()
            {
                ore_purifier_opt
            } else if bld_counts.tech_centers >= 1
                && bld_counts.industrial_plants == 0
                && !econ_power_needed
                && industrial_plant_opt.is_some()
            {
                industrial_plant_opt
            } else if refineries < max_refineries
                && (conyard_count >= 2
                    || (uses_slave_miners && refineries < 3 && bld_counts.service_depots >= 1)
                    || (all_live_refs_dry && gatherers < harvester_wanted.max(5)))
                && refinery_opt.is_some()
            {
                refinery_opt
            } else if bld_counts.tech_centers == 0
                && (heavy_armor_count >= 4 || (heavy_armor_count >= 3 && !enemy_near_base))
                && tech_opt.is_some()
            {
                tech_opt
            } else if bld_counts.airfields == 0
                && (bld_counts.tech_centers >= 1 || spendable >= 2600)
                && heavy_armor_count >= 5
                && !enemy_near_base
                && airfield_opt.is_some()
            {
                airfield_opt
            } else if war_factories < wf_target
                && gatherers >= 5 && vehicle_count >= 5 && !enemy_near_base
                && let Some(wf_opt) = war_factory_placeable_opt
                && spendable >= wf_opt.cost + 600
            {
                Some(wf_opt)
            } else if bld_counts.tech_centers >= 1
                && refineries >= 2
                && war_factories >= 2
                && heavy_armor_count >= 6
                && bld_counts.superweapons < 2
                && let Some(sw_opt) = superweapon_opt
                && spendable >= sw_opt.cost
            {
                Some(sw_opt)
            } else if bld_counts.airfields < wf_usize.max(1)
                && let Some(air_opt) = airfield_opt
                && spendable >= air_opt.cost + 1000
            {
                Some(air_opt)
            } else if bld_counts.barracks < (wf_usize + 1).max(2)
                && bld_counts.tech_centers >= 1
                && let Some(bar_opt) = barracks_opt
                && spendable >= 2400
            {
                Some(bar_opt)
            } else if bld_counts.defenses == 0 && defense_opt.is_some_and(|d| d.queue_category == ProductionCategory::Building) {
                defense_opt
            } else {
                eligible_building.filter(|opt| {
                    let Some(ty) = rules.object(self.interner.resolve(opt.type_id)) else {
                        return false;
                    };
                    if !can_place_any_site(ty) {
                        return false;
                    }
                    if ty.power > 0
                        && !power_short
                        && !power_low_headroom
                        && !need_tech_power
                        && !econ_power_needed
                        && power_headroom >= 120
                    {
                        return false;
                    }
                    if is_refinery_building(rules, ty)
                        && (refineries >= max_refineries
                            || (refineries >= 1
                                && bld_counts.tech_centers == 0
                                && tech_opt.is_some()
                                && money < 4200))
                    {
                        return false;
                    }
                    if (ty.unit_repair || ty.grinding)
                        && (bld_counts.service_depots >= 1
                            || (!ty.grinding && bld_counts.tech_centers == 0))
                    {
                        return false;
                    }
                    if ty.weapons_factory
                        && war_factories >= 1
                        && bld_counts.tech_centers == 0
                        && spendable < 3200
                    {
                        return false;
                    }
                    if ty.radar && heavy_armor_count < 6 && spendable < 3600 {
                        return false;
                    }
                    if is_tech_center(rules, ty)
                        && (heavy_armor_count < 7 || enemy_near_base)
                        && spendable < 3600
                    {
                        return false;
                    }
                    if ty.ore_purifier && bld_counts.ore_purifiers >= 1 {
                        return false;
                    }
                    if ty.factory_plant && bld_counts.industrial_plants >= 1 {
                        return false;
                    }
                    if ty.factory_type() == Some(FactoryType::InfantryType)
                        && bld_counts.barracks >= (wf_usize + 2).max(3)
                    {
                        return false;
                    }
                    if is_defense_turret(rules, ty)
                        && bld_counts.defenses >= (6 + ref_usize * 2).min(16)
                    {
                        return false;
                    }
                    true
                })
            }
        } else {
            None
        };
        let saving_for_radar_or_depot = ((bld_counts.radars == 0 && radar_opt.is_some())
            || (uses_slave_miners
                && bld_counts.radars >= 1
                && bld_counts.service_depots == 0
                && service_depot_opt.is_some()))
            && war_factories >= 1
            && refineries >= 1
            && gatherers >= 2
            && (heavy_armor_count >= 6 || (heavy_armor_count >= 5 && !enemy_near_base))
            && spendable >= 350;
        let saving_for_tech = bld_counts.radars >= 1
            && bld_counts.tech_centers == 0
            && war_factories >= 1
            && tech_opt.is_some()
            && !need_tech_power
            && gatherers >= 2
            && (heavy_armor_count >= 7
                || (heavy_armor_count >= 6 && !enemy_near_base && spendable >= 1000)
                || (heavy_armor_count >= 5 && spendable >= 900))
            && spendable >= 400;
        let saving_for_expansion = (need_econ_tech
            || (bld_counts.tech_centers >= 1
                && (t3_armor_count >= 3 || spendable >= 2400)
                && spendable >= 750
                && gatherers >= 2
                && war_factories < wf_target
                && war_factory_placeable_opt.is_some()))
            && (vehicle_count >= 3 || (bld_counts.tech_centers >= 1 && war_factories < 2))
            && (!enemy_near_base
                || (bld_counts.tech_centers >= 1
                    && (heavy_armor_count >= 7 || vehicle_count >= 8)))
            && (spendable >= 750 || money >= 1400);
        let saving_for_second_refinery = refineries == 1
            && war_factories >= 1
            && gatherers >= 3
            && (heavy_armor_count >= 3 || vehicle_count >= 4)
            && !enemy_near_base
            && spendable >= 600
            && desired_building.is_some_and(|opt| {
                rules
                    .object(self.interner.resolve(opt.type_id))
                    .is_some_and(|ty| is_refinery_building(rules, ty))
            });
        let reserve_building = (economy_building_opt.is_some() && effective_econ_reserve > 0)
            || power_short
            || bld_counts.power_plants == 0
            || refineries == 0
            || bld_counts.barracks == 0
            || war_factories == 0
            || power_low_headroom
            || saving_for_second_refinery
            || saving_for_radar_or_depot
            || saving_for_tech
            || saving_for_expansion;
        let mut building_reserve = 0;
        let ready_to_queue = desired_building.filter(|option| {
            let name = self.interner.resolve(option.type_id);
            let priority = economy_budget.is_some_and(|plan| plan.protects_building(rules, name));
            option.cost <= spendable
                && (priority || spendable.saturating_sub(option.cost) >= effective_econ_reserve)
                && building_slot_idle
        });
        let mut building_queued_this_pass = false;
        if let Some(building) = ready_to_queue {
            send(Command::QueueProduction {
                type_id: building.type_id,
            });
            spendable = spendable.saturating_sub(building.cost);
            building_queued_this_pass = true;
        } else if reserve_building
            && let Some(waiting) = desired_building
        {
            building_reserve = waiting.cost;
        }
        let defense_placeable = defense_opt
            .and_then(|def| rules.object(self.interner.resolve(def.type_id)))
            .is_some_and(&can_place_any_site);
        let bunker_opt = choices
            .iter()
            .filter(|option| {
                matches!(
                    option.queue_category,
                    ProductionCategory::Defense | ProductionCategory::Building
                ) && option.enabled
                    && !option.at_build_limit
                    && rules
                        .object(self.interner.resolve(option.type_id))
                        .is_some_and(|ty| ty.bunker && !ty.naval && can_place_any_site(ty))
            })
            .min_by_key(|opt| (opt.cost, opt.type_id));
        if eligible_building.is_none() || ready_to_queue.is_some() {
            self.houses
                .get_mut(&owner)
                .unwrap()
                .ai_production_mut()
                .clear_building_choice();
        }

        // Parallel Defense Tab (`ProductionCategory::Defense`): erect early
        // turrets against rushes once Barracks & Refinery stand, reinforce to 4+
        // post-WarFactory, and keep expanding perimeter defenses with base growth.
        let early_rush_defense = has_conyard
            && !power_short
            && refineries >= 1
            && bld_counts.barracks >= 1
            && (enemy_near_base || (vehicle_count < 3 && spendable >= 3400));
        // Keep static turrets lean (6 normal, up to 8 when enemy air demands
        // extra AA turrets) so mid/late-game credits fund mobile armor waves
        // that actually destroy the enemy base instead of 14 passive turrets.
        let defense_cap = if bld_counts.tech_centers >= 1 {
            if enemy_air_exists { 8 } else { 6 }
        } else if bld_counts.radars >= 1 {
            if enemy_air_exists { 5 } else { 4 }
        } else if war_factories >= 1 {
            3
        } else if early_rush_defense {
            1
        } else {
            0
        };
        let core_ready = has_conyard
            && !power_short
            && refineries >= 1
            && bld_counts.barracks >= 1
            && (war_factories >= 1 || early_rush_defense);
        let mut defense_reserve = 0;
        if core_ready
            && war_factories >= 1
            && heavy_armor_count >= 4
            && bld_counts.tank_bunkers < 2
            && bld_counts.defenses >= 2
            && !enemy_near_base
            && let Some(bunker) = bunker_opt
        {
            let same_building_slot = bunker.queue_category == ProductionCategory::Building;
            let slot_free = if same_building_slot {
                building_slot_idle && !building_queued_this_pass
            } else {
                defense_slot_idle
            };
            let bunker_floor = effective_econ_reserve.max(building_reserve);
            if slot_free
                && bunker.cost <= spendable
                && spendable.saturating_sub(bunker.cost) >= bunker_floor
            {
                send(Command::QueueProduction {
                    type_id: bunker.type_id,
                });
                spendable = spendable.saturating_sub(bunker.cost);
            }
        } else if core_ready
            && bld_counts.defenses < defense_cap
            && defense_placeable
            && let Some(def) = defense_opt
        {
            let same_building_slot = def.queue_category == ProductionCategory::Building;
            let slot_free = if same_building_slot {
                building_slot_idle && !building_queued_this_pass
            } else {
                defense_slot_idle
            };
            let pwr_drain = rules
                .object(self.interner.resolve(def.type_id))
                .map_or(0, |ty| (-ty.power).max(0));
            let pwr_safe = power_headroom >= pwr_drain + 25;
            let urgent_aa_defense = want_aa_defense
                && enemy_air_exists
                && bld_counts.aa_defenses < aa_defense_cap;
            let cash_floor = if urgent_aa_defense || (enemy_near_base && def.cost <= 800) {
                0
            } else if def.cost >= 1000
                && (bld_counts.tech_centers == 0
                    || (t3_armor_count < 1 && !enemy_near_base))
                && bld_counts.defenses >= 2
            {
                // Wait for Battle Lab + first T3 siege unit before spending $1500 on Prism/Tesla towers,
                // unless an enemy raid is already at our gates.
                spendable.saturating_add(1)
            } else if def.cost >= 1200
                && bld_counts.radars >= 1
                && bld_counts.defenses < 4
                && heavy_armor_count >= 3
            {
                0
            } else if def.cost >= 1200 && heavy_armor_count < 3 && !enemy_near_base {
                spendable.saturating_add(1)
            } else if def.cost >= 1000 && bld_counts.defenses >= 2 && heavy_armor_count < 3 && !enemy_near_base {
                spendable.saturating_add(1)
            } else if def.cost >= 1000 && bld_counts.ground_defenses >= 4 {
                700
            } else if def.cost >= 1000 {
                0
            } else if bld_counts.tech_centers >= 1 && war_factories < 2 {
                500
            } else {
                0
            };
            let defense_floor = if urgent_aa_defense
                || (enemy_near_base && def.cost <= 800 && bld_counts.defenses < 4)
                || (bld_counts.ground_defenses < 2 && def.cost <= 600 && bld_counts.barracks >= 1)
            {
                effective_econ_reserve
            } else if bld_counts.tech_centers >= 1
                && t3_armor_count < 3
                && bld_counts.ground_defenses >= 2
                && bld_counts.aa_defenses >= if enemy_air_exists { 2 } else { 1 }
                && !enemy_near_base
            {
                // Keep GAPILL #3/#4 and NASAM #3 from draining $500-$1000 right out
                // from under SREF #2/#3 and MGTK #2.
                effective_econ_reserve.max(1200).max(cash_floor)
            } else if bld_counts.tech_centers >= 1
                && (war_factories >= 2
                    || t3_armor_count >= 1
                    || (enemy_near_base && def.cost >= 1000))
                && bld_counts.ground_defenses < 4
            {
                effective_econ_reserve.max(cash_floor)
            } else {
                effective_econ_reserve.max(building_reserve).max(cash_floor)
            };
            if slot_free && pwr_safe {
                if def.cost <= spendable && spendable.saturating_sub(def.cost) >= defense_floor {
                    send(Command::QueueProduction {
                        type_id: def.type_id,
                    });
                    spendable = spendable.saturating_sub(def.cost);
                } else if urgent_aa_defense
                    || (bld_counts.tech_centers >= 1
                        && (war_factories >= 2 || t3_armor_count >= 2)
                        && bld_counts.ground_defenses < 3
                        && def.cost >= 1000
                        && heavy_armor_count >= 6
                        && spendable >= 700)
                {
                    defense_reserve = def.cost;
                }
            }
        }

        // Also protect replacement harvester cost ($1400) when a refinery has
        // lost its miner so buildings/defenses/infantry never starve economy recovery.
        let urgent_miner_reserve = if war_factories > 0
            && refineries > 0
            && (gatherers < refineries
                || (!enemy_near_base
                    && war_factories >= 2
                    && gatherers < 4
                    && heavy_armor_count >= 5))
        {
            1400
        } else {
            0
        };
        let base_reserve = effective_econ_reserve
            .max(building_reserve)
            .max(defense_reserve)
            .max(urgent_miner_reserve);
        let may_spend_reserved = |budget: i32, cost: i32, reserve: i32, priority: bool| {
            cost <= budget && (priority || budget.saturating_sub(cost) >= reserve)
        };

        let has_mobile_mcv = self.substrate.entities.values().any(|e| {
            e.owner() == owner
                && self.order_actor_admits(e.stable_id())
                && self
                    .entity_object_type(e, rules)
                    .and_then(|ty| ty.deploys_into.as_deref())
                    .and_then(|d| rules.object(d))
                    .is_some_and(|d| d.build_const_eligible())
        });
        let need_replacement_mcv = !has_conyard && war_factories > 0 && !has_mobile_mcv;
        // Continuous multi-base expansion: once the 2nd MCV deploys, grow more
        // refineries & war factories; when rich again, build a 3rd / 4th MCV!
        let has_outer_ore = self.find_best_ore_target(owner, rules, 14, 62).is_some();
        let (mcv_cash_threshold, mcv_infra_ready) = match conyard_count {
            1 => (
                2400,
                bld_counts.service_depots >= 1
                    && bld_counts.tech_centers >= 1
                    && war_factories >= 2
                    && heavy_armor_count >= 5
                    && vehicle_count >= 6
                    && (has_outer_ore || spendable >= 5000),
            ),
            2 => (
                4500,
                war_factories >= 3
                    && refineries >= 3
                    && heavy_armor_count >= 6
                    && (has_outer_ore || spendable >= 6000),
            ),
            3 => (
                6500,
                war_factories >= 4
                    && refineries >= 4
                    && heavy_armor_count >= 8
                    && (has_outer_ore || spendable >= 8000),
            ),
            _ => (i32::MAX, false),
        };
        let expansion_mcv_eligible = !is_campaign_prod
            && has_conyard
            && conyard_count < 4
            && mcv_infra_ready
            && (bld_counts.tech_centers == 0 || t3_armor_count >= 3 || spendable >= 3200)
            && !enemy_near_base
            && !has_mobile_mcv;
        let need_expansion_mcv = expansion_mcv_eligible && spendable >= mcv_cash_threshold;
        let mcv_option_cost = choices
            .iter()
            .filter(|o| {
                o.queue_category == ProductionCategory::Vehicle
                    && o.enabled
                    && !o.at_build_limit
                    && rules
                        .object(self.interner.resolve(o.type_id))
                        .and_then(|ty| ty.deploys_into.as_deref())
                        .and_then(|d| rules.object(d))
                        .is_some_and(|d| d.build_const_eligible())
            })
            .map(|o| o.cost)
            .min()
            .unwrap_or(0);
        let expansion_mcv_reserve =
            if expansion_mcv_eligible && spendable >= (mcv_cash_threshold - 900).max(1500) {
                mcv_option_cost
            } else {
                0
            };
        let replacement_mcv_reserve = if need_replacement_mcv
            && mcv_option_cost > 0
            && (vehicle_count >= 3 || combat_total >= 8 || spendable >= 1200)
        {
            mcv_option_cost
        } else {
            0
        };
        let base_reserve = base_reserve
            .max(expansion_mcv_reserve)
            .max(replacement_mcv_reserve);
        let need_extra_harvester = war_factories > 0
            && refineries > 0
            && gatherers < harvester_wanted
            && grow_income;

        // When a War Factory stands and is ready to produce, reserve up to one
        // desired combat vehicle's cost (or Tier-3 tank when Battle Lab is up) so
        // expensive specialty infantry do not drain tank credits.
        let vehicle_reserve = if war_factories > 0
            && (can_queue(self, ProductionCategory::Vehicle)
                || heavy_armor_count < 8
                || (bld_counts.tech_centers > 0 && t3_armor_count < 3))
        {
            let best_cost = choices
                .iter()
                .filter(|option| {
                    option.queue_category == ProductionCategory::Vehicle
                        && option.enabled
                        && !option.at_build_limit
                })
                .filter_map(|option| {
                    let ty = rules.object(self.interner.resolve(option.type_id))?;
                    delegated_combat_unit_eligible(rules, ty).then_some((
                        strategic_army_score(
                            rules,
                            ty,
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0),
                            aa_count,
                            mobile_aa_count,
                            heavy_armor_count,
                            combat_total,
                            vehicle_count,
                            enemy_air_exists,
                            bld_counts.tech_centers,
                            &pressure,
                        ),
                        option.cost,
                    ))
                })
                .max_by_key(|&(score, cost)| (score, cost))
                .map(|(_, cost)| cost.min(2000))
                .unwrap_or(0);
            if bld_counts.tech_centers > 0 {
                best_cost.max(1200)
            } else {
                best_cost
            }
        } else {
            0
        };

        let basic_infantry_count: usize = owned_type_counts
            .iter()
            .filter(|&(type_id, _)| {
                crate::sim::ai_unit_choice::is_basic_combat_infantry_type(
                    self.interner.resolve(*type_id),
                )
            })
            .map(|(_, &c)| c)
            .sum();

        let engineer_count: usize = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Infantry)
            .filter(|e| {
                e.owner() == owner
                    && self.order_actor_admits(e.stable_id())
                    && self.entity_object_type(e, rules).is_some_and(|ty| ty.engineer)
            })
            .count();
        let occupy_zone_prod = self
            .player_rts
            .as_ref()
            .filter(|c| c.owner == owner)
            .and_then(|c| match c.reserve {
                Some(ReserveMode::Occupy(z)) => self.resolve_rts_target_cell(z),
                _ => None,
            });
        let neutral_tech_count: usize = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter(|e| {
                e.owner() != owner
                    && self.order_actor_admits(e.stable_id())
                    && self.rts_owner_is_neutral_or_passive(e.owner())
                    && self
                        .entity_object_type(e, rules)
                        .is_some_and(|ty| ty.capturable)
                    && (base_center == (0, 0)
                        || squads::cell_distance(
                            base_center,
                            (e.position.rx(), e.position.ry()),
                        ) <= 64
                        || occupy_zone_prod.is_some_and(|z| {
                            squads::cell_distance(z, (e.position.rx(), e.position.ry())) <= 24
                        }))
            })
            .count();
        let need_engineer = !is_campaign_prod
            && bld_counts.barracks >= 1
            && refineries >= 1
            && !enemy_near_base
            && !enemy_air_exists
            && !(bld_counts.tech_centers >= 1 && t3_armor_count < 2)
            && basic_infantry_count >= 4
            && ((neutral_tech_count > 0 && engineer_count < neutral_tech_count.min(2))
                || (war_factories >= 1
                    && heavy_armor_count >= 6
                    && engineer_count == 0
                    && spendable >= base_reserve + 1400));

        // Queue vehicles first once War Factory stands, then run Barracks in
        // parallel for cost-effective basic infantry swarms + bounded support.
        let categories: [(UnitChoiceKind, ProductionCategory); 4] = if war_factories > 0 {
            [
                (UnitChoiceKind::Unit, ProductionCategory::Vehicle),
                (UnitChoiceKind::Infantry, ProductionCategory::Infantry),
                (UnitChoiceKind::Aircraft, ProductionCategory::Aircraft),
                (UnitChoiceKind::NavalUnit, ProductionCategory::Ship),
            ]
        } else {
            [
                (UnitChoiceKind::Infantry, ProductionCategory::Infantry),
                (UnitChoiceKind::Unit, ProductionCategory::Vehicle),
                (UnitChoiceKind::Aircraft, ProductionCategory::Aircraft),
                (UnitChoiceKind::NavalUnit, ProductionCategory::Ship),
            ]
        };

        for (kind, category) in categories {
            if !can_queue(self, category) {
                continue;
            }
            if category == ProductionCategory::Aircraft {
                let has_dockless_aircraft = choices.iter().any(|o| {
                    o.queue_category == ProductionCategory::Aircraft
                        && o.enabled
                        && !o.at_build_limit
                        && rules
                            .object(self.interner.resolve(o.type_id))
                            .is_some_and(|ty| ty.airport_bound == false && delegated_combat_unit_eligible(rules, ty))
                });
                let air_cap = if bld_counts.airfields > 0 {
                    bld_counts.airfields * 4
                } else if has_dockless_aircraft {
                    4
                } else {
                    0
                };
                if air_cap == 0
                    || need_replacement_mcv
                    || saving_for_expansion
                    || aircraft_count >= air_cap
                    || vehicle_count < 6
                    || (bld_counts.tech_centers >= 1 && t3_armor_count < 4)
                    || gatherers < refineries.max(2)
                    || (war_factories < 2 && spendable < base_reserve + 2000)
                    || spendable < base_reserve + 1400
                {
                    continue;
                }
            }
            let detector_cap = if bld_counts.radars >= 1 && !(bld_counts.tech_centers >= 1 && t3_armor_count < 2) {
                2
            } else {
                1
            };
            let need_detector = category == ProductionCategory::Infantry
                && war_factories >= 1
                && !(bld_counts.tech_centers >= 1 && t3_armor_count < 1)
                && choices.iter().any(|o| {
                    o.queue_category == ProductionCategory::Infantry
                        && o.enabled
                        && !o.at_build_limit
                        && owned_type_counts.get(&o.type_id).copied().unwrap_or(0) < detector_cap
                        && rules
                            .object(self.interner.resolve(o.type_id))
                            .is_some_and(|t| t.detect_disguise)
                });
            let inf_cap = if category == ProductionCategory::Infantry {
                if war_factories == 0 {
                    if enemy_near_base || spendable >= 3500 {
                        8
                    } else {
                        6
                    }
                } else if spendable >= base_reserve + 2200 {
                    (vehicle_count + 6).clamp(10, 16)
                } else {
                    (vehicle_count + 4).clamp(6, 12)
                }
            } else {
                usize::MAX
            };
            let need_aa_infantry = category == ProductionCategory::Infantry
                && enemy_air_exists
                && aa_count < 6
                && bld_counts.barracks >= 1
                && choices.iter().any(|o| {
                    o.queue_category == ProductionCategory::Infantry
                        && o.enabled
                        && !o.at_build_limit
                        && owned_type_counts.get(&o.type_id).copied().unwrap_or(0) < 5
                        && rules
                            .object(self.interner.resolve(o.type_id))
                            .is_some_and(|t| {
                                !t.id.eq_ignore_ascii_case("ADOG")
                                    && !t.id.eq_ignore_ascii_case("DOG")
                                    && weapon_capabilities(rules, t).0
                            })
                });
            let combat_inf_count: usize = owned_type_counts
                .iter()
                .filter(|&(type_id, _)| {
                    let id = self.interner.resolve(*type_id);
                    !id.eq_ignore_ascii_case("ADOG") && !id.eq_ignore_ascii_case("DOG")
                })
                .filter(|&(type_id, _)| {
                    rules.object(self.interner.resolve(*type_id)).is_some_and(|t| {
                        matches!(t.category, crate::rules::object_type::ObjectCategory::Infantry)
                    })
                })
                .map(|(_, &c)| c)
                .sum();
            let inf_over_cap = category == ProductionCategory::Infantry && combat_inf_count >= inf_cap;
            if inf_over_cap
                && !need_aa_infantry
                && !need_detector
                && !(enemy_near_base && combat_total < 14)
            {
                continue;
            }
            let urgent_mobile_aa_needed = enemy_air_exists
                && (mobile_aa_count == 0
                    || (bld_counts.aa_defenses < 1 && mobile_aa_count < 2));
            let category_reserve = if category == ProductionCategory::Infantry && war_factories > 0
            {
                if enemy_near_base
                    && combat_total < 12
                    && (bld_counts.tech_centers == 0 || t3_armor_count >= 2 || basic_infantry_count < 4)
                {
                    effective_econ_reserve.min(300)
                } else if heavy_armor_count < 6 {
                    base_reserve.max(vehicle_reserve).max(900)
                } else {
                    base_reserve.max(vehicle_reserve)
                }
            } else {
                base_reserve
            };
            // Once Tech Center is online, wait for the highest-scoring Tier-3
            // tank (e.g. $1200 Prism `SREF` or $1750 `APOC`) instead of settling
            // for cheaper $900-$1000 tanks as cash passes $1000.
            let desired_vehicle_cost = if category == ProductionCategory::Vehicle
                && bld_counts.tech_centers > 0
                && !need_replacement_mcv
                && !need_extra_harvester
            {
                choices
                    .iter()
                    .filter(|option| {
                        option.queue_category == ProductionCategory::Vehicle
                            && option.enabled
                            && !option.at_build_limit
                            && option.cost <= 2000
                    })
                    .filter_map(|option| {
                        let ty = rules.object(self.interner.resolve(option.type_id))?;
                        delegated_combat_unit_eligible(rules, ty).then_some((
                        strategic_army_score(
                            rules,
                            ty,
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0),
                            aa_count,
                            mobile_aa_count,
                            heavy_armor_count,
                            combat_total,
                            vehicle_count,
                            enemy_air_exists,
                            bld_counts.tech_centers,
                            &pressure,
                        ),
                            option.cost,
                        ))
                    })
                    .max_by_key(|&(score, cost)| (score, cost))
                    .map(|(_, cost)| cost)
            } else {
                None
            };
            let veh_desired_floor = if bld_counts.power_plants == 0 || refineries == 0 || power_short {
                category_reserve
            } else {
                0
            };
            if let Some(target_cost) = desired_vehicle_cost
                && target_cost > spendable
                && spendable >= veh_desired_floor + (target_cost / 3).min(450)
                && !urgent_mobile_aa_needed
                && ((heavy_armor_count >= 6 && !enemy_near_base)
                    || (t3_armor_count < 3 && (heavy_armor_count >= 3 || vehicle_count >= 5))
                    || (bld_counts.tech_centers > 0
                        && target_cost >= 1200
                        && spendable >= 800
                        && t3_armor_count < 6))
            {
                continue;
            }
            // Wait briefly for our $700-$900 mainline tank (`MTNK`/`HTNK`/`LTNK`)
            // instead of dumping cash on cheap $500-$600 light AA transports
            // (`HTK`/`FV`) whenever cash crosses $500!
            let wait_for_mainline_tank = category == ProductionCategory::Vehicle
                && !need_replacement_mcv
                && !need_extra_harvester
                && !urgent_mobile_aa_needed
                && heavy_armor_count < 8
                && choices.iter().any(|option| {
                    option.queue_category == ProductionCategory::Vehicle
                        && option.enabled
                        && !option.at_build_limit
                        && option.cost > spendable.saturating_sub(category_reserve)
                        && option.cost <= 1000
                        && spendable.saturating_sub(category_reserve) >= 450
                        && rules
                            .object(self.interner.resolve(option.type_id))
                            .is_some_and(|ty| {
                                delegated_combat_unit_eligible(rules, ty) && ty.strength >= 240
                            })
                });
            if wait_for_mainline_tank {
                continue;
            }
            let wait_for_t3_armor = category == ProductionCategory::Vehicle
                && bld_counts.tech_centers > 0
                && !urgent_mobile_aa_needed
                && spendable >= 650
                && spendable < 1200
                && ((heavy_armor_count >= 6 && !enemy_near_base)
                    || (t3_armor_count < 3 && (heavy_armor_count >= 3 || vehicle_count >= 5)));
            let choice = choices
                .iter()
                .filter(|option| {
                    if option.queue_category != category || !option.enabled || option.at_build_limit
                    {
                        return false;
                    }
                    let name = self.interner.resolve(option.type_id);
                    let Some(ty) = rules.object(name) else {
                        return false;
                    };
                    let count_owned = owned_type_counts.get(&option.type_id).copied().unwrap_or(0);
                    if inf_over_cap
                        && !(enemy_near_base && combat_total < 14)
                        && !((need_aa_infantry
                            && count_owned < 5
                            && !ty.id.eq_ignore_ascii_case("ADOG")
                            && !ty.id.eq_ignore_ascii_case("DOG")
                            && weapon_capabilities(rules, ty).0)
                            || (need_detector && ty.detect_disguise))
                    {
                        return false;
                    }
                    // Enforce strict per-type caps on niche/expensive/non-siege
                    // infantry (SEAL, DESO, SNIPE, CLEG, heroes, etc.) so one
                    // specialty unit never drains the army budget.
                    if let Some(unit_cap) = delegated_unit_cap(rules, ty, infantry_count)
                        && count_owned >= unit_cap
                    {
                        return false;
                    }
                    let is_basic_inf = category == ProductionCategory::Infantry
                        && crate::sim::ai_unit_choice::is_basic_combat_infantry_type(name);
                    // Gate expensive (> $450) tech/hero infantry behind solid
                    // economy & armor backbone so early/mid Barracks focuses on
                    // cost-effective basic infantry swarms. Allow a single
                    // unique BuildLimit=1 faction hero once Tech Center + 4 vehicles stand.
                    if category == ProductionCategory::Infantry && option.cost > 450 {
                        let is_first_unique_hero = ty.build_limit == 1 && count_owned == 0;
                        let grinder_mind_ctrl_ready = is_mind_controller(rules, ty)
                            && bld_counts.grinders >= 1
                            && vehicle_count >= 3
                            && spendable >= base_reserve + option.cost;
                        let tech_hero_ready = (bld_counts.tech_centers >= 1
                            && ((is_first_unique_hero && vehicle_count >= 4 && spendable >= 3500)
                                || (heavy_armor_count >= 7
                                    && basic_infantry_count >= 10
                                    && spendable >= base_reserve + option.cost + 800)))
                            || grinder_mind_ctrl_ready;
                        if !tech_hero_ready && (spendable < 3500 || vehicle_count < 8) {
                            return false;
                        }
                    }
                    let priority =
                        economy_budget.is_some_and(|plan| plan.protects_unit(rules, name));
                    let recover_income = category == ProductionCategory::Vehicle
                        && (miner_reserve > 0 || urgent_miner_reserve > 0)
                        && need_extra_harvester
                        && ty.resource_gatherer;
                    let is_wanted_mcv = category == ProductionCategory::Vehicle
                        && (need_replacement_mcv || need_expansion_mcv)
                        && ty
                            .deploys_into
                            .as_deref()
                            .and_then(|d| rules.object(d))
                            .is_some_and(|d| d.build_const_eligible());
                    // Keep Barracks training cheap basic infantry ($100-$200) in
                    // parallel with War Factory instead of freezing Barracks behind
                    // full building reserves, while NEVER starving missing harvesters
                    // or an idle War Factory waiting to start a tank.
                    let missing_core_miner = war_factories > 0 && refineries > 0 && gatherers < refineries;
                    let wf_idle_needs_tank = war_factories > 0
                        && (can_queue(self, ProductionCategory::Vehicle)
                            || (basic_infantry_count >= 6 && heavy_armor_count < 9)
                            || (basic_infantry_count >= 3 && heavy_armor_count < 6))
                        && (basic_infantry_count >= 6 || heavy_armor_count < 8)
                        && (!enemy_near_base || heavy_armor_count < 6);
                    let core_infra_missing = power_short
                        || bld_counts.power_plants == 0
                        || refineries == 0
                        || missing_core_miner
                        || (war_factories == 0 && !enemy_near_base && spendable < 2400);
                    let aa_veh_needed = enemy_air_exists
                        && mobile_aa_count < 2
                        && (ty.anti_air_value > 0 || weapon_capabilities(rules, ty).0);
                    let aa_bld_floor = if aa_veh_needed { 0 } else { defense_reserve };
                    let mcv_rebuild_floor = if is_wanted_mcv || aa_veh_needed {
                        0
                    } else {
                        replacement_mcv_reserve
                    };
                    let effective_reserve = if category == ProductionCategory::Vehicle {
                        // NEVER drain credits on tanks while 0 Power or 0 Refineries
                        // are waiting to rebuild, nor starve urgent Patriot/Flak AA
                        // when Kirovs/Airships are actively bombing the base.
                        if bld_counts.power_plants == 0 || refineries == 0 || power_short {
                            base_reserve
                        } else if bld_counts.tech_centers >= 1
                            && war_factories < 2
                            && t3_armor_count >= 3
                            && heavy_armor_count >= 8
                            && !enemy_near_base
                            && war_factory_placeable_opt.is_some()
                            && spendable >= 1100
                        {
                            building_reserve
                                .min(1900)
                                .max(urgent_miner_reserve)
                                .max(aa_bld_floor)
                                .max(mcv_rebuild_floor)
                        } else if saving_for_tech
                            && bld_counts.tech_centers == 0
                            && (heavy_armor_count >= 8 || (heavy_armor_count >= 7 && spendable >= 1200))
                        {
                            building_reserve
                                .min(1600)
                                .max(urgent_miner_reserve)
                                .max(aa_bld_floor)
                                .max(mcv_rebuild_floor)
                        } else if heavy_armor_count < 7 || enemy_near_base {
                            urgent_miner_reserve.max(aa_bld_floor).max(mcv_rebuild_floor)
                        } else if (saving_for_radar_or_depot && bld_counts.radars == 0)
                            || (saving_for_tech && bld_counts.tech_centers == 0)
                        {
                            building_reserve
                                .min(1200)
                                .max(urgent_miner_reserve)
                                .max(aa_bld_floor)
                                .max(mcv_rebuild_floor)
                        } else if heavy_armor_count < 8 {
                            urgent_miner_reserve.max(aa_bld_floor).max(mcv_rebuild_floor)
                        } else {
                            base_reserve
                                .min(1000)
                                .max(urgent_miner_reserve)
                                .max(aa_bld_floor)
                                .max(mcv_rebuild_floor)
                        }
                    } else if category == ProductionCategory::Infantry
                        && !is_basic_inf
                        && !core_infra_missing
                        && (ty.anti_air_value > 0 || weapon_capabilities(rules, ty).0)
                        && !ty.id.eq_ignore_ascii_case("ADOG")
                        && !ty.id.eq_ignore_ascii_case("DOG")
                        && option.cost <= 450
                        && count_owned < 5
                        && (enemy_air_exists || t3_armor_count >= 1 || bld_counts.tech_centers >= 1)
                    {
                        let ggi_save_for_t3 = bld_counts.tech_centers >= 1
                            && t3_armor_count < 3
                            && count_owned >= if enemy_air_exists { 3 } else { 1 };
                        let ggi_floor = if ggi_save_for_t3 {
                            vehicle_reserve.max(1200)
                        } else {
                            effective_econ_reserve.min(400)
                        };
                        ggi_floor
                            .max(defense_reserve)
                            .max(mcv_rebuild_floor)
                    } else if is_basic_inf
                        && !core_infra_missing
                        && basic_infantry_count < 16
                    {
                        let need_t3_armor_save = bld_counts.tech_centers >= 1
                            && (t3_armor_count < 3
                                || (heavy_armor_count < 6 && combat_total >= 8)
                                || !enemy_near_base)
                            && basic_infantry_count >= 6;
                        let tech_inf_floor = if need_t3_armor_save {
                            vehicle_reserve.max(1200)
                        } else if saving_for_expansion
                            && bld_counts.tech_centers >= 1
                            && war_factories < 2
                            && t3_armor_count >= 1
                            && heavy_armor_count >= 5
                            && (!enemy_near_base || combat_total >= 10)
                        {
                            building_reserve
                        } else if basic_infantry_count >= 10
                            && ((saving_for_tech
                                && bld_counts.tech_centers == 0
                                && heavy_armor_count >= 7)
                                || (saving_for_radar_or_depot
                                    && bld_counts.radars == 0
                                    && heavy_armor_count >= 6))
                        {
                            building_reserve.min(1800)
                        } else {
                            0
                        };
                        let under_raid_tank_floor =
                            if war_factories > 0 && (basic_infantry_count >= 3 || heavy_armor_count < 6) {
                                vehicle_reserve
                            } else {
                                0
                            };
                        if enemy_near_base
                            && combat_total < 8
                            && defense_reserve == 0
                            && !need_t3_armor_save
                        {
                            if war_factories > 0 && basic_infantry_count >= 2 && heavy_armor_count < 6 {
                                vehicle_reserve
                            } else {
                                0
                            }
                        } else if enemy_near_base && combat_total < 14 {
                            under_raid_tank_floor
                                .max(defense_reserve)
                                .max(mcv_rebuild_floor)
                                .max(tech_inf_floor)
                        } else if wf_idle_needs_tank {
                            vehicle_reserve
                                .max(effective_econ_reserve.min(900))
                                .max(defense_reserve)
                                .max(mcv_rebuild_floor)
                                .max(tech_inf_floor)
                        } else if war_factories == 0 {
                            effective_econ_reserve
                                .min(400)
                                .max(defense_reserve)
                                .max(mcv_rebuild_floor)
                                .max(tech_inf_floor)
                        } else {
                            effective_econ_reserve
                                .min(500)
                                .max(defense_reserve)
                                .max(mcv_rebuild_floor)
                                .max(tech_inf_floor)
                        }
                    } else if missing_core_miner && category == ProductionCategory::Infantry {
                        category_reserve.max(1400).max(mcv_rebuild_floor)
                    } else {
                        category_reserve.max(mcv_rebuild_floor)
                    };
                    may_spend_reserved(
                        spendable,
                        option.cost,
                        effective_reserve,
                        priority
                            || recover_income
                            || is_wanted_mcv
                            || (category == ProductionCategory::Infantry
                                && need_detector
                                && ty.detect_disguise
                                && !core_infra_missing
                                && spendable >= 500),
                    )
                })
                .filter_map(|option| {
                    let name = self.interner.resolve(option.type_id);
                    let ty = rules.object(name)?;
                    if (need_replacement_mcv || need_expansion_mcv)
                        && ty.deploys_into.as_deref().and_then(|d| rules.object(d)).is_some_and(|d| d.build_const_eligible())
                    {
                        return Some((0_i32, -2_i32, -option.cost, option.cost, option.type_id));
                    }
                    if wait_for_t3_armor
                        && ty.tech_level < 6
                        && !ty.resource_gatherer
                        && !(enemy_air_exists
                            && mobile_aa_count < 4
                            && (ty.anti_air_value > 0 || weapon_capabilities(rules, ty).0))
                    {
                        return None;
                    }
                    if need_extra_harvester && ty.resource_gatherer {
                        Some((0_i32, -1_i32, -option.cost, option.cost, option.type_id))
                    } else if category == ProductionCategory::Infantry && need_engineer && ty.engineer {
                        Some((0_i32, -1_i32, -option.cost, option.cost, option.type_id))
                    } else if category == ProductionCategory::Infantry
                        && ty.detect_disguise
                        && war_factories >= 1
                        && owned_type_counts.get(&option.type_id).copied().unwrap_or(0) < detector_cap
                    {
                        Some((0_i32, 0_i32, option.cost, option.cost, option.type_id))
                    } else if delegated_combat_unit_eligible(rules, ty) {
                        if category == ProductionCategory::Vehicle
                            && (!enemy_air_exists
                                || mobile_aa_count
                                    >= if bld_counts.aa_defenses >= 2 {
                                        1
                                    } else if bld_counts.aa_defenses >= 1
                                        && bld_counts.tech_centers >= 1
                                        && t3_armor_count < 2
                                    {
                                        1
                                    } else {
                                        2
                                    })
                            && (ty.anti_air_value > 0 || weapon_capabilities(rules, ty).0)
                            && ty.passengers > 0
                            && ty.cost <= 650
                            && choices.iter().any(|o| {
                                o.queue_category == ProductionCategory::Vehicle
                                    && o.enabled
                                    && !o.at_build_limit
                                    && o.cost >= 700
                                    && rules
                                        .object(self.interner.resolve(o.type_id))
                                        .is_some_and(|t| delegated_combat_unit_eligible(rules, t) && t.strength >= 240)
                            })
                        {
                            return None;
                        }
                        let count_owned =
                            owned_type_counts.get(&option.type_id).copied().unwrap_or(0);
                        let score = strategic_army_score(
                            rules,
                            ty,
                            count_owned,
                            aa_count,
                            mobile_aa_count,
                            heavy_armor_count,
                            combat_total,
                            vehicle_count,
                            enemy_air_exists,
                            bld_counts.tech_centers,
                            &pressure,
                        );
                        let score = score + if ty.occupier && count_owned < 2 { 400 } else { 0 };
                        Some((1_i32, -score, option.cost, option.cost, option.type_id))
                    } else {
                        None
                    }
                })
                .min_by_key(|&(tier, neg_score, neg_cost, _, id)| (tier, neg_score, neg_cost, id));
            if let Some((_, _, _, cost, type_id)) = choice {
                send(Command::QueueProduction { type_id });
                spendable = spendable.saturating_sub(cost);
                self.houses
                    .get_mut(&owner)
                    .unwrap()
                    .ai_unit_choices_mut()
                    .clear(kind);
            }
        }
    }

    /// Test hook: run one delegated production pass and collect its commands.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn delegated_production_for_test(
        &mut self,
        owner: InternedId,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        mut effects: FrameEffects<'_>,
    ) -> Vec<Command> {
        let mut generated = Vec::new();
        let mut stalls = [0_u8; 2];
        let mut exp_mcv_seen = None;
        self.delegated_production(
            owner,
            rules,
            registry,
            &mut effects,
            false,
            &mut stalls,
            &mut exp_mcv_seen,
            |command| generated.push(command),
        );
        generated
    }

    /// Economy handoff for the delegated production pass. The director's
    /// rate-limited tick runs inside `choose_building` (called just above);
    /// this seam reads the reservation that tick set so the queueing below
    /// cannot spend the credits a replacement harvester, refinery, war factory
    /// or expansion MCV is waiting for. `None` means production may spend.
    fn delegated_economy_expansion(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> Option<BudgetPlan> {
        expansion::reserved_economy_budget(self, rules, owner)
    }

    pub(crate) fn rts_economy_support_points(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> Vec<RtsEconomySupportPoint> {
        let base_anchor = self.rts_defense_anchor(owner, &[]);
        let mut points = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner || !self.order_actor_admits(id) {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            let (rx, ry) = (actor.position.rx(), actor.position.ry());
            if ty.refinery {
                points.push(RtsEconomySupportPoint {
                    entity_id: id,
                    rx,
                    ry,
                    refinery: true,
                    needs_escort: false,
                });
            }
            if actor.is_harvester() {
                let idle = actor.mission.effective().known().is_some_and(|mission| {
                    matches!(mission, MissionType::Guard | MissionType::AreaGuard)
                }) || actor.miner_state() == Some(MinerState::WaitNoOre);
                let damaged = actor.health.current() < ty.strength;
                let exposed_outer = base_anchor != (0, 0)
                    && squads::cell_distance(base_anchor, (rx, ry)) >= 10;
                points.push(RtsEconomySupportPoint {
                    entity_id: id,
                    rx,
                    ry,
                    refinery: false,
                    needs_escort: idle || damaged || exposed_outer,
                });
            }
        }
        // A blocked mining line is an escort objective, not a reason to send
        // another harvester: post patrols on the ore cell so they clear the
        // route and cover the gatherers working it. The zero entity id marks
        // this as a place rather than an owned miner/refinery.
        if let Some((rx, ry)) = expansion::route_blocked_ore_cell(self, rules, owner) {
            points.push(RtsEconomySupportPoint {
                entity_id: 0,
                rx,
                ry,
                refinery: false,
                needs_escort: true,
            });
        }
        points.sort_by_key(|point| (!point.needs_escort, point.entity_id));
        points
    }

    fn delegated_combat(
        &self,
        rts: &mut PlayerRts,
        rules: &RuleSet,
        mut send: impl FnMut(Command),
    ) {
        let is_campaign = self.is_campaign_mode();
        // Named PrecisionStrike target handling: while it lives, remember the
        // last live cell; when it dies or leaves, hand the strike off to that
        // cell so the squad clears the area instead of sprinting home.
        if let Some(AttackMode::Precision(RtsTarget::Entity(id))) = rts.attack {
            if self.rts_directive_target_is_valid(
                rts.owner,
                RtsDirective::PrecisionStrike(RtsTarget::Entity(id)),
            ) {
                if let Some(cell) = self.resolve_rts_target_cell(RtsTarget::Entity(id)) {
                    rts.precision_last_known = Some(cell);
                }
            } else if let Some((rx, ry)) = rts.precision_last_known {
                let cell = RtsTarget::Cell { rx, ry };
                if self.rts_directive_target_is_valid(
                    rts.owner,
                    RtsDirective::PrecisionStrike(cell),
                ) {
                    rts.attack = Some(AttackMode::Precision(cell));
                    if matches!(
                        rts.directive,
                        Some(RtsDirective::PrecisionStrike(RtsTarget::Entity(_)))
                    ) {
                        rts.directive = Some(RtsDirective::PrecisionStrike(cell));
                    }
                } else {
                    Self::fallback_rts_to_safe(rts, is_campaign);
                }
            } else {
                Self::fallback_rts_to_safe(rts, is_campaign);
            }
        }
        if let Some(AttackMode::Precision(cell @ RtsTarget::Cell { .. })) = rts.attack
            && !self.rts_directive_target_is_valid(rts.owner, RtsDirective::PrecisionStrike(cell))
        {
            Self::fallback_rts_to_safe(rts, is_campaign);
        }
        match rts.reserve {
            Some(ReserveMode::Occupy(target))
                if !self.rts_directive_target_is_valid(rts.owner, RtsDirective::Occupy(target)) =>
            {
                Self::fallback_rts_to_safe(rts, is_campaign);
            }
            Some(ReserveMode::RallyForce(opt_id))
                if !self
                    .rts_directive_target_is_valid(rts.owner, RtsDirective::RallyForce(opt_id)) =>
            {
                Self::fallback_rts_to_safe(rts, is_campaign);
            }
            _ => {}
        }

        let mut units = self.rts_combat_units(rts.owner, rules);
        if rts.tactical_only || is_campaign {
            // Engineers, Spies, Thieves, and script-assigned team members are
            // mission support; never draft them under Campaign delegation or
            // quick orders even if full base delegation is toggled on.
            units.retain(|u| {
                self.team_script_vm.team_for_member(u.id).is_none()
                    && self.substrate.entities.get(u.id)
                        .and_then(|actor| self.entity_object_type(actor, rules))
                        .is_some_and(|ty| !ty.engineer && !ty.agent && !ty.thief)
            });
        }
        let by_id: BTreeMap<u64, UnitFacts> = units.iter().map(|unit| (unit.id, *unit)).collect();
        rts.ordered.retain(|id, order| {
            if !self.order_actor_admits(*id) || self.directly_piloted(*id) {
                return false;
            }
            // Release tanks/units back into active combat as soon as depot
            // repair, bunker entry, or grinder runs complete or stall!
            match order.task {
                IssuedTask::RepairUnit => self.substrate.entities.get(*id).is_some_and(|actor| {
                    let max_hp = self
                        .entity_object_type(actor, rules)
                        .map_or(300, |ty| ty.strength.max(1));
                    let still_damaged = actor.health.current() * 100 < max_hp * 85;
                    let actively_repairing = actor.mission.effective().known()
                        == Some(MissionType::Repair)
                        || actor.navigation.nav_com().is_some();
                    still_damaged && actively_repairing
                }),
                IssuedTask::EnterBunker | IssuedTask::Grind => {
                    self.substrate.entities.get(*id).is_some_and(|actor| {
                        actor.mission.effective().known() == Some(MissionType::Enter)
                            || actor.navigation.nav_com().is_some()
                    })
                }
                IssuedTask::RetreatHarvester => self.substrate.entities.get(*id).is_some_and(|actor| {
                    actor.navigation.nav_com().is_some()
                        && !matches!(
                            actor.mission.effective().known(),
                            Some(MissionType::Harvest | MissionType::Return | MissionType::Enter)
                        )
                }),
                _ => true,
            }
        });
        let network = self.network_crew_active();
        rts.manual_claims.retain(|id| {
            self.order_actor_admits(*id) && !self.directly_piloted(*id)
                && (!network || self.substrate.entities.get(*id).is_some_and(|unit|
                    unit.owner() == rts.owner && (unit.navigation.nav_com().is_some()
                        || unit.attack_target.target().is_some()
                        || unit.seldom.mega_mission.is_attack_move())))
        });

        let pending_mcv = self.pending_deploy_mcv_site(rts.owner, rules).or_else(|| {
            // Also evacuate friendly blockers under a stationary expansion MCV
            // waiting to unfold its 2nd Construction Yard!
            self.find_mobile_mcv_site(rts.owner, rules, true)
                .filter(|&(mcv_id, ..)| {
                    self.substrate
                        .entities
                        .get(mcv_id)
                        .and_then(|a| a.navigation.nav_com())
                        .is_none()
                })
        });
        let mut evacuate = Vec::new();
        let mut evacuating_ids = std::collections::BTreeSet::new();
        if let Some((mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, _)) = pending_mcv {
            let rect = (ox, oy, w, h);
            let mut evac_candidates: Vec<(u64, u16, u16)> = self
                .substrate
                .entities
                .values()
                .filter_map(|actor| {
                    let id = actor.stable_id();
                    if id == mcv_id
                        || actor.owner() != rts.owner
                        || self.directly_piloted(id)
                        || !self.order_actor_admits(id)
                        || !matches!(
                            actor.category(),
                            EntityCategory::Unit | EntityCategory::Infantry
                        )
                    {
                        return None;
                    }
                    let pos = (actor.position.rx(), actor.position.ry());
                    cell_in_mcv_exclusion(pos, rect).then_some((id, pos.0, pos.1))
                })
                .collect();
            evac_candidates.sort_by_key(|&(id, _, _)| id);
            for (unit_id, urx, ury) in evac_candidates {
                evacuating_ids.insert(unit_id);
                let already_evacuating = matches!(
                    rts.ordered.get(&unit_id),
                    Some(IssuedOrder {
                        task: IssuedTask::Evacuate,
                        post: Some(post),
                        ..
                    }) if !cell_in_mcv_exclusion(*post, rect)
                );
                if already_evacuating {
                    continue;
                }
                if let Some((tx, ty)) = self.mcv_evacuation_cell((urx, ury), (mcv_rx, mcv_ry), rect)
                {
                    evacuate.push(PlannedOrder {
                        unit: unit_id,
                        task: IssuedTask::Evacuate,
                        objective: None,
                        post: Some((tx, ty)),
                        command: Command::Move {
                            entity_id: unit_id,
                            target_rx: tx,
                            target_ry: ty,
                        },
                    });
                }
            }
        }

        // Default autonomous mode (before any explicit order): Skirmish hunts
        // with the mobile half and defends home/mining lines; Campaign defends
        // nearby assets without dragging starting units across mission triggers.
        let is_campaign = self.is_campaign_mode();
        let auto_hunt = rts.directive.is_none() && rts.attack.is_none() && rts.reserve.is_none();
        if auto_hunt {
            if is_campaign {
                rts.attack = None;
                rts.defend = true;
                rts.reserve = None;
            } else {
                rts.attack = Some(AttackMode::Hunt {
                    launched: false,
                    target: None,
                });
                rts.defend = true;
            }
        }
        let has_live_base_or_mcv = self.substrate.entities.values().any(|e| {
            e.owner() == rts.owner
                && self.order_actor_admits(e.stable_id())
                && (e.category() == EntityCategory::Structure
                    || e.is_harvester()
                    || self
                        .entity_object_type(e, rules)
                        .and_then(|ty| ty.deploys_into.as_deref())
                        .and_then(|d| rules.object(d))
                        .is_some_and(|d| d.build_const_eligible()))
        });
        let has_attack = rts.attack.is_some();
        let reserve = rts.reserve;
        let rally_all_forces = matches!(reserve, Some(ReserveMode::RallyForce(_)))
            && (is_campaign || !has_live_base_or_mcv);
        let mobile = if rally_all_forces {
            MobileMode::ReserveAll
        } else {
            match (has_attack, reserve.is_some()) {
                (true, true) => MobileMode::Split {
                    reserve_cap: squads::RALLY_SQUAD_MAX,
                },
                (true, false) => MobileMode::AttackOnly,
                (false, true) => MobileMode::ReserveOnly,
                (false, false) => MobileMode::Idle,
            }
        };

        let active_defense = matches!(reserve, Some(ReserveMode::ActiveDefense));
        let defense_zone = match reserve {
            Some(ReserveMode::Occupy(target)) => self.resolve_rts_target_cell(target),
            _ => None,
        };
        let rally_focus = match reserve {
            Some(ReserveMode::RallyForce(leader)) => leader
                .or(self.fps_controlled_entity)
                .and_then(|id| self.substrate.entities.get(id))
                .map(|actor| (actor.position.rx(), actor.position.ry())),
            _ => None,
        };
        let geometry = self.rts_squad_geometry(rts.owner, rules, &units, defense_zone);
        let has_home_assets = self.substrate.entities.values().any(|e| {
            e.owner() == rts.owner
                && self.order_actor_admits(e.stable_id())
                && (e.category() == EntityCategory::Structure || e.is_harvester())
        }) || self
            .houses
            .get(&rts.owner)
            .and_then(|h| h.base_center())
            .is_some_and(|bc| {
                units
                    .iter()
                    .any(|u| squads::cell_distance((u.rx, u.ry), bc) <= 18)
            });
        rts.squads = if !has_home_assets && mobile == MobileMode::AttackOnly && units.len() > 1 {
            // Pure field army with no base structures/harvesters: fight as one
            // unified strike force instead of splitting 40% to guard empty grass.
            units
                .iter()
                .map(|unit| {
                    (
                        unit.id,
                        SquadAssignment {
                            role: SquadRole::Attack,
                            post: None,
                        },
                    )
                })
                .collect()
        } else {
            squads::assign_squads(
                &units,
                geometry.anchor,
                &geometry.defensive,
                &geometry.patrol,
                mobile,
                rally_focus,
            )
        };
        let (threat_radius, zone_radius) = if active_defense {
            (ACTIVE_DEFENSE_RADIUS, ACTIVE_DEFENSE_RADIUS)
        } else {
            (DEFEND_RADIUS, AREA_DEFENSE_ENGAGE_RADIUS)
        };
        let threats =
            self.rts_threats(rts.owner, rules, &geometry, defense_zone, threat_radius, zone_radius);
        let attack_launched_now = matches!(
            rts.attack,
            Some(AttackMode::Hunt { launched: true, .. } | AttackMode::Planned { launched: true, .. })
        );
        rts.defenders.retain(|defender, threat| {
            let candidate = threats.iter().find(|c| c.id == *threat);
            let within_leash = candidate.is_some_and(|c| {
                if geometry.anchor == (0, 0) {
                    return true;
                }
                let is_attack_vehicle = rts
                    .squads
                    .get(defender)
                    .is_some_and(|a| a.role == SquadRole::Attack)
                    && self
                        .substrate
                        .entities
                        .get(*defender)
                        .is_some_and(|e| e.category() == EntityCategory::Unit);
                let max_d = match rts.squads.get(defender).map(|a| a.role) {
                    Some(SquadRole::Patrol) => DEFEND_RADIUS + 14,
                    Some(SquadRole::Attack)
                        if !attack_launched_now
                            && is_attack_vehicle
                            && !c.airborne
                            && !c.infiltrator =>
                    {
                        12
                    }
                    _ => DEFEND_RADIUS + 6,
                };
                squads::cell_distance(geometry.anchor, (c.rx, c.ry)) <= max_d
            });
            let urgent = candidate.map(|c| c.priority == 0);
            by_id.contains_key(defender)
                && within_leash
                && urgent.is_some_and(|is_urgent| {
                    is_urgent
                        || rts
                            .squads
                            .get(defender)
                            .is_some_and(|assignment| assignment.role != SquadRole::Attack)
                })
        });

        let non_evac_units: Vec<UnitFacts> = units
            .iter()
            .copied()
            .filter(|unit| {
                !evacuating_ids.contains(&unit.id) && !rts.manual_claims.contains(&unit.id)
            })
            .collect();
        // Yuri Grinder cash-harvesting loop: send mind-controlled enemy units
        // (captured by Psychic Towers, Yuri Clones, Masterminds, Yuri Prime)
        // straight into our Grinder (`YAGRND`) for 100% cash refunds and to
        // immediately free capture slots for the next enemy wave!
        let harvester_safety_orders = self.plan_harvester_safety(rts, rules);
        let (magnetron_orders, busy_magnetrons) = if rts.tier.use_advanced_micro() {
            self.plan_magnetron_micro(rts, rules, &non_evac_units)
        } else {
            (Vec::new(), BTreeSet::new())
        };
        let engineer_orders =
            if (!is_campaign || defense_zone.is_some()) && rts.tier.use_support_tactics() {
                self.plan_engineer_captures(rts, rules, defense_zone, is_campaign)
            } else {
                Vec::new()
            };
        let bunker_orders = if rts.tier.use_support_tactics() {
            self.plan_tank_bunker_garrison(rts, rules, &non_evac_units)
        } else {
            Vec::new()
        };
        let grind_orders = self.plan_yuri_grinder_harvest(rts, rules);
        let repair_orders = self.plan_depot_vehicle_repair(rts, rules, &non_evac_units);
        let non_evac_units: Vec<_> = non_evac_units
            .into_iter()
            .filter(|u| {
                !busy_magnetrons.contains(&u.id)
                    && !magnetron_orders.iter().any(|o| o.unit == u.id)
                    && !engineer_orders.iter().any(|o| o.unit == u.id)
                    && !bunker_orders.iter().any(|o| o.unit == u.id)
                    && !grind_orders.iter().any(|o| o.unit == u.id)
                    && !repair_orders.iter().any(|o| o.unit == u.id)
                    && !rts.ordered.get(&u.id).is_some_and(|o| {
                        matches!(
                            o.task,
                            IssuedTask::Grind | IssuedTask::RepairUnit | IssuedTask::EnterBunker
                        )
                    })
            })
            .collect();
        let garrison = self.rts_garrison_orders(rts, rules, &non_evac_units, geometry.anchor, defense_zone);
        let non_evac_units: Vec<_> = non_evac_units.into_iter()
            .filter(|u| !garrison.iter().any(|order| order.unit == u.id))
            .collect();
        let mut defend = Vec::new();
        let mut guard = Vec::new();
        let mut attack_orders = Vec::new();
        let mut reserve_orders = Vec::new();
        let mut deploy_orders = Vec::new();
        if rally_all_forces {
            rts.defenders.clear();
        } else {
            self.plan_defense(rts, rules, &non_evac_units, &threats, &mut defend);
            self.plan_guard(rts, rules, &non_evac_units, &threats, &mut guard);
        }
        self.plan_attack(rts, rules, &non_evac_units, &mut attack_orders);
        // An interceptor skips staging. Once the wave commits, the advance
        // itself engages nearby enemies, so drop the conflicting intercept.
        if let Some(AttackMode::Hunt { launched, .. }) = rts.attack {
            if launched {
                // Keep home-side reinforcements (`Guard`/waiting behind the main wave)
                // clearing urgent threats at home instead of driving past APOCs/Kirovs!
                let home_stage_defenders: BTreeSet<u64> = defend
                    .iter()
                    .filter(|order| {
                        attack_orders
                            .iter()
                            .any(|ao| ao.unit == order.unit && ao.task == IssuedTask::Attack && ao.objective.is_none())
                    })
                    .map(|order| order.unit)
                    .collect();
                attack_orders.retain(|order| !home_stage_defenders.contains(&order.unit));
                let advancing: BTreeSet<_> = attack_orders.iter().map(|order| order.unit).collect();
                defend.retain(|order| !advancing.contains(&order.unit));
                rts.defenders.retain(|unit, _| !advancing.contains(unit));
            } else {
                attack_orders.retain(|order| !rts.defenders.contains_key(&order.unit));
            }
        }
        if let Some(reserve_mode) = reserve {
            self.plan_reserve(
                rts,
                rules,
                &non_evac_units,
                &geometry,
                reserve_mode,
                &mut reserve_orders,
            );
        }
        self.plan_gi_deploy(
            rts,
            &non_evac_units,
            &threats,
            &[&defend, &guard, &attack_orders, &reserve_orders],
            &mut deploy_orders,
        );

        if !rts.tactical_only && !is_campaign && rts.tier.use_support_tactics() {
            self.delegated_fire_superweapons(rts.owner, rules, &units, &mut send);
        }

        let mut queues = [
            evacuate,
            magnetron_orders,
            harvester_safety_orders,
            engineer_orders,
            bunker_orders,
            grind_orders,
            repair_orders,
            garrison,
            defend,
            guard,
            attack_orders,
            reserve_orders,
            deploy_orders,
        ];
        let mut emitted = 0;
        'pass: loop {
            let mut progressed = false;
            for queue in &mut queues {
                let Some(unit) = queue.first().map(|order| order.unit) else {
                    continue;
                };
                let facts = by_id.get(&unit);
                // Only the combat roster can receive campaign quick orders.
                // Keep mission engineers, miners, scripted teams and support
                // operations under player/scenario control.
                if rts.tactical_only
                    && (facts.is_none()
                        || matches!(
                            queue[0].task,
                            IssuedTask::Evacuate
                                | IssuedTask::CaptureEngineer
                                | IssuedTask::RetreatHarvester
                                | IssuedTask::Grind
                        ))
                {
                    queue.remove(0);
                    progressed = true;
                    continue;
                }
                if let Some(facts) = facts
                    && !matches!(queue[0].task, IssuedTask::Evacuate)
                    && !self.rts_may_retask(rts, facts)
                {
                    queue.remove(0);
                    progressed = true;
                    continue;
                }
                let order = queue.remove(0);
                // The FPS unit is excluded from all delegated planning; this is
                // the final guard against any future planner regression.
                debug_assert_ne!(self.fps_controlled_entity, Some(order.unit));
                send(order.command);
                rts.ordered.insert(
                    order.unit,
                    IssuedOrder {
                        task: order.task,
                        objective: order.objective,
                        post: order.post,
                    },
                );
                emitted += 1;
                progressed = true;
                if emitted == rts.tier.orders_per_pass() {
                    break 'pass;
                }
            }
            if !progressed {
                break;
            }
        }
    }

    // Stock co-op missions use the LAN/WOL transport. The scenario
    // rule owner decides whether the map is a campaign in every topology.
    pub(crate) fn is_campaign_mode(&self) -> bool {
        self.session.uses_campaign_world()
    }

    /// True when destroying/attacking `id` in a Campaign mission is wired to a
    /// trigger chain carrying `ACTION_ANNOUNCE_LOSE` (68). Walks direct linked
    /// definitions plus up to 8 `enable_trigger` hops with a cycle guard.
    fn campaign_protected_entity(&self, id: u64) -> bool {
        const ACTION_ANNOUNCE_LOSE: i32 = 68;
        const MAX_DEPTH: usize = 8;

        let mut stack: Vec<(usize, crate::sim::trigger_runtime::TriggerDefinitionView)> = self
            .trigger_runtime
            .object_tag_definition_views(id)
            .into_iter()
            .map(|view| (0, view))
            .collect();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        while let Some((depth, view)) = stack.pop() {
            for action in &view.actions {
                if action.kind == ACTION_ANNOUNCE_LOSE {
                    return true;
                }
                if depth < MAX_DEPTH
                    && let Some(next_id) = action.enable_trigger.as_deref()
                    && visited.insert(next_id.to_owned())
                    && let Some(next_view) = self.trigger_runtime.trigger_definition_view(next_id)
                {
                    stack.push((depth + 1, next_view));
                }
            }
        }
        false
    }

    /// Drop a finished/invalid explicit task: Skirmish resumes autonomous Hunt;
    /// Campaign stays strictly defensive (or clears quick orders back to manual)
    /// so completing one strike never drags the army across mission triggers.
    fn fallback_rts_to_safe(rts: &mut PlayerRts, is_campaign: bool) {
        if !is_campaign {
            Self::fallback_rts_to_normal(rts);
            return;
        }
        rts.attack = None;
        rts.precision_last_known = None;
        rts.defenders.clear();
        rts.ordered.clear();
        if rts.tactical_only {
            rts.defend = false;
            rts.reserve = None;
            rts.directive = None;
        } else {
            rts.defend = true;
            rts.reserve = Some(ReserveMode::ActiveDefense);
            rts.directive = Some(RtsDirective::ActiveDefense);
        }
    }

    /// Drop a finished/invalid explicit task and resume Normal autonomous play.
    fn fallback_rts_to_normal(rts: &mut PlayerRts) {
        rts.attack = Some(AttackMode::Hunt {
            launched: false,
            target: None,
        });
        rts.reserve = None;
        rts.defend = true;
        rts.precision_last_known = None;
        rts.directive = Some(RtsDirective::Normal);
        rts.defenders.clear();
        rts.ordered.clear();
    }

    fn rts_may_retask(&self, rts: &PlayerRts, facts: &UnitFacts) -> bool {
        !rts.manual_claims.contains(&facts.id)
            && (rts.explicit || rts.ordered.contains_key(&facts.id) || facts.idle_guard)
    }

    fn rts_combat_units(&self, owner: InternedId, rules: &RuleSet) -> Vec<UnitFacts> {
        let mut units = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner
                || self.directly_piloted(id)
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                )
                || !self.order_actor_admits(id)
                || matches!(
                    actor.mission.effective().known(),
                    Some(MissionType::Capture | MissionType::Eaten | MissionType::Repair)
                )
                || actor.miner.is_some()
                || actor.is_harvester()
            {
                continue;
            }
            let Some(ty) = self
                .entity_object_type(actor, rules)
                .filter(|ty| combat_type(ty))
            else {
                continue;
            };
            if ty.resource_gatherer {
                continue;
            }
            let (anti_air, ground, damage) = weapon_capabilities(rules, ty);
            let deployer = actor.category() == EntityCategory::Infantry
                // Area effects are not a guard stance. Keep deployment under player control.
                && !ty.id.eq_ignore_ascii_case("DESO")
                && !ty.weapon_at(1).and_then(|id| rules.weapon(id)).is_some_and(|w| w.area_fire)
                && ty.deployer
                && ty.deploy_fire
                && ty.undeploy_delay <= -1;
            let deployed = actor.is_fully_deployed() || actor.infantry_deploy_doing();
            let idle_guard = matches!(
                actor.mission.effective().known(),
                Some(MissionType::Guard | MissionType::AreaGuard)
            ) && actor.navigation.nav_com().is_none()
                && actor.attack_target.target().is_none()
                && !actor.seldom.mega_mission.is_attack_move();
            units.push(UnitFacts {
                id,
                rx: actor.position.rx(),
                ry: actor.position.ry(),
                anti_air,
                ground,
                can_attack_move: ty.can_attack_move(),
                damage,
                health: actor.health.current(),
                idle_guard,
                deployer,
                deployed,
            });
        }
        units.sort_by_key(|unit| unit.id);
        units
    }

    fn rts_squad_geometry(
        &self,
        owner: InternedId,
        rules: &RuleSet,
        units: &[UnitFacts],
        defense_zone: Option<(u16, u16)>,
    ) -> SquadGeometry {
        let anchor = self.rts_defense_anchor(owner, units);
        let mut defensive = Vec::new();
        let mut patrol = Vec::new();
        let push_unique = |points: &mut Vec<(u16, u16)>, point: (u16, u16)| {
            if !points.contains(&point) {
                points.push(point);
            }
        };
        // Keep base home anchor intact while giving any player-designated
        // area-defense zone a realistic perimeter patrol ring around it.
        if let Some(zone) = defense_zone {
            push_unique(&mut defensive, zone);
            push_unique(&mut patrol, zone);
            for (dx, dy) in [
                (5_i16, 0),
                (-5, 0),
                (0, 5),
                (0, -5),
                (4, 4),
                (-4, 4),
                (4, -4),
                (-4, -4),
            ] {
                let px = (zone.0 as i16).saturating_add(dx);
                let py = (zone.1 as i16).saturating_add(dy);
                if px >= 0 && py >= 0 && self.map_cell_in_bounds((px, py)) {
                    push_unique(&mut patrol, (px as u16, py as u16));
                }
            }
        }
        push_unique(&mut defensive, anchor);

        // Exposed outer harvesters and escort-needing mining lines MUST come
        // at the front of `patrol` (before static base buildings), because
        // `SquadRole::Patrol` assigns `patrol[rank % patrol.len()]` in order.
        let support = self.rts_economy_support_points(owner, rules);
        let miner_escorts: Vec<RtsEconomySupportPoint> = support
            .iter()
            .copied()
            .filter(|point| {
                !point.refinery
                    && (point.needs_escort
                        || squads::cell_distance(anchor, (point.rx, point.ry)) >= 8)
                    && squads::cell_distance(anchor, (point.rx, point.ry)) <= DEFEND_RADIUS + 64
            })
            .collect();
        let mut miner_escorts = miner_escorts;
        miner_escorts.sort_by_key(|point| {
            (
                !point.needs_escort,
                point.entity_id != 0,
                std::cmp::Reverse(squads::cell_distance(anchor, (point.rx, point.ry))),
                point.entity_id,
            )
        });
        let mut escort_clusters: Vec<(u16, u16)> = Vec::new();
        for point in &miner_escorts {
            let pt = (point.rx, point.ry);
            push_unique(&mut defensive, pt);
            if escort_clusters.len() < 3
                && escort_clusters
                    .iter()
                    .all(|&existing| squads::cell_distance(existing, pt) > 5)
            {
                escort_clusters.push(pt);
                push_unique(&mut patrol, pt);
            }
        }
        // Include remaining active miners in `defensive` so `rts_threats`
        // responds immediately whenever raiders attack any harvester.
        for point in support
            .iter()
            .filter(|point| squads::cell_distance(anchor, (point.rx, point.ry)) <= DEFEND_RADIUS + 64)
        {
            push_unique(&mut defensive, (point.rx, point.ry));
        }

        for building in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            if building.owner() == owner && self.order_actor_admits(building.stable_id()) {
                let point = (building.position.rx(), building.position.ry());
                push_unique(&mut defensive, point);
                if escort_clusters.is_empty() {
                    push_unique(&mut patrol, point);
                }
            }
        }
        for point in support
            .iter()
            .filter(|point| squads::cell_distance(anchor, (point.rx, point.ry)) <= DEFEND_RADIUS + 32)
        {
            if escort_clusters.is_empty() {
                push_unique(&mut patrol, (point.rx, point.ry));
            }
        }
        if escort_clusters.is_empty() {
            push_unique(&mut patrol, anchor);
        }
        if patrol.is_empty() {
            patrol = defensive.clone();
        }
        if let Some((_, mcv_rx, mcv_ry, ox, oy, w, h, _)) =
            self.pending_deploy_mcv_site(owner, rules)
        {
            let rect = (ox, oy, w, h);
            let safe = self.mcv_safe_perimeter_posts((mcv_rx, mcv_ry), rect);
            if !safe.is_empty() {
                defensive.retain(|&p| !cell_in_mcv_exclusion(p, rect));
                patrol.retain(|&p| !cell_in_mcv_exclusion(p, rect));
                for p in &safe {
                    push_unique(&mut defensive, *p);
                    push_unique(&mut patrol, *p);
                }
                return SquadGeometry {
                    anchor: if cell_in_mcv_exclusion(anchor, rect) {
                        safe[0]
                    } else {
                        anchor
                    },
                    defensive,
                    patrol,
                };
            }
        }
        SquadGeometry {
            anchor,
            defensive,
            patrol,
        }
    }

    fn rts_defense_anchor(&self, owner: InternedId, units: &[UnitFacts]) -> (u16, u16) {
        let base = self
            .houses
            .get(&owner)
            .map_or((0, 0), |house| house.base_origin());
        if base != (0, 0) {
            return base;
        }
        let mut sum = (0_u64, 0_u64);
        let mut count = 0_u64;
        for building in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            if building.owner() == owner && self.order_actor_admits(building.stable_id()) {
                sum.0 += u64::from(building.position.rx());
                sum.1 += u64::from(building.position.ry());
                count += 1;
            }
        }
        if count > 0 {
            return ((sum.0 / count) as u16, (sum.1 / count) as u16);
        }
        for unit in units {
            sum.0 += u64::from(unit.rx);
            sum.1 += u64::from(unit.ry);
        }
        if units.is_empty() {
            (0, 0)
        } else {
            let count = units.len() as u64;
            ((sum.0 / count) as u16, (sum.1 / count) as u16)
        }
    }

    fn rts_threats(
        &self,
        owner: InternedId,
        rules: &RuleSet,
        geometry: &SquadGeometry,
        defense_zone: Option<(u16, u16)>,
        threat_radius: u32,
        zone_radius: u32,
    ) -> Vec<RtsThreat> {
        let harvester_cells: Vec<(u16, u16)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Unit)
            .filter(|actor| {
                actor.owner() == owner
                    && actor.is_harvester()
                    && self.order_actor_admits(actor.stable_id())
            })
            .map(|actor| (actor.position.rx(), actor.position.ry()))
            .collect();
        let mut threats = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() == owner
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                )
                || !self.order_actor_admits(id)
                || self
                    .house_alliances
                    .is_allied(&self.interner, owner, actor.owner())
                || self.houses.get(&actor.owner()).is_none_or(|house| {
                    house.is_defeated()
                        || house.multiplay_passive()
                        || house.is_to_die()
                        || house.has_lost()
                })
            {
                continue;
            }
            if let Some(ty) = self.entity_object_type(actor, rules)
                && is_transient_script_aircraft(ty)
            {
                continue;
            }
            let point = (actor.position.rx(), actor.position.ry());
            if !self.map_cell_in_bounds((point.0 as i16, point.1 as i16)) {
                continue;
            }
            if self.is_campaign_mode()
                && (self.campaign_protected_entity(id)
                    || (!self.fog.is_cell_revealed(owner, point.0, point.1)
                        && !self.rts_threat_attacks_owner(actor, owner)))
            {
                continue;
            }
            let airborne = self.is_airborne_entity(actor, rules);
            let health = actor.health.current();
            let infiltrator = self.entity_object_type(actor, rules).is_some_and(|ty| {
                ty.engineer
                    || ty.agent
                    || ty.thief
                    || ty.ivan
                    || ty.c4
                    || ty.id.eq_ignore_ascii_case("YURIPR")
                    || is_mind_controller(rules, ty)
                    || (!ty.resource_gatherer
                        && !ty.naval
                        && actor.category() == EntityCategory::Unit
                        && ty.passengers > 0)
            });
            let heavy_air = airborne && health >= 500;
            let effective_radius = if heavy_air {
                threat_radius.saturating_add(12)
            } else if infiltrator {
                threat_radius.saturating_add(6)
            } else {
                threat_radius
            };
            let raiding_harvester = harvester_cells
                .iter()
                .any(|&hpos| squads::cell_distance(point, hpos) <= 8);
            let near_asset = raiding_harvester
                || squads::cell_distance(point, geometry.anchor) <= effective_radius
                || defense_zone
                    .is_some_and(|zone| squads::cell_distance(point, zone) <= zone_radius)
                || geometry
                    .defensive
                    .iter()
                    .any(|&asset| squads::cell_distance(point, asset) <= effective_radius);
            if !near_asset && !self.rts_threat_attacks_owner(actor, owner) {
                continue;
            }
            let priority = if infiltrator || heavy_air || raiding_harvester {
                0
            } else {
                1
            };
            threats.push(RtsThreat {
                id,
                rx: point.0,
                ry: point.1,
                airborne,
                infiltrator,
                health,
                priority,
            });
        }
        threats.sort_by_key(|threat| {
            let point = (threat.rx, threat.ry);
            let nearest = geometry
                .defensive
                .iter()
                .copied()
                .min_by_key(|&asset| squads::cell_distance(point, asset))
                .map_or(0, |asset| squads::cell_distance(point, asset));
            (threat.priority, nearest, threat.id)
        });
        threats.truncate(MAX_THREATS);
        threats
    }

    fn rts_threat_attacks_owner(&self, actor: &GameEntity, owner: InternedId) -> bool {
        match actor.attack_target.target() {
            Some(TargetKind::Entity(id)) => self
                .substrate
                .entities
                .get(id)
                .is_some_and(|target| target.owner() == owner),
            _ => false,
        }
    }

    fn plan_defense(
        &self,
        rts: &mut PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
        threats: &[RtsThreat],
        orders: &mut Vec<PlannedOrder>,
    ) {
        if !rts.defend {
            return;
        }
        let attack_launched = matches!(
            rts.attack,
            Some(AttackMode::Hunt { launched: true, .. } | AttackMode::Planned { launched: true, .. })
        );
        let anchor = self.rts_defense_anchor(rts.owner, units);
        let air_threats_present = threats.iter().any(|t| t.airborne);
        for threat in threats {
            let threat_point = (threat.rx, threat.ry);
            let few_threats_boost = if threats.len() <= 3 { 2 } else { 0 };
            let desired = if threat.priority == 0 && threat.airborne {
                8
            } else if threat.infiltrator
                && (anchor == (0, 0) || squads::cell_distance(anchor, threat_point) <= 12)
            {
                // Engineers and loaded transports near core structures can steal GACNST/GAWEAP in a single tick.
                6_usize.saturating_add(few_threats_boost)
            } else if threat.priority == 0 {
                ((((i64::from(threat.health.max(1)) + 149) / 150)
                    .clamp(3, (DEFENDERS_PER_THREAT + 2) as i64)) as usize)
                    .saturating_add(few_threats_boost)
            } else {
                (((i64::from(threat.health.max(1)) + 149) / 150)
                    .clamp(1, DEFENDERS_PER_THREAT as i64) as usize)
                    .saturating_add(few_threats_boost)
            };
            let assigned = rts
                .defenders
                .values()
                .filter(|&&target| target == threat.id)
                .count();
            if assigned >= desired {
                continue;
            }
            let threat_near_mc = self.substrate.entities.values().any(|other| {
                other.owner() != rts.owner
                    && self.order_actor_admits(other.stable_id())
                    && !self
                        .house_alliances
                        .is_allied(&self.interner, rts.owner, other.owner())
                    && matches!(
                        other.category(),
                        EntityCategory::Infantry | EntityCategory::Unit | EntityCategory::Structure
                    )
                    && squads::cell_distance(threat_point, (other.position.rx(), other.position.ry()))
                        <= 18
                    && self.entity_object_type(other, rules).is_some_and(|ety| {
                        is_mind_controller(rules, ety) || ety.id.eq_ignore_ascii_case("YAPSYT")
                    })
            });
            let mut candidates: Vec<&UnitFacts> = units
                .iter()
                .filter(|unit| !rts.defenders.contains_key(&unit.id))
                .filter(|unit| self.rts_can_engage(unit, threat))
                .filter(|unit| {
                    if !threat.airborne
                        && air_threats_present
                        && unit.anti_air
                        && self
                            .substrate
                            .entities
                            .get(unit.id)
                            .and_then(|e| self.entity_object_type(e, rules))
                            .is_some_and(|t| t.passengers > 0 && t.cost <= 650)
                        && (anchor == (0, 0) || squads::cell_distance(anchor, threat_point) > 7)
                    {
                        return false;
                    }
                    let Some(assignment) = rts.squads.get(&unit.id) else {
                        return false;
                    };
                    match assignment.role {
                        // A home guard answers only threats inside its own
                        // defense radius; it is never dragged across the map.
                        SquadRole::HomeGuard => assignment.post.is_none_or(|post| {
                            squads::cell_distance(post, threat_point)
                                <= if threat.priority == 0 {
                                    DEFEND_RADIUS + 6
                                } else {
                                    DEFEND_RADIUS
                                }
                        }),
                        // Patrols guard our base perimeter and nearby harvesters
                        // without draining tanks 25+ cells away into open crossfire.
                        SquadRole::Patrol => {
                            assignment.post.is_none_or(|post| {
                                squads::cell_distance(post, threat_point) <= 14
                            }) || (anchor != (0, 0)
                                && squads::cell_distance(anchor, threat_point)
                                    <= DEFEND_RADIUS + if threat.priority == 0 { 4 } else { 0 })
                        }
                        SquadRole::Reserve => true,
                        SquadRole::Attack => {
                            let threat_dist = squads::cell_distance(anchor, threat_point);
                            let threat_attacking_us = self
                                .substrate
                                .entities
                                .get(threat.id)
                                .is_some_and(|e| self.rts_threat_attacks_owner(e, rts.owner));
                            let unit_is_mc_vulnerable_armor = threat_near_mc
                                && self.substrate.entities.get(unit.id).is_some_and(|e| {
                                    e.category() == EntityCategory::Unit
                                        && self
                                            .entity_object_type(e, rules)
                                            .is_some_and(|uty| !uty.immune_to_psionics)
                                });
                            let is_vehicle_unit = self
                                .substrate
                                .entities
                                .get(unit.id)
                                .is_some_and(|e| e.category() == EntityCategory::Unit);
                            let max_attack_defend = if unit_is_mc_vulnerable_armor {
                                // Mind-controllable armor must not chase YURI/MIND past
                                // the home turret perimeter (10 cells) before full attack launch.
                                10
                            } else if threat.infiltrator || (threat.airborne && unit.anti_air) {
                                AREA_DEFENSE_ENGAGE_RADIUS + 2
                            } else if is_vehicle_unit && !attack_launched {
                                // Keep un-launched defense tanks inside the 12-cell home perimeter
                                // (including north ore field) instead of getting baited to (57,62).
                                12
                            } else if threat_attacking_us || threat.priority == 0 {
                                AREA_DEFENSE_ENGAGE_RADIUS
                            } else {
                                DEFEND_RADIUS
                            };
                            let urgent_home = ((threat.priority == 0 || threat_dist <= DEFEND_RADIUS)
                                && anchor != (0, 0)
                                && squads::cell_distance((unit.rx, unit.ry), anchor) <= 20
                                && threat_dist <= max_attack_defend
                                && rts.defenders.contains_key(&unit.id))
                                || (threat.priority == 0
                                    && anchor != (0, 0)
                                    && squads::cell_distance((unit.rx, unit.ry), anchor) <= 22
                                    && threat_dist <= max_attack_defend);
                            (!attack_launched || urgent_home)
                                && anchor != (0, 0)
                                && threat_dist <= max_attack_defend
                        }
                    }
                })
                .collect();
            candidates.sort_by_key(|unit| {
                let mc_safe_rank = if threat_near_mc {
                    let is_safe = self
                        .substrate
                        .entities
                        .get(unit.id)
                        .and_then(|e| self.entity_object_type(e, rules))
                        .is_some_and(|uty| {
                            uty.immune_to_psionics
                                || uty.detect_disguise
                                || self.substrate.entities.get(unit.id).is_some_and(|a| {
                                    a.category() == EntityCategory::Infantry
                                })
                        });
                    if is_safe { 0_i32 } else { 1_i32 }
                } else {
                    0_i32
                };
                (
                    mc_safe_rank,
                    squads::cell_distance((unit.rx, unit.ry), threat_point),
                    -unit.health.max(0),
                    -unit.damage.max(0),
                    unit.id,
                )
            });
            for unit in candidates.into_iter().take(desired - assigned) {
                rts.defenders.insert(unit.id, threat.id);
                if let Some((crush_id, crush_cell)) =
                    self.pick_tank_crush_cell_for_target(unit, threat.id, rules)
                {
                    let already_crushing = matches!(
                        rts.ordered.get(&unit.id),
                        Some(IssuedOrder {
                            task: IssuedTask::Crush,
                            objective: Some(prev_id),
                            post: Some(prev_post),
                        }) if *prev_id == crush_id
                            && squads::cell_distance(*prev_post, crush_cell) <= 1
                            && self.substrate.entities.get(unit.id).and_then(|a| a.navigation.nav_com()).is_some()
                    );
                    if !already_crushing {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Crush,
                            objective: Some(crush_id),
                            post: Some(crush_cell),
                            command: Command::Move {
                                entity_id: unit.id,
                                target_rx: crush_cell.0,
                                target_ry: crush_cell.1,
                            },
                        });
                    }
                    continue;
                }
                if unit.deployed && squads::cell_distance((unit.rx, unit.ry), threat_point) > 5 {
                    continue;
                }
                let actively_engaging = self.substrate.entities.get(unit.id).is_some_and(|e| {
                    e.attack_target.target().is_some()
                        || e.navigation.nav_com().is_some()
                        || matches!(
                            e.mission.effective().known(),
                            Some(MissionType::Attack | MissionType::Hunt)
                        )
                });
                let close_base_threat =
                    anchor == (0, 0) || squads::cell_distance(anchor, threat_point) <= DEFEND_RADIUS;
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Defend,
                        objective: Some(threat.id),
                        post: None,
                    })
                    && (actively_engaging || !close_base_threat)
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Defend,
                    objective: Some(threat.id),
                    post: None,
                    command: Command::Attack {
                        attacker_id: unit.id,
                        target_id: threat.id,
                    },
                });
            }
        }
    }

    fn plan_guard(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
        threats: &[RtsThreat],
        orders: &mut Vec<PlannedOrder>,
    ) {
        for unit in units {
            let Some(assignment) = rts.squads.get(&unit.id) else {
                continue;
            };
            if !matches!(assignment.role, SquadRole::HomeGuard | SquadRole::Patrol)
                || rts.defenders.contains_key(&unit.id)
            {
                continue;
            }
            let post = assignment.post;
            let intercept = threats
                .iter()
                .filter(|threat| self.rts_can_engage(unit, threat))
                .filter(|threat| {
                    let threat_point = (threat.rx, threat.ry);
                    post.is_none_or(|post| {
                        squads::cell_distance(post, threat_point) <= INTERCEPT_RADIUS
                    })
                })
                .min_by_key(|threat| {
                    (
                        squads::cell_distance((unit.rx, unit.ry), (threat.rx, threat.ry)),
                        threat.id,
                    )
                });
            if let Some(threat) = intercept {
                if let Some((crush_id, crush_cell)) =
                    self.pick_tank_crush_cell_for_target(unit, threat.id, rules)
                {
                    let already_crushing = matches!(
                        rts.ordered.get(&unit.id),
                        Some(IssuedOrder {
                            task: IssuedTask::Crush,
                            objective: Some(prev_id),
                            post: Some(prev_post),
                        }) if *prev_id == crush_id
                            && squads::cell_distance(*prev_post, crush_cell) <= 1
                            && self.substrate.entities.get(unit.id).and_then(|a| a.navigation.nav_com()).is_some()
                    );
                    if !already_crushing {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Crush,
                            objective: Some(crush_id),
                            post: Some(crush_cell),
                            command: Command::Move {
                                entity_id: unit.id,
                                target_rx: crush_cell.0,
                                target_ry: crush_cell.1,
                            },
                        });
                    }
                    continue;
                }
                let actively_engaging = self.substrate.entities.get(unit.id).is_some_and(|e| {
                    e.attack_target.target().is_some()
                        || e.navigation.nav_com().is_some()
                        || matches!(
                            e.mission.effective().known(),
                            Some(MissionType::Attack | MissionType::Hunt)
                        )
                });
                let close_intercept =
                    squads::cell_distance((unit.rx, unit.ry), (threat.rx, threat.ry)) <= INTERCEPT_RADIUS;
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Intercept,
                        objective: Some(threat.id),
                        post: None,
                    })
                    && (actively_engaging || !close_intercept)
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Intercept,
                    objective: Some(threat.id),
                    post: None,
                    command: Command::Attack {
                        attacker_id: unit.id,
                        target_id: threat.id,
                    },
                });
                continue;
            }
            // Never wipe an active combat target by re-issuing Guard(post), and
            // tolerate minor post drift (<= 3 cells) so HomeGuard/Patrol units
            // don't drop into idle AreaGuard(t=None) in front of enemies.
            let currently_fighting = self
                .substrate
                .entities
                .get(unit.id)
                .is_some_and(|e| e.attack_target.target().is_some());
            if currently_fighting {
                continue;
            }
            let guard_post_close_enough = matches!(
                (rts.ordered.get(&unit.id).copied(), post),
                (
                    Some(IssuedOrder {
                        task: IssuedTask::Guard,
                        objective: None,
                        post: Some(prev),
                    }),
                    Some(next),
                ) if squads::cell_distance(prev, next) <= if assignment.role == SquadRole::Patrol { 4 } else { 3 }
            );
            if guard_post_close_enough
                || rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Guard,
                        objective: None,
                        post,
                    })
            {
                continue;
            }
            orders.push(PlannedOrder {
                unit: unit.id,
                task: IssuedTask::Guard,
                objective: None,
                post,
                command: Command::Guard {
                    entity_id: unit.id,
                    target: post.and_then(|(rx, ry)| {
                        self.map_cell_in_bounds((rx as i16, ry as i16))
                            .then_some(TargetKind::Cell(rx, ry))
                    }),
                },
            });
        }
    }

    fn rts_can_engage(&self, unit: &UnitFacts, threat: &RtsThreat) -> bool {
        if threat.airborne {
            unit.anti_air
        } else {
            unit.ground
        }
    }

    fn resolve_rts_target_cell(&self, target: RtsTarget) -> Option<(u16, u16)> {
        match target {
            RtsTarget::Cell { rx, ry } => {
                self.map_cell_in_bounds((rx as i16, ry as i16)).then_some((rx, ry))
            }
            RtsTarget::Entity(id) => self
                .substrate
                .entities
                .get(id)
                .map(|actor| (actor.position.rx(), actor.position.ry()))
                .filter(|&(rx, ry)| self.map_cell_in_bounds((rx as i16, ry as i16))),
        }
    }

    fn plan_attack(
        &self,
        rts: &mut PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
        orders: &mut Vec<PlannedOrder>,
    ) {
        let Some(mode) = rts.attack else {
            return;
        };
        let attackers: Vec<&UnitFacts> = units
            .iter()
            .filter(|unit| {
                rts.squads
                    .get(&unit.id)
                    .is_some_and(|assignment| assignment.role == SquadRole::Attack)
            })
            .collect();
        if attackers.is_empty() {
            return;
        }
        let is_campaign = self.is_campaign_mode();
        match mode {
            AttackMode::Precision(RtsTarget::Entity(target)) => {
                let zone = self.resolve_rts_target_cell(RtsTarget::Entity(target));
                let target_airborne = self
                    .substrate
                    .entities
                    .get(target)
                    .is_some_and(|actor| self.is_airborne_entity(actor, rules));
                let objectives = if zone.is_some() {
                    self.rts_enemy_objectives(
                        rts.owner,
                        rules,
                        attackers.iter().any(|u| u.anti_air),
                        &attackers,
                    )
                } else {
                    Vec::new()
                };
                for (rank, unit) in attackers.iter().enumerate() {
                    let can_hit_target = if target_airborne {
                        unit.anti_air
                    } else {
                        unit.ground
                    };
                    if can_hit_target {
                        if self.same_order(rts, unit.id, IssuedTask::Attack, Some(target), None) {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: Some(target),
                            post: None,
                            command: Command::Attack {
                                attacker_id: unit.id,
                                target_id: target,
                            },
                        });
                        continue;
                    }
                    // This unit cannot hurt the named target (e.g. a ground
                    // tank told to kill an aircraft): clear ground threats
                    // around the strike zone, or take a covering slot there.
                    let local = zone.and_then(|zone| {
                        objectives
                            .iter()
                            .filter(|obj| {
                                !obj.airborne
                                    && unit.ground
                                    && squads::cell_distance(
                                        zone,
                                        (obj.rx, obj.ry),
                                    ) <= STRIKE_ZONE_RADIUS
                            })
                            .min_by_key(|obj| {
                                (
                                    squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)),
                                    obj.id,
                                )
                            })
                    });
                    if let Some(obj) = local {
                        if self.same_order(rts, unit.id, IssuedTask::Attack, Some(obj.id), None) {
                            continue;
                        }
                        let command = if unit.can_attack_move {
                            Command::AttackMove {
                                entity_id: unit.id,
                                target: None,
                                destination: Some(TargetKind::Cell(obj.rx, obj.ry)),
                            }
                        } else {
                            Command::Attack {
                                attacker_id: unit.id,
                                target_id: obj.id,
                            }
                        };
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: Some(obj.id),
                            post: None,
                            command,
                        });
                        continue;
                    }
                    let Some(zone) = zone else {
                        continue;
                    };
                    let post = self.zone_spread_post(zone, rank, 3);
                    if self.same_order(rts, unit.id, IssuedTask::Attack, None, Some(post)) {
                        continue;
                    }
                    let command = if unit.can_attack_move {
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(post.0, post.1)),
                        }
                    } else {
                        Command::Move {
                            entity_id: unit.id,
                            target_rx: post.0,
                            target_ry: post.1,
                        }
                    };
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(post),
                        command,
                    });
                }
            }
            AttackMode::Precision(RtsTarget::Cell { rx, ry }) => {
                let zone = (rx, ry);
                let objectives = self.rts_enemy_objectives(
                    rts.owner,
                    rules,
                    attackers.iter().any(|u| u.anti_air),
                    &attackers,
                );
                for (rank, unit) in attackers.iter().enumerate() {
                    let engageable = |obj: &&RtsObjective| {
                        if obj.airborne {
                            unit.anti_air
                        } else {
                            unit.ground
                        }
                    };
                    let local_target = objectives
                        .iter()
                        .filter(|obj| {
                            engageable(obj)
                                && squads::cell_distance(zone, (obj.rx, obj.ry))
                                    <= STRIKE_ZONE_RADIUS
                        })
                        .min_by_key(|obj| {
                            (
                                squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)),
                                obj.id,
                            )
                        });
                    // Zone already clear: in Skirmish mop up exposed enemies just
                    // outside it; in Campaign stay strictly inside the player's
                    // strike marker so troops never wander into mission triggers.
                    let local_target = local_target.or_else(|| {
                        if is_campaign {
                            return None;
                        }
                        objectives
                            .iter()
                            .filter(|obj| {
                                engageable(obj)
                                    && squads::cell_distance(zone, (obj.rx, obj.ry))
                                        <= PRECISION_CLEAR_RADIUS
                            })
                            .min_by_key(|obj| {
                                (
                                    squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)),
                                    obj.id,
                                )
                            })
                    });
                    let post = self.zone_spread_post(zone, rank, 2);
                    if let Some(obj) = local_target {
                        if self.same_order(rts, unit.id, IssuedTask::Attack, Some(obj.id), None) {
                            continue;
                        }
                        let command = if unit.can_attack_move {
                            Command::AttackMove {
                                entity_id: unit.id,
                                target: None,
                                destination: Some(TargetKind::Cell(obj.rx, obj.ry)),
                            }
                        } else {
                            Command::Attack {
                                attacker_id: unit.id,
                                target_id: obj.id,
                            }
                        };
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: Some(obj.id),
                            post: None,
                            command,
                        });
                        continue;
                    }
                    if self.same_order(rts, unit.id, IssuedTask::Attack, None, Some(post)) {
                        continue;
                    }
                    let command = if unit.can_attack_move {
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(post.0, post.1)),
                        }
                    } else {
                        Command::Move {
                            entity_id: unit.id,
                            target_rx: post.0,
                            target_ry: post.1,
                        }
                    };
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(post),
                        command,
                    });
                }
                // Zone secured and everyone is on station: resume Normal in
                // Skirmish, or hold defensively / return to manual in Campaign.
                let clear_radius = if is_campaign {
                    STRIKE_ZONE_RADIUS
                } else {
                    PRECISION_CLEAR_RADIUS
                };
                let threat_left = objectives.iter().any(|obj| {
                    squads::cell_distance(zone, (obj.rx, obj.ry)) <= clear_radius
                        && attackers.iter().any(|unit| {
                            if obj.airborne {
                                unit.anti_air
                            } else {
                                unit.ground
                            }
                        })
                });
                let in_position = attackers
                    .iter()
                    .all(|unit| squads::cell_distance((unit.rx, unit.ry), zone) <= STRIKE_ZONE_RADIUS);
                if !threat_left && in_position {
                    Self::fallback_rts_to_safe(rts, is_campaign);
                }
            }
            AttackMode::Hunt { launched, target } => {
                let war_factories = self
                    .houses
                    .get(&rts.owner)
                    .map_or(0, |h| h.tracking().war_factories());
                let has_tech = self
                    .substrate
                    .entities
                    .values_of_category(EntityCategory::Structure)
                    .any(|e| {
                        e.owner() == rts.owner
                            && self.order_actor_admits(e.stable_id())
                            && self
                                .entity_object_type(e, rules)
                                .is_some_and(|ty| is_tech_center(rules, ty))
                    });
                // Decisive RA2 wave sizing: don't sit idle waiting for 25+ units
                // while the enemy snowballs; strike in brisk, relentless armored packs!
                let min_wave = if war_factories >= 2 || has_tech {
                    10
                } else if war_factories >= 1 {
                    11
                } else {
                    AUTO_STRIKE_MIN
                };
                let (next_launched, next_target) = self.plan_staged_attack(
                    rts,
                    rules,
                    units,
                    &attackers,
                    min_wave,
                    true,
                    launched,
                    target,
                    orders,
                );
                rts.attack = Some(AttackMode::Hunt {
                    launched: next_launched,
                    target: next_target,
                });
            }
            AttackMode::Planned { launched, target } => {
                let min_wave = attackers.len().min(PLANNED_WAVE_MIN).max(1);
                let (next_launched, next_target) = self.plan_staged_attack(
                    rts,
                    rules,
                    units,
                    &attackers,
                    min_wave,
                    false,
                    launched,
                    target,
                    orders,
                );
                rts.attack = Some(AttackMode::Planned {
                    launched: next_launched,
                    target: next_target,
                });
            }
        }
    }

    /// Stage attackers at a forward rally cell until a cohesive squad gathers
    /// (`min_wave`) or, in Normal mode, an enemy pushes near the staging ground.
    #[allow(clippy::too_many_arguments)]
    fn plan_staged_attack(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
        attackers: &[&UnitFacts],
        min_wave: usize,
        allow_near_engage: bool,
        mut launched: bool,
        mut target: Option<u64>,
        orders: &mut Vec<PlannedOrder>,
    ) -> (bool, Option<u64>) {
        // Wide enough for 14-24 armored vehicles + infantry to gather without
        // physically deadlocking on building/terrain footprints, while still
        // launching tightly shoulder-to-shoulder via `abreast_attack_post`.
        const STAGING_RADIUS: u32 = 8;
        const NEAR_ENGAGE_RADIUS: u32 = 10;
        let group_has_aa = attackers.iter().any(|u| u.anti_air);
        let objectives = self.rts_enemy_objectives(rts.owner, rules, group_has_aa, attackers);
        let active_obj = target
            .and_then(|id| objectives.iter().find(|o| o.id == id))
            .or_else(|| objectives.first())
            .copied();
        let anchor = self.rts_defense_anchor(rts.owner, units);
        let stage = self.planned_staging_cell(anchor, attackers, objectives.first());
        let (pack_center, pack_size, ground_attackers_count) =
            self.assault_pack_center(attackers, active_obj, stage, launched);
        let is_mech = |id: u64| {
            self.substrate
                .entities
                .get(id)
                .is_some_and(|e| matches!(e.category(), EntityCategory::Unit | EntityCategory::Aircraft))
        };
        let is_assault_armor = |id: u64| {
            self.substrate.entities.get(id).is_some_and(|e| {
                matches!(e.category(), EntityCategory::Unit | EntityCategory::Aircraft)
                    && self
                        .entity_object_type(e, rules)
                        .is_none_or(|t| t.strength >= 240 || t.cost >= 700)
            })
        };
        let at_stage_count = attackers
            .iter()
            .filter(|u| squads::cell_distance((u.rx, u.ry), stage) <= STAGING_RADIUS)
            .count();
        // If attackers have already formed a tight cluster forward of `stage`,
        // launch directly from that cluster instead of marching them back home
        // to `stage` only to turn around again.
        let staged_count = at_stage_count.max(pack_size);
        let house_has_wf = self
            .houses
            .get(&rts.owner)
            .is_some_and(|h| h.tracking().war_factories() > 0);
        let house_has_undeployed_mcv = allow_near_engage
            && self.houses.get(&rts.owner).is_some_and(|h| {
                h.build_const_order().is_empty()
                    && self.find_mobile_mcv_site(rts.owner, rules, false).is_some()
            });
        // Check house-wide armor/WF rather than only `attackers`, so assigning
        // 1-2 tanks to HomeGuard/Patrol never causes naked infantry waves to launch!
        let has_armor = allow_near_engage && (units.iter().any(|u| is_mech(u.id)) || house_has_wf);
        let at_stage_armor = attackers
            .iter()
            .filter(|u| is_assault_armor(u.id) && squads::cell_distance((u.rx, u.ry), stage) <= STAGING_RADIUS)
            .count();
        let pack_armor = attackers
            .iter()
            .filter(|u| is_assault_armor(u.id) && squads::cell_distance((u.rx, u.ry), pack_center) <= 7)
            .count();
        let staged_armor = at_stage_armor.max(pack_armor);
        let nearest_enemy_dist = objectives
            .first()
            .map_or(u32::MAX, |obj| squads::cell_distance(stage, (obj.rx, obj.ry)));
        // Only recall an assault for base defense when a genuine raid (4+ enemy
        // units or 2+ armored/air threats) hits our core base, not 2 stray scouts.
        let base_blackout_disk_raid = allow_near_engage
            && anchor != (0, 0)
            && self.power_states.get(&rts.owner).is_some_and(|power| {
                power.blackout_remaining(self.session.binary_frame()) > 0
            })
            && self.substrate.entities.values().any(|actor| {
                actor.owner() != rts.owner
                    && self.order_actor_admits(actor.stable_id())
                    && !self
                        .house_alliances
                        .is_allied(&self.interner, rts.owner, actor.owner())
                    && self.is_airborne_entity(actor, rules)
                    && self
                        .entity_object_type(actor, rules)
                        .is_some_and(|ty| ty.id.eq_ignore_ascii_case("DISK"))
                    && squads::cell_distance(anchor, (actor.position.rx(), actor.position.ry()))
                        <= DEFEND_RADIUS + 8
            });
        let base_raid_weight: usize = if allow_near_engage && anchor != (0, 0) {
            self.substrate
                .entities
                .values()
                .filter(|actor| {
                    actor.owner() != rts.owner
                        && matches!(
                            actor.category(),
                            EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Aircraft
                        )
                        && self.order_actor_admits(actor.stable_id())
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, rts.owner, actor.owner())
                        && self
                            .houses
                            .get(&actor.owner())
                            .is_none_or(|h| !h.is_defeated() && !h.multiplay_passive())
                        && squads::cell_distance(anchor, (actor.position.rx(), actor.position.ry()))
                            <= DEFEND_RADIUS
                })
                .map(|actor| {
                    if self.is_airborne_entity(actor, rules) && actor.health.current() >= 500 {
                        4
                    } else if actor.category() == EntityCategory::Infantry {
                        1
                    } else {
                        2
                    }
                })
                .sum()
        } else {
            0
        };
        let base_under_heavy_raid = base_raid_weight >= 8 || base_blackout_disk_raid;
        if launched {
            let exact_target_pos = target
                .and_then(|tid| objectives.iter().find(|obj| obj.id == tid))
                .map(|obj| (obj.rx, obj.ry));
            let target_alive = exact_target_pos.is_some();
            // If the current target just died this pass, measure front progress
            // against the next live objective so killing one unit never causes
            // a 1-frame `front_units == 0` false retreat home.
            let target_pos = exact_target_pos
                .or_else(|| objectives.first().map(|obj| (obj.rx, obj.ry)));
            // Count how many attackers are genuinely pressing the enemy front.
            // Once a War-Factory wave is ground down below 3 front units, reset
            // `launched` so home reinforcements form the next full deathball
            // instead of trickling 1-by-1 across the map behind 1 lone survivor.
            let front_units = target_pos.map_or(0, |tp| {
                attackers
                    .iter()
                    .filter(|u| {
                        let up = (u.rx, u.ry);
                        let d_target = squads::cell_distance(up, tp);
                        d_target <= 20
                            || (anchor != (0, 0)
                                && d_target <= squads::cell_distance(up, anchor).saturating_add(6))
                    })
                    .count()
            });
            let min_front = if min_wave >= 10 { 3 } else { 1 };
            let front_already_sieging = front_units >= min_front;
            let depleted = attackers.is_empty()
                || (!front_already_sieging
                    && (attackers.len() < min_wave
                        || attackers.len() < AUTO_STRIKE_MIN.min(min_wave).min(3)));
            if depleted
                || objectives.is_empty()
                || (base_under_heavy_raid && !front_already_sieging)
            {
                launched = false;
                target = None;
            } else if !target_alive {
                // Keep pressing into the next enemy asset once the current
                // target falls instead of retreating home mid-assault.
                target = objectives.first().map(|obj| obj.id);
            }
        }
        // Don't spend the starting army before ConYard unpacks and our first
        // War Factory rolls out replacement armor.
        let opening = allow_near_engage
            && (house_has_undeployed_mcv
                || self.houses.get(&rts.owner).is_some_and(|h| {
                    !h.build_const_order().is_empty() && h.tracking().war_factories() == 0
                }));
        let house_has_conyard = self
            .houses
            .get(&rts.owner)
            .is_some_and(|h| !h.build_const_order().is_empty());
        let min_armor = if min_wave >= 11 {
            7
        } else if min_wave >= 10 {
            6
        } else if min_wave >= 7 || (has_armor && house_has_conyard) {
            5
        } else {
            2
        };
        let large_army_ready = if has_armor {
            (staged_armor >= min_armor.max(6) && staged_count >= 12)
                || (staged_armor >= 10 && staged_count >= 12)
        } else {
            attackers.len() >= 12 && staged_count >= 8
        };
        let wave_ready = large_army_ready
            || if has_armor {
                staged_count >= min_wave
                    && (staged_armor >= min_armor || staged_count >= 24)
            } else {
                staged_count >= min_wave
            };
        let staged_cohesive = large_army_ready
            || staged_count.saturating_mul(4) >= attackers.len().max(1).saturating_mul(3)
            || staged_count >= min_wave + 2;
        // A distant objective is optional. Never stall a 10+ unit wave in front
        // of an enemy base; only wait for reinforcements when seriously outnumbered.
        let outmatched = allow_near_engage
            && nearest_enemy_dist > NEAR_ENGAGE_RADIUS
            && attackers.len() < 10
            && staged_count < min_wave.max(9)
            && active_obj.is_some_and(|obj| {
                let nearby = objectives
                    .iter()
                    .filter(|other| {
                        other.outer_threat
                            && squads::cell_distance((other.rx, other.ry), (obj.rx, obj.ry)) <= 8
                            && self.fog.is_cell_revealed(rts.owner, other.rx, other.ry)
                    })
                    .count();
                nearby > (staged_count + staged_armor).saturating_mul(2)
            });
        let (mut has_radar, mut has_tech_center) = (false, false);
        if allow_near_engage {
            for e in self
                .substrate
                .entities
                .values_of_category(EntityCategory::Structure)
            {
                if e.owner() == rts.owner
                    && self.order_actor_admits(e.stable_id())
                    && let Some(ty) = self.entity_object_type(e, rules)
                {
                    if ty.radar || ty.id.eq_ignore_ascii_case("NAPSIS") {
                        has_radar = true;
                    }
                    if is_tech_center(rules, ty) {
                        has_tech_center = true;
                    }
                }
            }
        }
        let staged_t3_armor = if has_tech_center {
            attackers
                .iter()
                .filter(|u| {
                    self.substrate.entities.get(u.id).is_some_and(|e| {
                        e.category() == EntityCategory::Unit
                            && self.entity_object_type(e, rules).is_some_and(|t| {
                                delegated_combat_unit_eligible(rules, t)
                                    && t.strength >= 140
                                    && (t.tech_level >= 6 || t.cost >= 1000)
                            })
                    })
                })
                .count()
        } else {
            usize::MAX
        };
        let attack_armor_count = attackers
            .iter()
            .filter(|u| is_assault_armor(u.id))
            .count();
        // Once War Factory + ConYard/Radar/Battle Lab stand, wait for a genuine
        // Tier-3 siege core (3+ SREF/MGTK/APOC/MIND backed by armor) instead of
        // suiciding opening Tier-1 tanks into enemy YURI/NATBNK fortresses
        // right before Tier-3 tech finishes (even if Radar gets sniped).
        let wait_t3_launch = if has_tech_center {
            ((house_has_wf
                && (attackers.len() < 12
                    || (!(staged_t3_armor >= 2 && attack_armor_count >= 8)
                        && !(staged_t3_armor >= 1 && attack_armor_count >= 10)
                        && attack_armor_count < 12)))
                || (!house_has_wf && min_wave >= 10 && attack_armor_count < 12))
                && !base_under_heavy_raid
        } else {
            ((has_radar || house_has_conyard) && house_has_wf
                || (min_wave >= 10 && attack_armor_count < 11))
                && attack_armor_count < if has_radar { 12 } else { 11 }
                && !(!has_radar && attack_armor_count >= 9 && staged_count >= 16)
                && !base_under_heavy_raid
        };
        if !launched
            && !opening
            && !outmatched
            && !wait_t3_launch
            && !base_under_heavy_raid
            && wave_ready
            && staged_cohesive
            && let Some(first) = objectives.first()
        {
            launched = true;
            target = Some(first.id);
        } else if launched
            && let Some(first) = objectives.first()
        {
            // Engage strictly from nearest-to-farthest perimeter threats so the
            // ball never skips nearby defenders to die marching into deep buildings.
            let first_dist = squads::cell_distance(pack_center, (first.rx, first.ry));
            let first_near_home = anchor != (0, 0)
                && squads::cell_distance(anchor, (first.rx, first.ry)) <= DEFEND_RADIUS;
            let keep_current = target
                .and_then(|id| objectives.iter().find(|o| o.id == id))
                .is_some_and(|cur| {
                    let cur_outside_home = anchor == (0, 0)
                        || squads::cell_distance(anchor, (cur.rx, cur.ry)) > DEFEND_RADIUS + 8;
                    if first_near_home && cur_outside_home && !base_under_heavy_raid {
                        return true;
                    }
                    let cur_dist = squads::cell_distance(pack_center, (cur.rx, cur.ry));
                    if cur.mobile && cur_dist > first_dist.saturating_add(6) {
                        return false;
                    }
                    let first_near_cur =
                        squads::cell_distance((cur.rx, cur.ry), (first.rx, first.ry)) <= 18;
                    cur.id == first.id
                        || (first_dist > 14
                            && (!first_near_cur || cur_dist <= first_dist.saturating_add(4)))
                });
            if !keep_current {
                target = Some(first.id);
            }
        }
        if launched {
            let obj = target
                .and_then(|tid| objectives.iter().find(|o| o.id == tid))
                .or_else(|| objectives.first());
            let Some(obj) = obj else {
                return (false, None);
            };
            let is_aircraft = |id: u64| {
                self.substrate
                    .entities
                    .get(id)
                    .is_some_and(|e| self.is_airborne_entity(e, rules))
            };
            let lead_ground = attackers
                .iter()
                .filter(|u| !is_aircraft(u.id))
                .min_by_key(|u| squads::cell_distance((u.rx, u.ry), (obj.rx, obj.ry)))
                .map(|u| (u.rx, u.ry));
            let lead_ground_dist = lead_ground
                .map_or(0, |pt| squads::cell_distance(pt, (obj.rx, obj.ry)));
            let obj_pos = (obj.rx, obj.ry);
            let home_reinforcement_count = attackers
                .iter()
                .filter(|u| {
                    let up = (u.rx, u.ry);
                    self.substrate
                        .entities
                        .get(u.id)
                        .is_some_and(|e| e.category() == EntityCategory::Unit)
                        && squads::cell_distance(up, stage) <= 14
                        && squads::cell_distance(up, obj_pos) > 24
                        && squads::cell_distance(up, pack_center) > 18
                })
                .count();
            let mut assigned_focus_damage: BTreeMap<u64, i32> = BTreeMap::new();
            let now_frame = self.session.tick() as i32;
            let enemy_has_active_heavy_turret = objectives.iter().any(|o| {
                !o.mobile
                    && self
                        .substrate
                        .entities
                        .get(o.id)
                        .and_then(|e| self.entity_object_type(e, rules))
                        .is_some_and(|ty| {
                            is_defense_turret(rules, ty)
                                && (ty.id.eq_ignore_ascii_case("ATESLA")
                                    || ty.id.eq_ignore_ascii_case("TESLA")
                                    || ty.id.eq_ignore_ascii_case("YAPSYT")
                                    || ty.id.eq_ignore_ascii_case("GTGCAN"))
                        })
            });
            // Pre-sort ground attackers by their lateral projection perpendicular
            // to the attack vector so wing units stay on their own flank instead
            // of crossing paths in a traffic jam!
            let fdx = f32::from(obj.rx) - f32::from(pack_center.0);
            let fdy = f32::from(obj.ry) - f32::from(pack_center.1);
            let flen = fdx.hypot(fdy).max(1.0);
            let perp_x = -fdy / flen;
            let perp_y = fdx / flen;
            let mut ordered_attackers: Vec<&UnitFacts> = attackers.to_vec();
            ordered_attackers.sort_by(|a, b| {
                let da = squads::cell_distance((a.rx, a.ry), (obj.rx, obj.ry));
                let db = squads::cell_distance((b.rx, b.ry), (obj.rx, obj.ry));
                // Process closest-to-enemy units first so units ALREADY in firing
                // range claim focus-fire kill budgets before out-of-range rear units.
                da.cmp(&db).then_with(|| a.id.cmp(&b.id))
            });
            let mut lateral_rank_by_id: BTreeMap<u64, usize> = BTreeMap::new();
            {
                let mut ground_lat: Vec<(i32, u64)> = attackers
                    .iter()
                    .filter(|u| !is_aircraft(u.id))
                    .map(|u| {
                        let proj = ((f32::from(u.rx) * perp_x + f32::from(u.ry) * perp_y) * 100.0)
                            .round() as i32;
                        (proj, u.id)
                    })
                    .collect();
                ground_lat.sort();
                for (r, &(_, uid)) in ground_lat.iter().enumerate() {
                    lateral_rank_by_id.insert(uid, r);
                }
            }
            for unit in ordered_attackers {
                // Hold freshly built units at our home staging rally until a
                // compact 4-unit reinforcement pack forms, instead of dripping
                // single tanks across the map 1-by-1 into enemy turrets.
                let home_raid_active = objectives.iter().any(|o| {
                    squads::cell_distance((o.rx, o.ry), stage) <= 16
                });
                if min_wave >= 7
                    && !is_aircraft(unit.id)
                    && (home_reinforcement_count < 4 || home_raid_active)
                    && squads::cell_distance((unit.rx, unit.ry), stage) <= 12
                    && squads::cell_distance((unit.rx, unit.ry), obj_pos) > 26
                    && squads::cell_distance((unit.rx, unit.ry), pack_center) > 18
                    && (home_raid_active
                        || !objectives.iter().any(|o| {
                            squads::cell_distance((unit.rx, unit.ry), (o.rx, o.ry)) <= 16
                        }))
                {
                    let slot = self.zone_spread_post(stage, (unit.id as usize) % 9, 1);
                    if rts.ordered.get(&unit.id).copied()
                        != Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(slot),
                        })
                    {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(slot),
                            command: Command::Guard {
                                entity_id: unit.id,
                                target: Some(TargetKind::Cell(slot.0, slot.1)),
                            },
                        });
                    }
                    continue;
                }
                if is_aircraft(unit.id)
                    && let Some(escort_cell) = lead_ground
                    && lead_ground_dist > 20
                {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(escort_cell),
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(escort_cell),
                        command: Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(escort_cell.0, escort_cell.1)),
                        },
                    });
                    continue;
                }
                let is_ground_unit = self
                    .substrate
                    .entities
                    .get(unit.id)
                    .is_some_and(|e| e.category() != EntityCategory::Aircraft);
                let unit_ground_rank = lateral_rank_by_id.get(&unit.id).copied().unwrap_or(0);

                // Pro PvP Tactical Micro Layer (scaled by RtsAiTier):
                // - Novice: basic AttackMove without focus fire or kiting/rotation.
                // - Standard: concave formation + warhead-counter focus fire.
                // - Pro: full wounded disengage, anti-MC/long-range kiting, Kirov
                //   bomb dodge, and overkill-prevented squad focus fire!
                let (unit_range_leptons, extra_depth, retreat_cell) = self
                    .tactical_unit_profile_and_retreat(
                        unit,
                        attackers,
                        &objectives,
                        rules,
                        now_frame,
                        rts.tier.use_advanced_micro(),
                    );
                if let Some(escape_cell) = retreat_cell {
                    let already_retreating = matches!(
                        rts.ordered.get(&unit.id),
                        Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(prev),
                        }) if squads::cell_distance(*prev, escape_cell) <= 1
                    );
                    if !already_retreating {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: None,
                            post: Some(escape_cell),
                            command: Command::Move {
                                entity_id: unit.id,
                                target_rx: escape_cell.0,
                                target_ry: escape_cell.1,
                            },
                        });
                    }
                    continue;
                }

                // Tank Crush Infantry ("坦克碾压步兵"): AP-cannon crusher tanks
                // (Rhino/Grizzly/Lasher/Apoc) drive directly over crushable enemy
                // infantry instead of stopping at range 5 to plink 25% AP shells!
                if is_ground_unit
                    && let Some((crush_id, crush_cell)) =
                        self.pick_tank_crush_cell(unit, &objectives, rules)
                {
                    let already_crushing = matches!(
                        rts.ordered.get(&unit.id),
                        Some(IssuedOrder {
                            task: IssuedTask::Crush,
                            objective: Some(prev_id),
                            post: Some(prev_post),
                        }) if *prev_id == crush_id
                            && squads::cell_distance(*prev_post, crush_cell) <= 1
                            && self
                                .substrate
                                .entities
                                .get(unit.id)
                                .and_then(|a| a.navigation.nav_com())
                                .is_some()
                    );
                    if !already_crushing {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Crush,
                            objective: Some(crush_id),
                            post: Some(crush_cell),
                            command: Command::Move {
                                entity_id: unit.id,
                                target_rx: crush_cell.0,
                                target_ry: crush_cell.1,
                            },
                        });
                    }
                    continue;
                }

                // Squad Focus Fire when any engageable enemy is within firing
                // range (Standard & Pro tiers).
                if rts.tier.use_focus_fire()
                    && let Some(focus_id) = self.pick_squad_focus_target(
                        unit,
                        unit_range_leptons,
                        &objectives,
                        rules,
                        now_frame,
                        enemy_has_active_heavy_turret,
                        &mut assigned_focus_damage,
                    )
                {
                    let already_shooting_focus = self
                        .substrate
                        .entities
                        .get(unit.id)
                        .is_some_and(|actor| {
                            actor.attack_target.target() == Some(TargetKind::Entity(focus_id))
                                && actor.mission.effective().known() == Some(MissionType::Attack)
                        });
                    if !already_shooting_focus {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Attack,
                            objective: Some(focus_id),
                            post: None,
                            command: Command::Attack {
                                attacker_id: unit.id,
                                target_id: focus_id,
                            },
                        });
                    }
                    continue;
                }

                let currently_fighting_live = self
                    .substrate
                    .entities
                    .get(unit.id)
                    .is_some_and(|actor| {
                        actor.mission.effective().known() == Some(MissionType::Attack)
                            && matches!(
                                actor.attack_target.target(),
                                Some(TargetKind::Entity(tid)) if self.order_actor_admits(tid)
                            )
                    });
                if currently_fighting_live {
                    // Never interrupt an active firing duel with a regroup or
                    // reposition AttackMove that resets the turret/path!
                    continue;
                }

                let enemy_near_unit = objectives.iter().any(|o| {
                    squads::cell_distance((unit.rx, unit.ry), (o.rx, o.ry)) <= 9
                });
                if is_ground_unit
                    && ground_attackers_count >= 3
                    && pack_size >= 2
                    && !enemy_near_unit
                {
                    let siege_units: Vec<&UnitFacts> = attackers
                        .iter()
                        .copied()
                        .filter(|other| {
                            !is_aircraft(other.id)
                                && self
                                    .substrate
                                    .entities
                                    .get(other.id)
                                    .and_then(|a| self.entity_object_type(a, rules))
                                    .is_some_and(|t| {
                                        t.strength <= 220 && t.cost >= 1000 && t.speed <= 5
                                    })
                        })
                        .collect();
                    let unit_is_slow_siege = self
                        .substrate
                        .entities
                        .get(unit.id)
                        .and_then(|a| self.entity_object_type(a, rules))
                        .is_some_and(|t| t.strength <= 220 && t.cost >= 1000 && t.speed <= 5);
                    let siege_outside_home = anchor == (0, 0)
                        || siege_units.iter().any(|other| {
                            squads::cell_distance(anchor, (other.rx, other.ry)) > 16
                        });
                    let unit_past_home = anchor != (0, 0)
                        && squads::cell_distance(anchor, (unit.rx, unit.ry)) > 18;
                    let local_siege_units: Vec<&UnitFacts> = siege_units
                        .iter()
                        .copied()
                        .filter(|other| {
                            squads::cell_distance((unit.rx, unit.ry), (other.rx, other.ry)) <= 28
                                && !(unit_past_home
                                    && siege_outside_home
                                    && squads::cell_distance(anchor, (other.rx, other.ry)) <= 16)
                        })
                        .collect();
                    let active_siege = if !local_siege_units.is_empty() {
                        &local_siege_units
                    } else {
                        &siege_units
                    };
                    let escort_center = if !active_siege.is_empty() {
                        let n = active_siege.len() as u64;
                        let sx = active_siege.iter().map(|u| u64::from(u.rx)).sum::<u64>() / n;
                        let sy = active_siege.iter().map(|u| u64::from(u.ry)).sum::<u64>() / n;
                        (sx as u16, sy as u16)
                    } else {
                        pack_center
                    };
                    let unit_pos = (unit.rx, unit.ry);
                    let obj_pos = (obj.rx, obj.ry);
                    let unit_dist_obj = squads::cell_distance(unit_pos, obj_pos);
                    let pack_dist_obj = squads::cell_distance(escort_center, obj_pos);
                    let unit_dist_pack = squads::cell_distance(unit_pos, escort_center);
                    let min_pack_dist = if !active_siege.is_empty() { 8 } else { 14 };
                    let min_unit_dist = if !active_siege.is_empty() { 6 } else { 10 };
                    if pack_dist_obj >= min_pack_dist && unit_dist_obj >= min_unit_dist {
                        let nearby_allies = attackers
                            .iter()
                            .filter(|other| {
                                other.id != unit.id
                                    && !is_aircraft(other.id)
                                    && squads::cell_distance(unit_pos, (other.rx, other.ry)) <= 5
                            })
                            .count();
                        // Keep fast armor escorting slow T3 siege (`SREF`) instead of
                        // sprinting ahead into Psychic Towers; for homogeneous armor
                        // waves, only pull back solo overextended striders.
                        let overextended_vanguard = if !active_siege.is_empty() {
                            !unit_is_slow_siege
                                && unit_dist_pack >= 4
                                && unit_dist_obj.saturating_add(3) < pack_dist_obj
                        } else {
                            nearby_allies == 0
                                && (6..=12).contains(&unit_dist_pack)
                                && unit_dist_obj.saturating_add(3) < pack_dist_obj
                        };
                        let trailing_straggler =
                            unit_dist_pack > 5 && unit_dist_obj >= pack_dist_obj.saturating_add(2);
                        if overextended_vanguard || trailing_straggler {
                            let regroup_cell = self.zone_spread_post(
                                escort_center,
                                (unit.id as usize) % 9,
                                1,
                            );
                            let close_regroup = matches!(
                                rts.ordered.get(&unit.id),
                                Some(IssuedOrder {
                                    task: IssuedTask::Attack,
                                    objective: None,
                                    post: Some(prev),
                                }) if squads::cell_distance(*prev, regroup_cell) <= 2
                            );
                            if close_regroup {
                                continue;
                            }
                            let cmd = if unit.can_attack_move {
                                Command::AttackMove {
                                    entity_id: unit.id,
                                    target: None,
                                    destination: Some(TargetKind::Cell(
                                        regroup_cell.0,
                                        regroup_cell.1,
                                    )),
                                }
                            } else {
                                Command::Move {
                                    entity_id: unit.id,
                                    target_rx: regroup_cell.0,
                                    target_ry: regroup_cell.1,
                                }
                            };
                            orders.push(PlannedOrder {
                                unit: unit.id,
                                task: IssuedTask::Attack,
                                objective: None,
                                post: Some(regroup_cell),
                                command: cmd,
                            });
                            continue;
                        }
                    }
                }
                let advance_post = if is_ground_unit && ground_attackers_count >= 2 {
                    self.abreast_attack_post(
                        pack_center,
                        (obj.rx, obj.ry),
                        unit_ground_rank,
                        ground_attackers_count,
                        extra_depth,
                    )
                } else {
                    (obj.rx, obj.ry)
                };
                // Once our tight pack reaches firing range (<= 8 cells) of an
                // enemy defense turret or core production building, focus-fire
                // it directly so Prism/Apoc/Rhino balls delete key targets fast.
                let close_structure_focus = !obj.mobile
                    && unit.ground
                    && squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)) <= 8;
                if unit.can_attack_move && !close_structure_focus {
                    let still_moving = self
                        .substrate
                        .entities
                        .get(unit.id)
                        .and_then(|a| a.navigation.nav_com())
                        .is_some();
                    let already_advancing_near = still_moving
                        && matches!(
                            rts.ordered.get(&unit.id),
                            Some(IssuedOrder {
                                task: IssuedTask::Attack,
                                objective: Some(prev_obj),
                                post: Some(prev_post),
                            }) if (*prev_obj == obj.id
                                && squads::cell_distance(*prev_post, advance_post) <= 3)
                                || squads::cell_distance(*prev_post, advance_post) <= 4
                        );
                    if already_advancing_near {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: Some(obj.id),
                        post: Some(advance_post),
                        command: Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(advance_post.0, advance_post.1)),
                        },
                    });
                } else {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Attack,
                            objective: Some(obj.id),
                            post: None,
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: Some(obj.id),
                        post: None,
                        command: Command::Attack {
                            attacker_id: unit.id,
                            target_id: obj.id,
                        },
                    });
                }
            }
        } else {
            for (rank, unit) in attackers.iter().enumerate() {
                // Pack staging units tightly (spacing 1 cell) so waves form a
                // compact, dense ball rather than a wide loose cloud.
                let post = self.zone_spread_post(stage, rank, 1);
                let dist = squads::cell_distance((unit.rx, unit.ry), stage);
                if dist <= 3 {
                    if rts.ordered.get(&unit.id).copied()
                        == Some(IssuedOrder {
                            task: IssuedTask::Guard,
                            objective: None,
                            post: Some(post),
                        })
                    {
                        continue;
                    }
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Guard,
                        objective: None,
                        post: Some(post),
                        command: Command::Guard {
                            entity_id: unit.id,
                            target: Some(TargetKind::Cell(post.0, post.1)),
                        },
                    });
                    continue;
                }
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Attack,
                        objective: None,
                        post: Some(post),
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Attack,
                    objective: None,
                    post: Some(post),
                    command: if unit.can_attack_move {
                        // Travel to the staging cell under arms: the column
                        // shoots back instead of eating fire while walking.
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(post.0, post.1)),
                        }
                    } else {
                        Command::Move {
                            entity_id: unit.id,
                            target_rx: post.0,
                            target_ry: post.1,
                        }
                    },
                });
            }
        }
        (launched, target)
    }

    fn planned_staging_cell(
        &self,
        anchor: (u16, u16),
        attackers: &[&UnitFacts],
        objective: Option<&RtsObjective>,
    ) -> (u16, u16) {
        if anchor != (0, 0) {
            if let Some(obj) = objective {
                let dx = i32::from(obj.rx) - i32::from(anchor.0);
                let dy = i32::from(obj.ry) - i32::from(anchor.1);
                let dist = dx.abs().max(dy.abs()).max(1);
                let step = if attackers.len() >= 6 {
                    dist.min(3)
                } else {
                    dist.min(6)
                };
                let sx = i32::from(anchor.0) + (dx * step) / dist;
                let sy = i32::from(anchor.1) + (dy * step) / dist;
                if let (Ok(rx), Ok(ry)) = (i16::try_from(sx), i16::try_from(sy))
                    && self.map_cell_in_bounds((rx, ry))
                {
                    return (rx as u16, ry as u16);
                }
            }
            return anchor;
        }
        let n = attackers.len() as u64;
        let sx = attackers.iter().map(|u| u64::from(u.rx)).sum::<u64>() / n.max(1);
        let sy = attackers.iter().map(|u| u64::from(u.ry)).sum::<u64>() / n.max(1);
        (sx as u16, sy as u16)
    }

    fn rts_owner_is_neutral_or_passive(&self, house_id: InternedId) -> bool {
        if self.houses.get(&house_id).is_none_or(|house| {
            house.is_defeated()
                || house.multiplay_passive()
                || house.is_to_die()
                || house.has_lost()
        }) {
            return true;
        }
        matches!(
            self.interner.resolve(house_id).to_ascii_lowercase().as_str(),
            "neutral" | "special" | "civilian"
        )
    }

    fn rts_enemy_objectives(
        &self,
        owner: InternedId,
        rules: &RuleSet,
        group_has_aa: bool,
        attackers: &[&UnitFacts],
    ) -> Vec<RtsObjective> {
        let count = attackers.len() as u64;
        let x = attackers.iter().map(|unit| u64::from(unit.rx)).sum::<u64>() / count.max(1);
        let y = attackers.iter().map(|unit| u64::from(unit.ry)).sum::<u64>() / count.max(1);
        let centre = (x as u16, y as u16);
        let mut raw = Vec::new();
        let mut house_nearest: std::collections::BTreeMap<InternedId, u32> =
            std::collections::BTreeMap::new();
        let mut house_fort_penalty: std::collections::BTreeMap<InternedId, u32> =
            std::collections::BTreeMap::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() == owner
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit
                        | EntityCategory::Infantry
                        | EntityCategory::Aircraft
                        | EntityCategory::Structure
                )
                || !self.order_actor_admits(id)
                || self
                    .house_alliances
                    .is_allied(&self.interner, owner, actor.owner())
                || self.rts_owner_is_neutral_or_passive(actor.owner())
            {
                continue;
            }
            if let Some(ty) = self.entity_object_type(actor, rules)
                && (is_transient_script_aircraft(ty) || ty.agent)
            {
                continue;
            }
            let point = (actor.position.rx(), actor.position.ry());
            if !self.map_cell_in_bounds((point.0 as i16, point.1 as i16)) {
                continue;
            }
            if self.is_campaign_mode()
                && (self.campaign_protected_entity(id)
                    || !self.fog.is_cell_revealed(owner, point.0, point.1))
            {
                continue;
            }
            let dist = squads::cell_distance(centre, point);
            if actor.category() == EntityCategory::Structure {
                house_nearest
                    .entry(actor.owner())
                    .and_modify(|best| *best = (*best).min(dist))
                    .or_insert(dist);
                if let Some(ty) = self.entity_object_type(actor, rules) {
                    let fort = if ty.id.eq_ignore_ascii_case("YAPSYT") {
                        12_u32
                    } else if ty.id.eq_ignore_ascii_case("GTGCAN") {
                        10
                    } else if ty.id.eq_ignore_ascii_case("ATESLA")
                        || ty.id.eq_ignore_ascii_case("TESLA")
                    {
                        6
                    } else if ty.id.eq_ignore_ascii_case("NATBNK")
                        || ty.id.eq_ignore_ascii_case("NABNKR")
                    {
                        5
                    } else if is_defense_turret(rules, ty) {
                        3
                    } else if actor.passenger_role().occupants().count() > 0 {
                        4
                    } else {
                        0
                    };
                    if fort > 0 {
                        let entry = house_fort_penalty.entry(actor.owner()).or_default();
                        *entry = (*entry).saturating_add(fort).min(120);
                    }
                }
            }
            raw.push((
                actor.owner(),
                actor.is_harvester(),
                RtsObjective {
                    id,
                    rx: point.0,
                    ry: point.1,
                    airborne: self.is_airborne_entity(actor, rules),
                    mobile: actor.category() != EntityCategory::Structure,
                    outer_threat: false,
                },
            ));
        }
        // In multi-opponent games (1v3/FFA), defeat the softest/closest
        // neighbor first instead of slamming straight into a heavily fortified
        // Yuri Psychic-Tower / Tank-Bunker meatgrinder.
        let focus_house = house_nearest
            .iter()
            .min_by_key(|&(&house, &dist)| {
                let pen = house_fort_penalty.get(&house).copied().unwrap_or(0);
                (dist.saturating_add(pen), dist, house)
            })
            .map(|(&house, _)| house);
        let mut house_front_dist: BTreeMap<InternedId, u32> = BTreeMap::new();
        let mut classified: Vec<(InternedId, bool, RtsObjective, u8, u32)> = raw
            .into_iter()
            .map(|(enemy_house, harvester, objective)| {
                let dist = squads::cell_distance(centre, (objective.rx, objective.ry));
                let tier = self.classify_objective_threat(rules, objective.id, group_has_aa);
                if !harvester && tier <= 4 {
                    let entry = house_front_dist.entry(enemy_house).or_insert(dist);
                    *entry = (*entry).min(dist);
                }
                (enemy_house, harvester, objective, tier, dist)
            })
            .collect();
        for (enemy_house, harvester, objective, tier, dist) in &mut classified {
            let front_dist = house_front_dist.get(enemy_house).copied().unwrap_or(*dist);
            let near_intercept = *tier <= 1 && *dist <= 16;
            let in_outer_belt =
                !*harvester && *tier <= 4 && *dist <= front_dist.saturating_add(9);
            objective.outer_threat = near_intercept || (in_outer_belt && *tier <= 3);
        }
        classified.sort_by_key(|(enemy_house, harvester, objective, tier, dist)| {
            let unattackable_air = *tier >= 6;
            let non_focus_far = *dist > 14 && focus_house.is_some_and(|fh| *enemy_house != fh);
            let effective_tier = if *harvester && *dist <= 4 { 2 } else { *tier };
            // Clear immediate frontline defenders/turrets within 8 cells first;
            // once inside the enemy base, group by 5-cell bands so the deathball
            // prioritizes ConYard / War Factories / Refineries over random walls.
            let dist_band = if *dist <= 8 { *dist / 3 } else { 2 + (*dist - 6) / 5 };
            (
                unattackable_air,
                objective.airborne,
                non_focus_far,
                dist_band,
                effective_tier,
                *dist,
                !objective.mobile,
                objective.id,
            )
        });
        if !group_has_aa {
            classified.retain(|(_, _, _, tier, _)| *tier < 6);
        }
        classified.truncate(MAX_ATTACK_OBJECTIVES);
        classified.into_iter().map(|(_, _, obj, _, _)| obj).collect()
    }

    fn abreast_attack_post(
        &self,
        pack_center: (u16, u16),
        target: (u16, u16),
        rank: usize,
        total: usize,
        extra_depth: f32,
    ) -> (u16, u16) {
        // Wide concave PvP firing arc (up to 10 wide with slight inward wing
        // curve + combined-arms depth layering) so ALL frontline armor fires
        // simultaneously while fragile long-range siege stays safely behind.
        let cols = total.clamp(1, 10);
        let col = rank % cols;
        let row = rank / cols;
        let half = (cols as f32 - 1.0) * 0.5;
        let lateral = (col as f32 - half) * 1.25;
        let wing_ratio = if half > 0.5 {
            ((col as f32 - half).abs() / half).min(1.0)
        } else {
            0.0
        };
        let concave_forward = wing_ratio * wing_ratio * 1.25;
        let depth_back = (2.0 + (row as f32) * 1.25 + extra_depth - concave_forward).max(1.5);
        let dx = f32::from(target.0) - f32::from(pack_center.0);
        let dy = f32::from(target.1) - f32::from(pack_center.1);
        let len = dx.hypot(dy).max(1.0);
        let fx = dx / len;
        let fy = dy / len;
        let px = -fy;
        let py = fx;
        let sx = (f32::from(target.0) + px * lateral - fx * depth_back).round() as i16;
        let sy = (f32::from(target.1) + py * lateral - fy * depth_back).round() as i16;
        if sx >= 0
            && sy >= 0
            && self.is_passable_ground_cell((sx as u16, sy as u16))
        {
            (sx as u16, sy as u16)
        } else {
            target
        }
    }

    /// Compute a unit's effective weapon range (leptons), combined-arms formation
    /// depth, and optional pro-PvP retreat/kite cell (wounded tank pull-back
    /// behind healthy allies during reload, or fragile long-range kiting).
    fn tactical_unit_profile_and_retreat(
        &self,
        unit: &UnitFacts,
        allies: &[&UnitFacts],
        objectives: &[RtsObjective],
        rules: &RuleSet,
        now_frame: i32,
        advanced_micro: bool,
    ) -> (i64, f32, Option<(u16, u16)>) {
        let Some(actor) = self.substrate.entities.get(unit.id) else {
            return (5 * 256, 0.0, None);
        };
        let Some(ty) = self.entity_object_type(actor, rules) else {
            return (5 * 256, 0.0, None);
        };
        let range_leptons = (0..ty.weapon_record_count())
            .filter_map(|idx| ty.weapon_at(idx).and_then(|n| rules.weapon(n)))
            .map(|w| i64::from(w.range_leptons).clamp(256, 14 * 256))
            .max()
            .unwrap_or(5 * 256);
        let range_cells = ((range_leptons + 128) / 256) as u32;
        let is_vehicle = actor.category() == EntityCategory::Unit;
        let is_mind_ctrl = is_mind_controller(rules, ty);
        let is_fragile_long = is_vehicle && ty.strength <= 220 && range_cells >= 7;
        let extra_depth = if is_fragile_long || is_mind_ctrl {
            3.5
        } else if is_vehicle && ty.strength < 290 {
            1.5
        } else {
            0.0
        };
        if !advanced_micro || !is_vehicle || ty.strength <= 0 {
            return (range_leptons, extra_depth, None);
        }
        let max_hp = ty.strength.max(1);
        let hp_pct = (unit.health * 100) / max_hp;
        let rearm_rem = actor.seldom.rearm_timer.remaining(now_frame);
        let unit_pos = (unit.rx, unit.ry);

        // -1) Kirov bomb dodge ("躲基洛夫轰炸"): non-AA ground vehicles sitting
        //     directly underneath an enemy heavy bomber (`ZEP`, HP >= 1000) step
        //     4 cells out from under its drop zone instead of eating free bombs!
        if !unit.anti_air && ty.speed >= 5 {
            let overhead_bomber = objectives
                .iter()
                .filter(|o| o.airborne)
                .filter_map(|o| {
                    let e_actor = self.substrate.entities.get(o.id)?;
                    let e_ty = self.entity_object_type(e_actor, rules)?;
                    if e_ty.strength < 1000 {
                        return None;
                    }
                    let dx = i64::from(unit_pos.0) - i64::from(o.rx);
                    let dy = i64::from(unit_pos.1) - i64::from(o.ry);
                    let d2 = dx * dx + dy * dy;
                    (d2 <= 3 * 3).then_some((d2, (o.rx, o.ry)))
                })
                .min_by_key(|&(d2, _)| d2);
            if let Some((_, bomber_pos)) = overhead_bomber {
                if let Some(cell) = self.step_away_cell(unit_pos, bomber_pos, 4) {
                    return (range_leptons, extra_depth, Some(cell));
                }
            }
        }

        // Find nearest threatening non-infantry enemy (vehicle or defense turret) near us.
        // Tanks crush infantry rather than retreating from them!
        let nearest_threat = objectives
            .iter()
            .filter(|o| {
                o.outer_threat
                    && !o.airborne
                    && self
                        .substrate
                        .entities
                        .get(o.id)
                        .is_some_and(|e| e.category() != EntityCategory::Infantry)
            })
            .map(|o| {
                let dx = i64::from(unit_pos.0) - i64::from(o.rx);
                let dy = i64::from(unit_pos.1) - i64::from(o.ry);
                ((dx * dx + dy * dy), (o.rx, o.ry))
            })
            .min_by_key(|&(d2, _)| d2);
        let Some((threat_d2, threat_pos)) = nearest_threat else {
            return (range_leptons, extra_depth, None);
        };

        // 0) Anti-Mind-Control standoff kiting ("反心控拉扯"): BOTH Masterminds
        //    (`MIND`, Range=7) AND Psychic Towers (`YAPSYT`, Range=7)! Any
        //    mind-controllable long-range unit (SREF/MGTK/V3/TELE, range >= 7)
        //    steps back outside range 7-8 so it snipes them without being stolen!
        if !ty.immune_to_psionics && range_cells >= 7 && !is_mind_ctrl {
            let nearest_mc = objectives
                .iter()
                .filter(|o| !o.airborne)
                .filter_map(|o| {
                    let e_actor = self.substrate.entities.get(o.id)?;
                    let e_ty = self.entity_object_type(e_actor, rules)?;
                    let is_mc_threat = is_mind_controller(rules, e_ty)
                        || e_ty.id.eq_ignore_ascii_case("YAPSYT");
                    if !is_mc_threat {
                        return None;
                    }
                    let dx = i64::from(unit_pos.0) - i64::from(o.rx);
                    let dy = i64::from(unit_pos.1) - i64::from(o.ry);
                    Some((dx * dx + dy * dy, (o.rx, o.ry)))
                })
                .min_by_key(|&(d2, _)| d2);
            if let Some((mc_d2, mc_pos)) = nearest_mc
                && mc_d2 <= 8 * 8
                && (mc_d2 <= 7 * 7 || rearm_rem >= 6)
            {
                if let Some(cell) = self.step_away_cell(unit_pos, mc_pos, 4) {
                    return (range_leptons, extra_depth, Some(cell));
                }
            }
        }

        // 1) Wounded armor rotation ("残血拉出敌方射程脱仇恨"): strictly during
        //    long weapon reload (`rearm_rem >= 18`) when healthy allies are right
        //    beside us to absorb fire — NEVER cancel an imminent shot or dance
        //    back-and-forth without shooting!
        let disengage_d2 = ((range_cells + 2).max(7) as i64).pow(2);
        let wounded_pullback = ty.cost >= 500
            && ty.speed >= 5
            && hp_pct < 32
            && threat_d2 < disengage_d2
            && rearm_rem >= 18;
        if wounded_pullback {
            let mut healthier_nearby = 0usize;
            for ally in allies {
                if ally.id == unit.id {
                    continue;
                }
                let Some(a_ent) = self.substrate.entities.get(ally.id) else {
                    continue;
                };
                if a_ent.category() != EntityCategory::Unit {
                    continue;
                }
                let a_max = self
                    .entity_object_type(a_ent, rules)
                    .map_or(300, |t| t.strength.max(1));
                let a_pct = (ally.health * 100) / a_max;
                if a_pct >= 55 && squads::cell_distance(unit_pos, (ally.rx, ally.ry)) <= 9 {
                    healthier_nearby += 1;
                }
            }
            if healthier_nearby >= 2 {
                if let Some(cell) = self.step_away_cell(unit_pos, threat_pos, 4) {
                    return (range_leptons, extra_depth, Some(cell));
                }
            }
        }

        // 2) Long-range fragile kiting ("长手风筝"): Prism/Magnetron/V3/Mirage
        //    stutter-step 3 cells back strictly during reload cooldown whenever
        //    enemy armor closes inside their standoff zone.
        let min_standoff = range_cells.saturating_sub(2).max(4) as i64;
        if is_fragile_long && rearm_rem >= 18 && threat_d2 <= min_standoff * min_standoff {
            if let Some(cell) = self.step_away_cell(unit_pos, threat_pos, 3) {
                return (range_leptons, extra_depth, Some(cell));
            }
        }

        (range_leptons, extra_depth, None)
    }

    fn is_passable_ground_cell(&self, cell: (u16, u16)) -> bool {
        if !self.map_cell_in_bounds((cell.0 as i16, cell.1 as i16)) {
            return false;
        }
        if let Some(terrain) = self.resolved_terrain()
            && let Some(tc) = terrain.cell(cell.0, cell.1)
        {
            use crate::rules::terrain_rules::LandType;
            let lt = tc.land_type;
            if (lt == LandType::Water.as_index()
                || lt == LandType::Rock.as_index()
                || lt == LandType::Wall.as_index())
                && !tc.bridge_facts.has_structural_bridge()
            {
                return false;
            }
        }
        !self
            .cell_objects(cell, MovementLayer::Ground)
            .any(|member| match member {
                CellObjectMember::Entity(id) => self
                    .substrate
                    .entities
                    .get(id)
                    .is_some_and(|e| e.category() == EntityCategory::Structure),
                _ => false,
            })
    }

    fn step_away_cell(
        &self,
        from: (u16, u16),
        threat: (u16, u16),
        steps: i32,
    ) -> Option<(u16, u16)> {
        let dx = i32::from(from.0) - i32::from(threat.0);
        let dy = i32::from(from.1) - i32::from(threat.1);
        let len = (dx as f32).hypot(dy as f32).max(1.0);
        let ux = (dx as f32) / len;
        let uy = (dy as f32) / len;
        // Try straight away first, then angled flanks so tanks never reverse
        // into cliffs, water, or friendly base buildings!
        const ANGLES: [(f32, f32); 5] = [
            (1.0, 0.0),          // 0 deg
            (0.819, 0.574),      // +35 deg
            (0.819, -0.574),     // -35 deg
            (0.342, 0.940),      // +70 deg
            (0.342, -0.940),     // -70 deg
        ];
        for (cos_a, sin_a) in ANGLES {
            let rx_dir = ux * cos_a - uy * sin_a;
            let ry_dir = ux * sin_a + uy * cos_a;
            for dist in (2..=steps).rev() {
                let tx = (f32::from(from.0) + rx_dir * (dist as f32)).round() as i16;
                let ty = (f32::from(from.1) + ry_dir * (dist as f32)).round() as i16;
                if tx >= 0 && ty >= 0 && self.is_passable_ground_cell((tx as u16, ty as u16)) {
                    return Some((tx as u16, ty as u16));
                }
            }
        }
        None
    }

    /// True if `unit` is a crusher tank whose primary weapon is anti-armor
    /// (inefficient AP cannon vs infantry, so crushing is vastly faster & deadlier).
    fn unit_prefers_crushing_infantry(&self, unit_ty: &ObjectType, rules: &RuleSet) -> bool {
        if !unit_ty.crusher || is_mind_controller(rules, unit_ty) {
            return false;
        }
        let none_armor = crate::rules::armor::armor_index("none");
        let mut best_vs_inf = 0.0_f64;
        for idx in 0..unit_ty.weapon_record_count() {
            let Some(w_name) = unit_ty.weapon_at(idx) else {
                continue;
            };
            let Some(w) = rules.weapon(w_name) else {
                continue;
            };
            if let Some(wh) = rules.weapon_warhead(w) {
                let inter = wh.interaction(none_armor);
                if inter.can_fire() {
                    let mult = f64::from_bits(inter.multiplier().bits());
                    if mult > best_vs_inf {
                        best_vs_inf = mult;
                    }
                }
            }
        }
        // AP tank cannons have 25%-40% Verses vs None infantry; Gatling/Flak/
        // Tesla/Prism/Mirage have >= 75% and kill faster from safe range.
        best_vs_inf <= 0.45
    }

    fn crush_drive_through_cell(&self, tank_pos: (u16, u16), inf_pos: (u16, u16)) -> (u16, u16) {
        let dx = (i32::from(inf_pos.0) - i32::from(tank_pos.0)).signum();
        let dy = (i32::from(inf_pos.1) - i32::from(tank_pos.1)).signum();
        let beyond_x = i32::from(inf_pos.0) + dx;
        let beyond_y = i32::from(inf_pos.1) + dy;
        if beyond_x >= 0
            && beyond_y >= 0
            && self.is_passable_ground_cell((beyond_x as u16, beyond_y as u16))
        {
            (beyond_x as u16, beyond_y as u16)
        } else {
            inf_pos
        }
    }

    /// Evaluate whether `unit` should drive directly over a single known threat
    /// (used by `plan_defense` and `plan_guard` to crush incoming GI/Conscript/Engineer rushes).
    fn pick_tank_crush_cell_for_target(
        &self,
        unit: &UnitFacts,
        target_id: u64,
        rules: &RuleSet,
    ) -> Option<(u64, (u16, u16))> {
        let actor = self.substrate.entities.get(unit.id)?;
        if actor.category() != EntityCategory::Unit {
            return None;
        }
        let unit_ty = self.entity_object_type(actor, rules)?;
        if !self.unit_prefers_crushing_infantry(unit_ty, rules) {
            return None;
        }
        let e_actor = self.substrate.entities.get(target_id)?;
        if e_actor.category() != EntityCategory::Infantry
            || !self.order_actor_admits(target_id)
            || (self.is_campaign_mode() && self.campaign_protected_entity(target_id))
        {
            return None;
        }
        let e_ty = self.entity_object_type(e_actor, rules)?;
        let crushable_now = if e_actor.is_fully_deployed() {
            e_ty.deployed_crushable
        } else {
            e_ty.crushable
        };
        if !crushable_now
            || e_ty.explodes
            || (is_mind_controller(rules, e_ty) && !unit_ty.immune_to_psionics)
        {
            return None;
        }
        let tank_pos = (unit.rx, unit.ry);
        let inf_pos = (e_actor.position.rx(), e_actor.position.ry());
        let dist = squads::cell_distance(tank_pos, inf_pos);
        let max_dist = if unit_ty.speed >= 5 { 4 } else { 3 };
        if dist > max_dist {
            return None;
        }
        // Never suicide-dive into ANY enemy tank screen, turret, or mind controller
        // (including cross-faction allies in FFA/1v3) just to crush one infantryman.
        let unit_owner = actor.owner();
        let dangerous_escort_near = self.substrate.entities.values().any(|other| {
            let oid = other.stable_id();
            oid != target_id
                && other.owner() != unit_owner
                && self.order_actor_admits(oid)
                && !self.house_alliances.is_allied(&self.interner, unit_owner, other.owner())
                && self.houses.get(&other.owner()).is_none_or(|h| !h.is_defeated() && !h.multiplay_passive())
                && matches!(
                    other.category(),
                    EntityCategory::Unit | EntityCategory::Infantry | EntityCategory::Structure
                )
                && squads::cell_distance(inf_pos, (other.position.rx(), other.position.ry())) <= 11
                && self.entity_object_type(other, rules).is_some_and(|oty| {
                    other.category() == EntityCategory::Unit
                        || (other.category() == EntityCategory::Structure
                            && (is_defense_turret(rules, oty)
                                || other.passenger_role().occupants().count() > 0))
                        || (is_mind_controller(rules, oty) && !unit_ty.immune_to_psionics)
                })
        });
        if dangerous_escort_near && dist > 2 {
            return None;
        }
        if !self.is_passable_ground_cell(inf_pos) {
            return None;
        }
        Some((target_id, self.crush_drive_through_cell(tank_pos, inf_pos)))
    }

    /// Pick a nearby crushable enemy infantry for an attacking crusher tank to
    /// run over immediately instead of plinking 25% AP shells from range 5.
    fn pick_tank_crush_cell(
        &self,
        unit: &UnitFacts,
        objectives: &[RtsObjective],
        rules: &RuleSet,
    ) -> Option<(u64, (u16, u16))> {
        let actor = self.substrate.entities.get(unit.id)?;
        if actor.category() != EntityCategory::Unit {
            return None;
        }
        let unit_ty = self.entity_object_type(actor, rules)?;
        if !self.unit_prefers_crushing_infantry(unit_ty, rules) {
            return None;
        }
        let tank_pos = (unit.rx, unit.ry);
        let max_dist = if unit_ty.speed >= 5 { 6 } else { 3 };
        // If an enemy heavy tank or Mastermind is dueling us right next door
        // (<= 5 cells), only crush infantry that is directly in our path (<= 3 cells).
        let heavy_armor_close = objectives.iter().any(|o| {
            !o.airborne
                && squads::cell_distance(tank_pos, (o.rx, o.ry)) <= 5
                && self.substrate.entities.get(o.id).is_some_and(|e| {
                    e.category() == EntityCategory::Unit
                        && self
                            .entity_object_type(e, rules)
                            .is_some_and(|t| t.cost >= 600 || is_mind_controller(rules, t))
                })
        });
        let eff_max = if heavy_armor_close { max_dist.min(3) } else { max_dist };

        let mut best: Option<(u32, u64, (u16, u16))> = None;
        for obj in objectives {
            if obj.airborne || !obj.mobile {
                continue;
            }
            let dist = squads::cell_distance(tank_pos, (obj.rx, obj.ry));
            if dist > eff_max {
                continue;
            }
            let Some(e_actor) = self.substrate.entities.get(obj.id) else {
                continue;
            };
            if e_actor.category() != EntityCategory::Infantry {
                continue;
            }
            let Some(e_ty) = self.entity_object_type(e_actor, rules) else {
                continue;
            };
            let crushable_now = if e_actor.is_fully_deployed() {
                e_ty.deployed_crushable
            } else {
                e_ty.crushable
            };
            if !crushable_now
                || e_ty.explodes
                || (is_mind_controller(rules, e_ty) && !unit_ty.immune_to_psionics)
            {
                continue;
            }
            if e_ty.id.eq_ignore_ascii_case("DESO") && e_actor.is_fully_deployed() && dist > 3 {
                continue;
            }
            if !self.is_passable_ground_cell((obj.rx, obj.ry)) {
                continue;
            }
            let mc_near = !unit_ty.immune_to_psionics
                && objectives.iter().any(|o| {
                    o.id != obj.id
                        && !o.airborne
                        && (squads::cell_distance((obj.rx, obj.ry), (o.rx, o.ry)) <= 10
                            || squads::cell_distance(tank_pos, (o.rx, o.ry)) <= 10)
                        && self
                            .substrate
                            .entities
                            .get(o.id)
                            .and_then(|oe| self.entity_object_type(oe, rules))
                            .is_some_and(|t| is_mind_controller(rules, t))
                });
            if mc_near {
                continue;
            }
            let escort_near = objectives.iter().any(|o| {
                o.id != obj.id
                    && !o.airborne
                    && squads::cell_distance((obj.rx, obj.ry), (o.rx, o.ry)) <= 8
                    && self.substrate.entities.get(o.id).is_some_and(|oe| {
                        oe.category() == EntityCategory::Unit
                            || (!o.mobile
                                && self.entity_object_type(oe, rules).is_some_and(|t| {
                                    is_defense_turret(rules, t)
                                        || oe.passenger_role().occupants().count() > 0
                                }))
                    })
            });
            if escort_near && dist > 1 {
                continue;
            }
            if best.is_none_or(|(bd, _, _)| dist < bd) {
                best = Some((dist, obj.id, (obj.rx, obj.ry)));
            }
        }
        let (_, inf_id, inf_pos) = best?;
        Some((inf_id, self.crush_drive_through_cell(tank_pos, inf_pos)))
    }

    /// Squad-level focus-fire selector ("齐射集火秒车 + 防溢出 + 兵种克制"):
    /// uses TRUE Euclidean weapon range so units immediately shoot reachable
    /// enemies and only in-range shooters claim a target's kill budget!
    fn pick_squad_focus_target(
        &self,
        unit: &UnitFacts,
        unit_range_leptons: i64,
        objectives: &[RtsObjective],
        rules: &RuleSet,
        now_frame: i32,
        enemy_has_heavy_turret: bool,
        assigned_focus_damage: &mut BTreeMap<u64, i32>,
    ) -> Option<u64> {
        let actor = self.substrate.entities.get(unit.id)?;
        let unit_ty = self.entity_object_type(actor, rules)?;
        let unit_pos = (unit.rx, unit.ry);
        // True Euclidean firing range squared (in leptons^2) + tight engage envelope.
        let fire_range_sq = unit_range_leptons * unit_range_leptons;
        let engage_leptons = unit_range_leptons + 256; // +1.0 cell close-in
        let engage_range_sq = engage_leptons * engage_leptons;
        let turret_leptons = unit_range_leptons + 512; // +2.0 cells for turrets
        let turret_range_sq = turret_leptons * turret_leptons;
        let current_target_id = if actor.mission.effective().known() == Some(MissionType::Attack) {
            match actor.attack_target.target() {
                Some(TargetKind::Entity(id)) => Some(id),
                _ => None,
            }
        } else {
            None
        };
        let is_mind_ctrl = is_mind_controller(rules, unit_ty);
        let is_locomotor_weapon = (0..unit_ty.weapon_record_count()).any(|i| {
            unit_ty
                .weapon_at(i)
                .and_then(|n| rules.weapon(n))
                .and_then(|w| rules.weapon_warhead(w))
                .is_some_and(|wh| wh.is_locomotor)
        });
        let unit_volley = unit.damage.max(35);
        let ready_soon = actor.seldom.rearm_timer.remaining(now_frame) <= 25;

        let mut best: Option<(i32, bool, u64)> = None;
        for obj in objectives {
            if obj.airborne {
                if !unit.anti_air {
                    continue;
                }
            } else if !unit.ground {
                continue;
            }
            let dx_l = (i64::from(unit_pos.0) - i64::from(obj.rx)) * 256;
            let dy_l = (i64::from(unit_pos.1) - i64::from(obj.ry)) * 256;
            let dist_sq_l = dx_l * dx_l + dy_l * dy_l;
            let Some(e_actor) = self.substrate.entities.get(obj.id) else {
                continue;
            };
            let Some(e_ty) = self.entity_object_type(e_actor, rules) else {
                continue;
            };
            let e_open_topped_loaded = obj.mobile
                && e_ty.open_topped
                && e_actor
                    .passenger_role()
                    .cargo()
                    .is_some_and(|cargo| !cargo.passengers().is_empty());
            let e_is_garrisoned = !obj.mobile && e_actor.passenger_role().occupants().count() > 0;
            let e_is_turret = !obj.mobile && (is_defense_turret(rules, e_ty) || e_is_garrisoned);
            let e_is_mc = is_mind_controller(rules, e_ty) || e_ty.id.eq_ignore_ascii_case("YAPSYT");
            let max_reach_sq = if e_is_turret || e_is_mc || obj.airborne {
                turret_range_sq
            } else {
                engage_range_sq
            };
            if dist_sq_l > max_reach_sq {
                continue;
            }
            if is_mind_ctrl
                && (e_actor.category() == EntityCategory::Structure || e_ty.immune_to_psionics)
            {
                continue;
            }
            if is_locomotor_weapon && e_actor.category() == EntityCategory::Infantry {
                continue;
            }

            // Data-driven warhead-vs-armor effectiveness directly from rulesmd.ini:
            // filters out immune targets (e.g. Dogs/SEALs/Virus vs Tanks, Drones vs
            // Buildings) and naturally scores optimal hard counters for ANY random mix!
            // Note: inspect all weapons for `unit_ty.deployer` (e.g. Guardian GI `GGI`)
            // so it can acquire enemy Air (`ZEP`/`JUMPJET`) & Heavy Armor and auto-deploy!
            let target_armor = crate::rules::armor::armor_index(&e_ty.armor);
            let mut can_hurt = is_mind_ctrl || is_locomotor_weapon;
            let mut best_verses = if is_mind_ctrl || is_locomotor_weapon {
                1.0_f64
            } else {
                0.0_f64
            };
            if !can_hurt {
                for idx in 0..unit_ty.weapon_record_count() {
                    let Some(w_name) = unit_ty.weapon_at(idx) else {
                        continue;
                    };
                    let Some(w) = rules.weapon(w_name) else {
                        continue;
                    };
                    if w.area_fire && unit_ty.id.eq_ignore_ascii_case("DESO") {
                        continue;
                    }
                    let proj_ok = match rules.weapon_projectile(w) {
                        Some(p) => {
                            if obj.airborne {
                                p.aa
                            } else {
                                p.ag
                            }
                        }
                        None => !obj.airborne,
                    };
                    if !proj_ok {
                        continue;
                    }
                    if let Some(wh) = rules.weapon_warhead(w) {
                        let inter = wh.interaction(target_armor);
                        let mult = f64::from_bits(inter.multiplier().bits());
                        if inter.can_fire() && mult > 0.01 {
                            can_hurt = true;
                            if mult > best_verses {
                                best_verses = mult;
                            }
                        }
                    } else {
                        can_hurt = true;
                        best_verses = best_verses.max(1.0);
                    }
                }
            }
            if !can_hurt {
                continue;
            }

            let in_fire_range = dist_sq_l <= fire_range_sq;
            let dist_cells = ((dist_sq_l as f64).sqrt() / 256.0).round() as i32;
            let e_hp = e_actor.health.current().max(1);
            let e_max = e_ty.strength.max(e_hp);
            let hp_pct = (e_hp * 100 / e_max).clamp(0, 100);

            // Base threat value: Masterminds / Yuri Prime are #1 priority (killing
            // them instantly frees every stolen ally!), followed by active enemy
            // aircraft (Kirovs/Discs/Rocketeers for AA units), lethal turrets &
            // enemy-garrisoned buildings, and fragile high-DPS killers.
            let base_threat: i32 = if e_ty.id.eq_ignore_ascii_case("MIND")
                || e_ty.id.eq_ignore_ascii_case("YURIPR")
            {
                4800
            } else if e_ty.id.eq_ignore_ascii_case("YAPSYT") {
                4500
            } else if e_open_topped_loaded {
                // Loaded Battle Fortresses / open-topped IFVs shred armies while moving:
                // focus-fire them down immediately!
                4100
            } else if e_ty.id.eq_ignore_ascii_case("DRON") {
                // Terror Drones kill heavy tanks in seconds if not deleted first!
                3800
            } else if obj.airborne {
                if e_max >= 500 {
                    3600
                } else {
                    2500
                }
            } else if e_ty.id.eq_ignore_ascii_case("YURI") {
                3200
            } else if e_is_turret {
                if e_ty.id.eq_ignore_ascii_case("ATESLA")
                    || e_ty.id.eq_ignore_ascii_case("TESLA")
                    || e_ty.id.eq_ignore_ascii_case("YAPSYT")
                    || e_ty.id.eq_ignore_ascii_case("GTGCAN")
                {
                    2900
                } else if e_is_garrisoned {
                    // Enemy-occupied Battle Bunkers & civilian skyscrapers shred
                    // approaching squads: prioritize cracking them with heavy fire.
                    if unit_ty.cost >= 450 || unit.damage >= 40 || best_verses >= 0.75 {
                        3400
                    } else {
                        2400
                    }
                } else {
                    1850
                }
            } else if !obj.mobile {
                if enemy_has_heavy_turret && e_ty.power > 0 {
                    1450
                } else if e_ty.build_const_eligible() || e_ty.factory_type().is_some() {
                    700
                } else {
                    400
                }
            } else if e_ty.id.eq_ignore_ascii_case("SREF")
                || e_ty.id.eq_ignore_ascii_case("TELE")
                || e_ty.id.eq_ignore_ascii_case("MGTK")
                || e_ty.id.eq_ignore_ascii_case("DESO")
                || e_ty.id.eq_ignore_ascii_case("V3")
                || e_ty.id.eq_ignore_ascii_case("DRON")
                || e_ty.id.eq_ignore_ascii_case("VIRUS")
            {
                2100
            } else if e_actor.category() == EntityCategory::Unit {
                1150
            } else {
                680
            };

            // Kill-confirm bonus ("残血必秒"): ruthlessly finish 1-2 shot enemies
            // first so wounded enemy tanks never stay alive firing at 100% DPS!
            let kill_bonus = (100 - hp_pct) * 32
                + if e_hp <= 150 {
                    3000
                } else if e_hp <= 260 {
                    1500
                } else {
                    0
                };

            // Squad focus pile-on + overkill prevention ("齐射点杀不溢出"):
            let assigned = assigned_focus_damage.get(&obj.id).copied().unwrap_or(0);
            let kill_budget = (e_hp * 15 / 10).max(e_hp + 95);
            let focus_bonus = if assigned > 0 && assigned < kill_budget {
                2000
            } else if assigned >= kill_budget {
                -2600
            } else {
                0
            };

            // Data-driven warhead counter matching + psionic-immune hunter bonus:
            let verses_bonus = ((best_verses.clamp(0.0, 1.5) - 0.5) * 1400.0) as i32;
            let role_bonus = if is_mind_ctrl {
                if e_actor.category() == EntityCategory::Unit && e_ty.cost >= 600 {
                    2400
                } else {
                    -1200
                }
            } else if unit_ty.immune_to_psionics && e_is_mc {
                // Dogs, Robot Tanks and Terror Drones shred Masterminds/Yuris safely!
                2500 + verses_bonus
            } else {
                verses_bonus
            };

            // HUGE bonus for enemies we can shoot RIGHT NOW without moving,
            // plus Target Stickiness ("锁敌防抖") so turrets finish killing their
            // current in-range target instead of wagging left-and-right every 8 frames!
            let in_range_now = if in_fire_range { 2400 } else { 0 };
            let sticky_bonus = if in_fire_range && current_target_id == Some(obj.id) {
                1600
            } else {
                0
            };
            let score = base_threat
                + kill_bonus
                + focus_bonus
                + role_bonus
                + in_range_now
                + sticky_bonus
                - dist_cells * 140;
            if best.is_none_or(|(best_score, _, _)| score > best_score) {
                best = Some((score, in_fire_range, obj.id));
            }
        }
        let (_, in_fire_range, chosen) = best?;
        // Only credit kill-budget damage when this shooter is ACTUALLY in firing
        // range and able to shoot soon, so out-of-range rear tanks never block
        // front tanks from finishing a 40-HP enemy!
        if in_fire_range && ready_soon {
            *assigned_focus_damage.entry(chosen).or_default() += unit_volley;
        }
        Some(chosen)
    }

    /// Whether `actor` is airborne (`EntityCategory::Aircraft`, hovering
    /// `ConsideredAircraft` / `JumpJet` such as Kirov `ZEP`, `DISK`, `JUMPJET`,
    /// or airborne `SCHP`). Grounded/deployed choppers are treated as ground.
    fn is_airborne_entity(&self, actor: &GameEntity, rules: &RuleSet) -> bool {
        actor.category() == EntityCategory::Aircraft
            || self.entity_object_type(actor, rules).is_some_and(|ty| {
                !actor.is_fully_deployed() && (ty.considered_aircraft || ty.jumpjet)
            })
    }

    fn classify_objective_threat(
        &self,
        rules: &RuleSet,
        entity_id: u64,
        group_has_aa: bool,
    ) -> u8 {
        let Some(actor) = self.substrate.entities.get(entity_id) else {
            return 5;
        };
        let airborne = self.is_airborne_entity(actor, rules);
        let ty = self.entity_object_type(actor, rules);
        let is_structure = actor.category() == EntityCategory::Structure;
        let is_garrisoned_structure =
            is_structure && actor.passenger_role().occupants().count() > 0;
        let is_loaded_open_topped = !is_structure
            && !airborne
            && ty.is_some_and(|t| t.open_topped)
            && actor
                .passenger_role()
                .cargo()
                .is_some_and(|c| !c.passengers().is_empty());
        let is_defense = is_structure
            && (is_garrisoned_structure
                || ty.is_some_and(|t| is_defense_turret(rules, t) || t.primary().is_some()));
        let is_armed = ty.is_some_and(combat_type) || is_defense || is_loaded_open_topped;
        if !actor.is_harvester() && !is_structure && !airborne && is_armed {
            0
        } else if is_defense {
            1
        } else if airborne && is_armed {
            if group_has_aa { 2 } else { 6 }
        } else if is_structure
            && ty.is_some_and(|t| {
                t.construction_yard
                    || t.weapons_factory
                    || is_refinery_building(rules, t)
                    || t.super_weapon.is_some()
            })
        {
            2
        } else if is_structure
            && ty.is_some_and(|t| t.factory_type().is_some() || is_tech_center(rules, t))
        {
            3
        } else if is_structure && ty.is_some_and(|t| t.capturable) {
            // Deprioritize unarmed capturable tech structures (Oil Derrick,
            // Hospital, Airport, etc.) behind real enemy base targets.
            5
        } else if is_structure {
            4
        } else if actor.is_harvester() {
            5
        } else {
            3
        }
    }

    fn assault_pack_center(
        &self,
        attackers: &[&UnitFacts],
        objective: Option<RtsObjective>,
        fallback: (u16, u16),
        launched: bool,
    ) -> ((u16, u16), usize, usize) {
        let all_ground: Vec<&UnitFacts> = attackers
            .iter()
            .copied()
            .filter(|u| {
                self.substrate
                    .entities
                    .get(u.id)
                    .is_some_and(|e| e.category() != EntityCategory::Aircraft)
            })
            .collect();
        let ground_count = all_ground.len();
        if ground_count == 0 {
            return (fallback, 0, 0);
        }
        let obj_pos = objective.map(|o| (o.rx, o.ry));
        // When a wave is already launched, exclude home-staged reinforcements
        // near `fallback` so slow infantry at home NEVER pull `pack_center`
        // back to base and yo-yo our forward tank spearhead!
        let forward_ground: Vec<&UnitFacts> = if launched
            && let Some(op) = obj_pos
        {
            all_ground
                .iter()
                .copied()
                .filter(|u| {
                    let up = (u.rx, u.ry);
                    !(squads::cell_distance(up, fallback) <= 14
                        && squads::cell_distance(up, op) > 24)
                })
                .collect()
        } else {
            Vec::new()
        };
        let ground = if forward_ground.len() >= 2 {
            forward_ground
        } else {
            all_ground
        };
        let mut best: Option<((usize, i64, std::cmp::Reverse<u64>), usize, (u16, u16))> = None;
        for &seed in &ground {
            let mut sum_x = 0_u32;
            let mut sum_y = 0_u32;
            let mut count = 0_usize;
            let mut weight = 0_usize;
            for &other in &ground {
                if squads::cell_distance((seed.rx, seed.ry), (other.rx, other.ry)) <= 7 {
                    sum_x += u32::from(other.rx);
                    sum_y += u32::from(other.ry);
                    count += 1;
                    let is_veh = self
                        .substrate
                        .entities
                        .get(other.id)
                        .is_some_and(|e| e.category() == EntityCategory::Unit);
                    weight += if is_veh { 2 } else { 1 };
                }
            }
            let cx = (sum_x / count as u32) as u16;
            let cy = (sum_y / count as u32) as u16;
            let neg_obj_dist = obj_pos.map_or(0_i64, |pos| {
                -i64::from(squads::cell_distance((cx, cy), pos))
            });
            let score = (weight, neg_obj_dist, std::cmp::Reverse(seed.id));
            if best.is_none_or(|(best_score, _, _)| score > best_score) {
                best = Some((score, count, (cx, cy)));
            }
        }
        let (_, pack_size, center) = best.unwrap();
        (center, pack_size, ground_count)
    }

    fn plan_reserve(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
        geometry: &SquadGeometry,
        mode: ReserveMode,
        orders: &mut Vec<PlannedOrder>,
    ) {
        let reserve_units: Vec<&UnitFacts> = units
            .iter()
            .filter(|unit| {
                !rts.defenders.contains_key(&unit.id)
                    && rts
                        .squads
                        .get(&unit.id)
                        .is_some_and(|assignment| assignment.role == SquadRole::Reserve)
            })
            .collect();
        if reserve_units.is_empty() {
            return;
        }
        match mode {
            ReserveMode::ActiveDefense => {
                self.plan_active_defense(rts, &reserve_units, geometry, orders);
            }
            ReserveMode::Occupy(target) => {
                let Some((rx, ry)) = self.resolve_rts_target_cell(target) else {
                    return;
                };
                self.plan_zone_hold(
                    rts,
                    rules,
                    &reserve_units,
                    (rx, ry),
                    OCCUPY_HOLD_RADIUS,
                    AREA_DEFENSE_ENGAGE_RADIUS,
                    4,
                    IssuedTask::Occupy,
                    IssuedTask::Occupy,
                    orders,
                );
            }
            ReserveMode::RallyForce(opt_id) => {
                let Some(leader_id) = opt_id.or(self.fps_controlled_entity) else {
                    return;
                };
                let Some(leader) = self.substrate.entities.get(leader_id) else {
                    return;
                };
                if !self.order_actor_admits(leader_id) {
                    return;
                }
                let leader_cell = (leader.position.rx(), leader.position.ry());
                let leader_target = match leader.attack_target.target() {
                    Some(TargetKind::Entity(eid))
                        if self.rts_directive_target_is_valid(
                            rts.owner,
                            RtsDirective::PrecisionStrike(RtsTarget::Entity(eid)),
                        ) =>
                    {
                        Some(eid)
                    }
                    _ => None,
                };
                // The player's most recent FPS fire target wins the focus so
                // escorts genuinely assist the first-person engagement.
                let fps_focus = self.rts_fps_recent_target(rts.owner, leader_cell);
                let objectives = self.rts_enemy_objectives(
                    rts.owner,
                    rules,
                    reserve_units.iter().any(|u| u.anti_air),
                    &reserve_units,
                );
                for (rank, unit) in reserve_units.iter().enumerate() {
                    if unit.id == leader_id {
                        continue;
                    }
                    let assist = fps_focus
                        .into_iter()
                        .chain(leader_target)
                        .find(|&tid| self.rts_unit_can_hit_entity(unit, tid));
                    let escort_target = assist.or_else(|| {
                        objectives
                            .iter()
                            .filter(|obj| {
                                (if obj.airborne {
                                    unit.anti_air
                                } else {
                                    unit.ground
                                }) && squads::cell_distance(leader_cell, (obj.rx, obj.ry)) <= 12
                            })
                            .min_by_key(|obj| {
                                (
                                    squads::cell_distance(leader_cell, (obj.rx, obj.ry)),
                                    obj.id,
                                )
                            })
                            .map(|obj| obj.id)
                    });
                    if let Some(tid) = escort_target {
                        if rts.ordered.get(&unit.id).copied()
                            == Some(IssuedOrder {
                                task: IssuedTask::Rally,
                                objective: Some(tid),
                                post: None,
                            })
                        {
                            continue;
                        }
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::Rally,
                            objective: Some(tid),
                            post: None,
                            command: Command::Attack {
                                attacker_id: unit.id,
                                target_id: tid,
                            },
                        });
                        continue;
                    }
                    // Nobody to shoot: hold a flank/rear slot around the
                    // leader instead of piling every escort into one cell.
                    let post = self.zone_spread_post(leader_cell, rank + 1, 3);
                    if let Some(IssuedOrder {
                        task: IssuedTask::Rally,
                        objective: Some(previous),
                        post: Some(last_post),
                    }) = rts.ordered.get(&unit.id).copied()
                        && previous == leader_id
                        && squads::cell_distance(last_post, post) <= FOLLOW_REISSUE_CELLS
                    {
                        continue;
                    }
                    let command = if unit.can_attack_move {
                        Command::AttackMove {
                            entity_id: unit.id,
                            target: None,
                            destination: Some(TargetKind::Cell(post.0, post.1)),
                        }
                    } else {
                        Command::Move {
                            entity_id: unit.id,
                            target_rx: post.0,
                            target_ry: post.1,
                        }
                    };
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Rally,
                        objective: Some(leader_id),
                        post: Some(post),
                        command,
                    });
                }
            }
        }
    }

    /// Active defense: defenders were already dispatched by [`Self::plan_defense`]
    /// inside the widened alert ring. The rest of the mobile half holds the
    /// approach chokes and defense-line posts, ready to answer the next raid.
    fn plan_active_defense(
        &self,
        _rts: &PlayerRts,
        reserve_units: &[&UnitFacts],
        geometry: &SquadGeometry,
        orders: &mut Vec<PlannedOrder>,
    ) {
        let mut posts = geometry.patrol.clone();
        if posts.is_empty() {
            posts = geometry.defensive.clone();
        }
        if posts.is_empty() {
            posts.push(geometry.anchor);
        }
        for (rank, unit) in reserve_units.iter().enumerate() {
            let base = posts[rank % posts.len()];
            let post = self.zone_spread_post(base, rank / posts.len(), 4);
            let dist = squads::cell_distance((unit.rx, unit.ry), post);
            if dist <= 2 {
                if self.same_order(_rts, unit.id, IssuedTask::Guard, None, Some(post)) {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Guard,
                    objective: None,
                    post: Some(post),
                    command: Command::Guard {
                        entity_id: unit.id,
                        target: Some(TargetKind::Cell(post.0, post.1)),
                    },
                });
            } else {
                if self.same_order(_rts, unit.id, IssuedTask::Occupy, None, Some(post)) {
                    continue;
                }
                let command = if unit.can_attack_move {
                    Command::AttackMove {
                        entity_id: unit.id,
                        target: None,
                        destination: Some(TargetKind::Cell(post.0, post.1)),
                    }
                } else {
                    Command::Move {
                        entity_id: unit.id,
                        target_rx: post.0,
                        target_ry: post.1,
                    }
                };
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Occupy,
                    objective: None,
                    post: Some(post),
                    command,
                });
            }
        }
    }

    fn same_order(
        &self,
        rts: &PlayerRts,
        unit: u64,
        task: IssuedTask,
        objective: Option<u64>,
        post: Option<(u16, u16)>,
    ) -> bool {
        rts.ordered.get(&unit).copied()
            == Some(IssuedOrder {
                task,
                objective,
                post,
            })
    }

    /// Whether `unit` can legally hit entity `id` (air targets need anti-air,
    /// everything else needs ground attack).
    fn rts_unit_can_hit_entity(&self, unit: &UnitFacts, id: u64) -> bool {
        self.substrate.entities.get(id).is_some_and(|actor| {
            if actor.category() == EntityCategory::Aircraft {
                unit.anti_air
            } else {
                unit.ground
            }
        })
    }

    /// The FPS player's live recent fire target, if it is hostile, alive and
    /// within [`RALLY_FPS_TARGET_RADIUS`] of the escorted leader.
    fn rts_fps_recent_target(&self, owner: InternedId, leader_cell: (u16, u16)) -> Option<u64> {
        let (target_id, expire_tick) = self.fps_recent_target?;
        if expire_tick <= self.session.tick() {
            return None;
        }
        let actor = self.substrate.entities.get(target_id)?;
        if !self.order_actor_admits(target_id)
            || !actor.lifecycle.object_alive()
            || actor.health.current() <= 0
            || actor.owner() == owner
            || self
                .house_alliances
                .is_allied(&self.interner, owner, actor.owner())
            || self.houses.get(&actor.owner()).is_some_and(|house| {
                house.is_defeated()
                    || house.multiplay_passive()
                    || house.is_to_die()
                    || house.has_lost()
            })
            || (self.is_campaign_mode() && self.campaign_protected_entity(target_id))
        {
            return None;
        }
        (squads::cell_distance(
            leader_cell,
            (actor.position.rx(), actor.position.ry()),
        ) <= RALLY_FPS_TARGET_RADIUS)
            .then_some(target_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_zone_hold(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        reserve_units: &[&UnitFacts],
        (rx, ry): (u16, u16),
        hold_radius: u32,
        engage_radius: u32,
        spread_spacing: i16,
        engage_task: IssuedTask,
        move_task: IssuedTask,
        orders: &mut Vec<PlannedOrder>,
    ) {
        let objectives = self.rts_enemy_objectives(
            rts.owner,
            rules,
            reserve_units.iter().any(|u| u.anti_air),
            reserve_units,
        );
        for (rank, unit) in reserve_units.iter().enumerate() {
            let local_threat = objectives
                .iter()
                .filter(|obj| {
                    (if obj.airborne {
                        unit.anti_air
                    } else {
                        unit.ground
                    }) && squads::cell_distance((rx, ry), (obj.rx, obj.ry)) <= engage_radius
                })
                .min_by_key(|obj| (squads::cell_distance((unit.rx, unit.ry), (obj.rx, obj.ry)), obj.id));
            if let Some(threat) = local_threat {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: engage_task,
                        objective: Some(threat.id),
                        post: None,
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: engage_task,
                    objective: Some(threat.id),
                    post: None,
                    command: Command::Attack {
                        attacker_id: unit.id,
                        target_id: threat.id,
                    },
                });
                continue;
            }
            let dist_center = squads::cell_distance((unit.rx, unit.ry), (rx, ry));
            let post = if dist_center > hold_radius + 3 {
                (rx, ry)
            } else {
                self.zone_spread_post((rx, ry), rank, spread_spacing)
            };
            let dist_post = squads::cell_distance((unit.rx, unit.ry), post);
            let settled = dist_center <= hold_radius && (rank == 0 || dist_post <= 3);
            if !settled {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: move_task,
                        objective: None,
                        post: Some(post),
                    })
                {
                    continue;
                }
                let command = if unit.can_attack_move {
                    Command::AttackMove {
                        entity_id: unit.id,
                        target: None,
                        destination: Some(TargetKind::Cell(post.0, post.1)),
                    }
                } else {
                    Command::Move {
                        entity_id: unit.id,
                        target_rx: post.0,
                        target_ry: post.1,
                    }
                };
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: move_task,
                    objective: None,
                    post: Some(post),
                    command,
                });
            } else {
                if rts.ordered.get(&unit.id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Guard,
                        objective: None,
                        post: Some(post),
                    })
                {
                    continue;
                }
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::Guard,
                    objective: None,
                    post: Some(post),
                    command: Command::Guard {
                        entity_id: unit.id,
                        target: Some(TargetKind::Cell(post.0, post.1)),
                    },
                });
            }
        }
    }

    fn rts_garrison_orders(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
        anchor: (u16, u16),
        zone: Option<(u16, u16)>,
    ) -> Vec<PlannedOrder> {
        if matches!(rts.directive, Some(RtsDirective::PrecisionStrike(_) | RtsDirective::PlannedAttack | RtsDirective::RallyForce(_))) {
            return Vec::new();
        }
        let attack_launched = matches!(
            rts.attack,
            Some(AttackMode::Hunt { launched: true, .. } | AttackMode::Planned { launched: true, .. })
        );
        let focus = zone.unwrap_or(anchor);
        let radius = if zone.is_some() {
            OCCUPY_HOLD_RADIUS + 8
        } else {
            DEFEND_RADIUS + 4
        };
        let mut eligible = units
            .iter()
            .filter(|u| {
                let role_ok = zone.is_some()
                    || rts.squads.get(&u.id).is_some_and(|s| {
                        matches!(s.role, SquadRole::HomeGuard | SquadRole::Patrol)
                            || (!attack_launched && s.role == SquadRole::Attack)
                    });
                self.rts_may_retask(rts, u)
                    && !u.deployed
                    && role_ok
                    && self.substrate.entities.get(u.id).is_some_and(|e| {
                        e.category() == EntityCategory::Infantry
                            && e.attack_target.target().is_none()
                            && self.entity_object_type(e, rules).is_some_and(|t| t.occupier)
                    })
            })
            .collect::<Vec<_>>();
        if eligible.is_empty() {
            return Vec::new();
        }
        eligible.sort_by_key(|u| (squads::cell_distance((u.rx, u.ry), focus), u.id));
        eligible.truncate(if zone.is_some() { 48 } else { 16 });
        let mut reserved = BTreeMap::<u64, usize>::new();
        for (&id, order) in &rts.ordered {
            if order.task == IssuedTask::Garrison
                && let Some(host) = order.objective
                && self
                    .substrate
                    .entities
                    .get(id)
                    .is_some_and(|e| e.mission.effective().known() == Some(MissionType::Capture))
            {
                *reserved.entry(host).or_default() += 1;
            }
        }
        let mut buildings = Vec::new();
        let mut committed = 0usize;
        let is_campaign = self.is_campaign_mode();
        for e in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            let pos = (e.position.rx(), e.position.ry());
            let distance = squads::cell_distance(pos, focus);
            if distance > radius || !self.order_actor_admits(e.stable_id()) {
                continue;
            }
            if is_campaign && self.campaign_protected_entity(e.stable_id()) {
                continue;
            }
            if is_campaign
                && e.owner() != rts.owner
                && !self
                    .house_alliances
                    .is_allied(&self.interner, rts.owner, e.owner())
                && !self
                    .houses
                    .get(&e.owner())
                    .is_some_and(|h| h.multiplay_passive())
            {
                continue;
            }
            let Some(ty) = self
                .entity_object_type(e, rules)
                .filter(|t| t.can_be_occupied && t.max_number_occupants > 0)
            else {
                continue;
            };
            let current_occ = e.passenger_role().occupants().count() as usize;
            if e.owner() == rts.owner {
                committed += current_occ;
            } else if !self.fog.is_cell_revealed(rts.owner, pos.0, pos.1) {
                continue;
            }
            let max_occ = ty.max_number_occupants as usize;
            let slots = max_occ.saturating_sub(current_occ);
            committed += reserved.get(&e.stable_id()).copied().unwrap_or(0);
            buildings.push((distance, e.stable_id(), pos, current_occ, slots));
        }
        if buildings.is_empty() {
            return Vec::new();
        }
        // In player-directed Occupy mode, pack substantially more infantry into
        // nearby garrisonable houses (up to 8 houses, full slot capacity capped
        // at 48 total, dispatching up to 12 per pass) while still spreading a
        // solid 5-man fireteam into each house before topping up the rest.
        // In autonomous base defense, keep the conservative budget so the attack
        // force isn't drained into buildings.
        let bld_count = buildings.len().min(if zone.is_some() { 8 } else { 4 });
        let cap = if zone.is_some() {
            let total_slots: usize = buildings.iter().map(|b| b.4).sum();
            let occupied_in_zone: usize = buildings.iter().map(|b| b.3).sum();
            (occupied_in_zone + total_slots).clamp(6, 48)
        } else {
            (units.len() / 2).clamp(1, (bld_count * 3).clamp(3, 12))
        };
        let per_pass_limit = if zone.is_some() { 12 } else { 4 };
        let max_path = if zone.is_some() {
            OCCUPY_HOLD_RADIUS + 14
        } else {
            16
        };
        let fireteam_target = if zone.is_some() { 5 } else { 3 };
        let mut orders = Vec::new();
        for u in eligible {
            if committed >= cap || orders.len() >= per_pass_limit {
                break;
            }
            let best = buildings
                .iter()
                .filter_map(|&(distance, id, pos, current_occ, slots)| {
                    let res = reserved.get(&id).copied().unwrap_or(0);
                    let path = squads::cell_distance((u.rx, u.ry), pos);
                    if path > max_path
                        || res >= slots
                        || !crate::sim::passenger::building_can_be_occupied_by(
                            self, rules, id, u.id,
                        )
                    {
                        return None;
                    }
                    let fill = current_occ + res;
                    let already_has_fireteam = fill >= fireteam_target;
                    Some((already_has_fireteam, fill, path + distance, id))
                })
                .min();
            if let Some((_, _, _, id)) = best {
                *reserved.entry(id).or_default() += 1;
                committed += 1;
                orders.push(PlannedOrder {
                    unit: u.id,
                    task: IssuedTask::Garrison,
                    objective: Some(id),
                    post: None,
                    command: Command::CaptureBuilding {
                        engineer_id: u.id,
                        target_building_id: id,
                    },
                });
            }
        }
        orders
    }

    fn plan_gi_deploy(
        &self,
        rts: &PlayerRts,
        units: &[UnitFacts],
        threats: &[RtsThreat],
        prior_queues: &[&[PlannedOrder]],
        orders: &mut Vec<PlannedOrder>,
    ) {
        for unit in units {
            if !unit.deployer {
                continue;
            }
            let moving_this_pass = prior_queues.iter().any(|queue| {
                queue.iter().any(|order| {
                    order.unit == unit.id
                        && matches!(
                            order.command,
                            Command::Move { .. }
                                | Command::AttackMove { .. }
                                | Command::MoveToObject { .. }
                        )
                })
            });
            let issued_attack_far = prior_queues.iter().any(|queue| {
                queue.iter().any(|order| {
                    order.unit == unit.id
                        && matches!(
                            order.command,
                            Command::Attack { target_id, .. }
                                if self.substrate.entities.get(target_id).is_none_or(|e| {
                                    !self.order_actor_admits(target_id)
                                        || squads::cell_distance(
                                            (unit.rx, unit.ry),
                                            (e.position.rx(), e.position.ry()),
                                        ) > 5
                                })
                        )
                })
            });
            let issued_non_guard_this_pass = prior_queues.iter().flat_map(|q| q.iter()).any(|order| {
                order.unit == unit.id && !matches!(order.task, IssuedTask::Guard)
            });
            let defender_needs_close = rts.defenders.get(&unit.id).is_some_and(|&tid| {
                self.substrate.entities.get(tid).is_none_or(|e| {
                    !self.order_actor_admits(tid)
                        || squads::cell_distance(
                            (unit.rx, unit.ry),
                            (e.position.rx(), e.position.ry()),
                        ) > 5
                })
            });
            let is_home_guard = rts
                .squads
                .get(&unit.id)
                .is_some_and(|a| a.role == SquadRole::HomeGuard);
            let chase_max = if self.is_campaign_mode() { 12 } else { 20 };
            let out_of_range_battle = !is_home_guard
                && !threats.iter().any(|t| {
                    (!t.airborne || unit.anti_air)
                        && squads::cell_distance((unit.rx, unit.ry), (t.rx, t.ry)) <= 5
                })
                && threats.iter().any(|t| {
                    (!t.airborne || unit.anti_air)
                        && (6..=chase_max).contains(&squads::cell_distance((unit.rx, unit.ry), (t.rx, t.ry)))
                });
            if unit.deployed {
                let stalled_deployed_mover = moving_this_pass
                    || issued_attack_far
                    || defender_needs_close
                    || out_of_range_battle
                    || matches!(
                        rts.ordered.get(&unit.id).map(|o| (o.task, o.post)),
                        Some((
                            IssuedTask::Evacuate
                                | IssuedTask::Rally
                                | IssuedTask::Occupy
                                | IssuedTask::Garrison
                                | IssuedTask::RepairUnit
                                | IssuedTask::Grind
                                | IssuedTask::EnterBunker,
                            _,
                        ))
                    )
                    || match rts.ordered.get(&unit.id) {
                        Some(IssuedOrder {
                            task: IssuedTask::Attack | IssuedTask::Defend | IssuedTask::Intercept,
                            objective: Some(obj_id),
                            ..
                        }) => self
                            .substrate
                            .entities
                            .get(*obj_id)
                            .is_none_or(|e| {
                                !self.order_actor_admits(*obj_id)
                                    || squads::cell_distance(
                                        (unit.rx, unit.ry),
                                        (e.position.rx(), e.position.ry()),
                                    ) > 5
                            }),
                        Some(IssuedOrder {
                            task: IssuedTask::Attack | IssuedTask::Defend | IssuedTask::Intercept,
                            post: Some(post),
                            ..
                        }) => squads::cell_distance((unit.rx, unit.ry), *post) > 5,
                        _ => false,
                    };
                if stalled_deployed_mover
                    && rts.ordered.get(&unit.id).copied()
                        != Some(IssuedOrder {
                            task: IssuedTask::DeployInfantry,
                            objective: None,
                            post: None,
                        })
                {
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::DeployInfantry,
                        objective: None,
                        post: None,
                        command: Command::ToggleInfantryDeploy {
                            entity_id: unit.id,
                        },
                    });
                }
                continue;
            }
            if moving_this_pass || issued_attack_far || defender_needs_close {
                continue;
            }
            let in_attack_deploy_range = matches!(
                rts.ordered.get(&unit.id),
                Some(IssuedOrder {
                    task: IssuedTask::Attack | IssuedTask::Defend | IssuedTask::Intercept,
                    objective: Some(obj_id),
                    ..
                }) if self.substrate.entities.get(*obj_id).is_some_and(|e| {
                    self.order_actor_admits(*obj_id)
                        && squads::cell_distance(
                            (unit.rx, unit.ry),
                            (e.position.rx(), e.position.ry()),
                        ) <= 5
                })
            );
            let ordered_mobile = matches!(
                rts.ordered.get(&unit.id).map(|o| o.task),
                Some(
                    IssuedTask::Attack
                        | IssuedTask::Defend
                        | IssuedTask::Intercept
                        | IssuedTask::Rally
                        | IssuedTask::Occupy
                        | IssuedTask::Evacuate
                        | IssuedTask::Garrison
                )
            );
            let approaching_ground_threat = threats.iter().any(|t| {
                !t.airborne
                    && (6..=16).contains(&squads::cell_distance((unit.rx, unit.ry), (t.rx, t.ry)))
            });
            let allow_guard_deploy =
                !rts.defenders.contains_key(&unit.id) && !approaching_ground_threat;
            let holds_post = (allow_guard_deploy
                && ((unit.idle_guard && !issued_non_guard_this_pass && !ordered_mobile)
                    || (!issued_non_guard_this_pass
                        && matches!(
                            rts.ordered.get(&unit.id),
                            Some(IssuedOrder {
                                task: IssuedTask::Guard,
                                post: Some(post),
                                ..
                            }) if squads::cell_distance((unit.rx, unit.ry), *post) <= 2
                        ))))
                || in_attack_deploy_range;
            if holds_post
                && rts.ordered.get(&unit.id).copied()
                    != Some(IssuedOrder {
                        task: IssuedTask::DeployInfantry,
                        objective: None,
                        post: None,
                    })
            {
                orders.push(PlannedOrder {
                    unit: unit.id,
                    task: IssuedTask::DeployInfantry,
                    objective: None,
                    post: None,
                    command: Command::ToggleInfantryDeploy {
                        entity_id: unit.id,
                    },
                });
            }
        }
    }

    fn zone_spread_post(&self, (rx, ry): (u16, u16), rank: usize, spacing: i16) -> (u16, u16) {
        if rank == 0 || spacing <= 0 {
            return (rx, ry);
        }
        let diag = ((spacing * 3) / 4).max(1);
        let ring = [
            (spacing, 0),
            (-spacing, 0),
            (0, spacing),
            (0, -spacing),
            (diag, diag),
            (-diag, diag),
            (diag, -diag),
            (-diag, -diag),
        ];
        let layer = i16::try_from(((rank - 1) / ring.len()) + 1).unwrap_or(1);
        let (dx, dy) = ring[(rank - 1) % ring.len()];
        let cx = (rx as i16).saturating_add(dx.saturating_mul(layer));
        let cy = (ry as i16).saturating_add(dy.saturating_mul(layer));
        if cx >= 0 && cy >= 0 && self.map_cell_in_bounds((cx, cy)) {
            (cx as u16, cy as u16)
        } else {
            (rx, ry)
        }
    }

    fn pending_deploy_mcv_site<'r>(
        &self,
        owner: InternedId,
        rules: &'r RuleSet,
    ) -> Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> {
        self.find_mobile_mcv_site(owner, rules, false)
    }

    fn find_mobile_mcv_site<'r>(
        &self,
        owner: InternedId,
        rules: &'r RuleSet,
        allow_with_conyard: bool,
    ) -> Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> {
        if !allow_with_conyard
            && !self
                .houses
                .get(&owner)
                .is_some_and(|house| house.build_const_order().is_empty())
        {
            return None;
        }
        let mut best: Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> = None;
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner
                || !self.order_actor_admits(id)
                || self.directly_piloted(id)
            {
                continue;
            }
            let Some(yard) = self
                .entity_object_type(actor, rules)
                .and_then(|ty| ty.deploys_into.as_deref())
                .and_then(|name| rules.object(name))
                .filter(|ty| ty.build_const_eligible())
            else {
                continue;
            };
            if !self.can_deploy_slash_unload(id, rules) {
                continue;
            }
            let (rx, ry) = (actor.position.rx(), actor.position.ry());
            let (ox, oy) = super::world_spawn::deploy_origin_from_unit_cell(rx, ry, &yard.foundation);
            let (w, h) = yard.foundation.dimensions();
            if best.is_none_or(|(prev_id, ..)| id < prev_id) {
                best = Some((id, rx, ry, ox, oy, w as i16, h as i16, yard));
            }
        }
        best
    }

    fn classify_mcv_site_blockers(
        &self,
        owner: InternedId,
        mcv_id: u64,
        (ox, oy, w, h): (i16, i16, i16, i16),
        yard: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
    ) -> (bool, bool) {
        let lifted = crate::sim::build_site::LiftedUnit::read(self, mcv_id);
        if crate::sim::build_site::can_place_building_at(
            self,
            rules,
            registry,
            yard,
            (ox, oy),
            None,
            None,
            Some(&lifted),
        ) {
            return (false, false);
        }
        let mut has_movable_blocker = false;
        for dy in 0..h {
            for dx in 0..w {
                let cx = ox.saturating_add(dx);
                let cy = oy.saturating_add(dy);
                if !self.map_cell_in_bounds((cx, cy)) {
                    continue;
                }
                for member in self.cell_objects((cx as u16, cy as u16), MovementLayer::Ground) {
                    let CellObjectMember::Entity(id) = member else {
                        continue;
                    };
                    if id == mcv_id {
                        continue;
                    }
                    if let Some(actor) = self.substrate.entities.get(id)
                        && actor.owner() == owner
                        && !self.directly_piloted(id)
                        && self.order_actor_admits(id)
                        && matches!(
                            actor.category(),
                            EntityCategory::Unit | EntityCategory::Infantry
                        )
                    {
                        has_movable_blocker = true;
                    }
                }
            }
        }
        (has_movable_blocker, !has_movable_blocker)
    }

    fn find_available_mcv<'r>(
        &self,
        rts: &PlayerRts,
        rules: &'r RuleSet,
    ) -> Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> {
        let is_campaign = self.is_campaign_mode();
        let network_campaign = is_campaign && self.network_ai_operator(rts.owner);
        let mut best: Option<(u64, u16, u16, i16, i16, i16, i16, &'r ObjectType)> = None;
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != rts.owner
                || !self.order_actor_admits(id)
                || self.directly_piloted(id)
                || rts.manual_claims.contains(&id)
                || (is_campaign && self.team_script_vm.team_for_member(id).is_some())
            {
                continue;
            }
            let already_occupying = rts
                .ordered
                .get(&id)
                .is_some_and(|o| o.task == IssuedTask::Occupy);
            if actor.navigation.nav_com().is_some() && !already_occupying {
                // Only hijack idle MCVs (or the MCV already dispatched by this Occupy order).
                continue;
            }
            let Some(yard) = self
                .entity_object_type(actor, rules)
                .and_then(|ty| ty.deploys_into.as_deref())
                .and_then(|name| rules.object(name))
                .filter(|ty| ty.build_const_eligible())
            else {
                continue;
            };
            if actor.seldom.mcv_deploy_pending.is_pending() {
                if network_campaign {
                    // The first yard is already unfolding. Leave any extras alone.
                    return None;
                }
                continue;
            }
            if !self.can_deploy_slash_unload(id, rules)
                || (network_campaign && self.campaign_protected_entity(id))
            {
                continue;
            }
            let (rx, ry) = (actor.position.rx(), actor.position.ry());
            let (ox, oy) = super::world_spawn::deploy_origin_from_unit_cell(rx, ry, &yard.foundation);
            let (w, h) = yard.foundation.dimensions();
            if best.is_none_or(|(prev_id, ..)| id < prev_id) {
                best = Some((id, rx, ry, ox, oy, w as i16, h as i16, yard));
            }
        }
        best
    }

    fn find_deployable_mcv_cell_near(
        &self,
        mcv_id: u64,
        (center_rx, center_ry): (u16, u16),
        max_radius: i16,
        yard: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
    ) -> Option<(u16, u16)> {
        let lifted = crate::sim::build_site::LiftedUnit::read(self, mcv_id);
        for radius in 0_i16..=max_radius {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius {
                        continue;
                    }
                    let cx = i16::try_from(center_rx).ok()?.saturating_add(dx);
                    let cy = i16::try_from(center_ry).ok()?.saturating_add(dy);
                    if !self.map_cell_in_bounds((cx, cy)) {
                        continue;
                    }
                    let (tx, ty) = (cx as u16, cy as u16);
                    let origin = super::world_spawn::deploy_origin_from_unit_cell(
                        tx,
                        ty,
                        &yard.foundation,
                    );
                    if crate::sim::build_site::can_place_building_at(
                        self,
                        rules,
                        registry,
                        yard,
                        origin,
                        None,
                        None,
                        Some(&lifted),
                    ) {
                        return Some((tx, ty));
                    }
                }
            }
        }
        None
    }

    /// When `RtsDirective::Occupy(target)` is active and an idle MCV exists,
    /// send that MCV to find a deployable flat/buildable site near `target` and
    /// unfold it there to establish a forward/expansion base. Works in both
    /// Campaign Assist and Classic Skirmish modes.
    fn plan_occupy_mcv(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        target: RtsTarget,
    ) -> Option<PlannedOrder> {
        let zone = self.resolve_rts_target_cell(target)?;
        let (mcv_id, mcv_rx, mcv_ry, ox, oy, w, h, yard) =
            self.find_available_mcv(rts, rules)?;
        let dist_to_zone = squads::cell_distance((mcv_rx, mcv_ry), zone);
        let search_radius = (OCCUPY_HOLD_RADIUS + 14) as i16;
        let deploy_dest =
            self.find_deployable_mcv_cell_near(mcv_id, zone, search_radius, yard, rules, registry);
        let here_clear = self.classify_mcv_site_blockers(
            rts.owner,
            mcv_id,
            (ox, oy, w, h),
            yard,
            rules,
            registry,
        );
        let arrived_at_site = match deploy_dest {
            Some(dest) => squads::cell_distance((mcv_rx, mcv_ry), dest) <= 1,
            None => dist_to_zone <= OCCUPY_HOLD_RADIUS,
        };
        if arrived_at_site {
            if here_clear == (false, false) {
                return Some(PlannedOrder {
                    unit: mcv_id,
                    task: IssuedTask::Occupy,
                    objective: None,
                    post: Some((mcv_rx, mcv_ry)),
                    command: Command::DeployMcv { entity_id: mcv_id },
                });
            }
            if here_clear.0 {
                // Friendly movable units block the 3x3 footprint; wait for evacuation.
                return None;
            }
            // Immovable terrain/building blocks this exact cell: hop to the nearest valid site.
            let alt = self
                .find_deployable_mcv_cell_near(mcv_id, (mcv_rx, mcv_ry), 18, yard, rules, registry)?;
            if self.same_order(rts, mcv_id, IssuedTask::Occupy, None, Some(alt))
                && self
                    .substrate
                    .entities
                    .get(mcv_id)
                    .and_then(|a| a.navigation.nav_com())
                    .is_some()
            {
                return None;
            }
            return Some(PlannedOrder {
                unit: mcv_id,
                task: IssuedTask::Occupy,
                objective: None,
                post: Some(alt),
                command: Command::Move {
                    entity_id: mcv_id,
                    target_rx: alt.0,
                    target_ry: alt.1,
                },
            });
        }
        let dest = deploy_dest.unwrap_or(zone);
        if self.same_order(rts, mcv_id, IssuedTask::Occupy, None, Some(dest))
            && self
                .substrate
                .entities
                .get(mcv_id)
                .and_then(|a| a.navigation.nav_com())
                .is_some()
        {
            return None;
        }
        Some(PlannedOrder {
            unit: mcv_id,
            task: IssuedTask::Occupy,
            objective: None,
            post: Some(dest),
            command: Command::Move {
                entity_id: mcv_id,
                target_rx: dest.0,
                target_ry: dest.1,
            },
        })
    }

    fn find_nearby_deployable_mcv_cell(
        &self,
        mcv_id: u64,
        (mcv_rx, mcv_ry): (u16, u16),
        yard: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
    ) -> Option<(u16, u16)> {
        let lifted = crate::sim::build_site::LiftedUnit::read(self, mcv_id);
        for radius in 1_i16..=30 {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius {
                        continue;
                    }
                    let cx = i16::try_from(mcv_rx).ok()?.saturating_add(dx);
                    let cy = i16::try_from(mcv_ry).ok()?.saturating_add(dy);
                    if !self.map_cell_in_bounds((cx, cy)) {
                        continue;
                    }
                    let (tx, ty) = (cx as u16, cy as u16);
                    let origin = super::world_spawn::deploy_origin_from_unit_cell(
                        tx,
                        ty,
                        &yard.foundation,
                    );
                    if crate::sim::build_site::can_place_building_at(
                        self,
                        rules,
                        registry,
                        yard,
                        origin,
                        None,
                        None,
                        Some(&lifted),
                    ) {
                        return Some((tx, ty));
                    }
                }
            }
        }
        None
    }

    fn mcv_safe_perimeter_posts(
        &self,
        (mcv_rx, mcv_ry): (u16, u16),
        rect: (i16, i16, i16, i16),
    ) -> Vec<(u16, u16)> {
        const RING_OFFSETS: [(i16, i16); 8] = [
            (5, 0),
            (-5, 0),
            (0, 5),
            (0, -5),
            (4, 4),
            (-4, 4),
            (4, -4),
            (-4, -4),
        ];
        let mut posts = Vec::new();
        for (dx, dy) in RING_OFFSETS {
            let cx = (mcv_rx as i16).saturating_add(dx);
            let cy = (mcv_ry as i16).saturating_add(dy);
            if cx < 0 || cy < 0 || !self.map_cell_in_bounds((cx, cy)) {
                continue;
            }
            let cell = (cx as u16, cy as u16);
            if !cell_in_mcv_exclusion(cell, rect) {
                posts.push(cell);
            }
        }
        posts
    }

    fn mcv_evacuation_cell(
        &self,
        (urx, ury): (u16, u16),
        (mcv_rx, mcv_ry): (u16, u16),
        rect: (i16, i16, i16, i16),
    ) -> Option<(u16, u16)> {
        let mut dx = (urx as i16) - (mcv_rx as i16);
        let dy = (ury as i16) - (mcv_ry as i16);
        if dx == 0 && dy == 0 {
            dx = 1;
        }
        let step_x = dx.signum() * 5;
        let step_y = dy.signum() * 5;
        let preferred = [
            (step_x, step_y),
            (step_x, 0),
            (0, step_y),
            (5, 0),
            (-5, 0),
            (0, 5),
            (0, -5),
            (4, 4),
            (-4, 4),
            (4, -4),
            (-4, -4),
        ];
        for (ox, oy) in preferred {
            let cx = (mcv_rx as i16).saturating_add(ox);
            let cy = (mcv_ry as i16).saturating_add(oy);
            if cx < 0 || cy < 0 || !self.map_cell_in_bounds((cx, cy)) {
                continue;
            }
            let cell = (cx as u16, cy as u16);
            if cell_in_mcv_exclusion(cell, rect) {
                continue;
            }
            if self
                .cell_objects(cell, MovementLayer::Ground)
                .any(|member| match member {
                    CellObjectMember::Entity(id) => self
                        .substrate
                        .entities
                        .get(id)
                        .is_some_and(|e| e.category() == EntityCategory::Structure),
                    _ => true,
                })
            {
                continue;
            }
            return Some(cell);
        }
        self.mcv_safe_perimeter_posts((mcv_rx, mcv_ry), rect)
            .into_iter()
            .next()
    }

    fn delegated_force_snapshot(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> (usize, usize, usize, usize, usize, usize, BTreeMap<InternedId, usize>) {
        let mut infantry_count = 0_usize;
        let mut vehicle_count = 0_usize;
        let mut aircraft_count = 0_usize;
        let mut aa_count = 0_usize;
        let mut mobile_aa_count = 0_usize;
        let mut heavy_armor_count = 0_usize;
        let mut counts = BTreeMap::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != owner || !self.order_actor_admits(id) || actor.is_harvester() {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            if !combat_type(ty) {
                continue;
            }
            let is_vehicle = actor.category() == EntityCategory::Unit;
            match actor.category() {
                EntityCategory::Infantry => infantry_count += 1,
                EntityCategory::Unit => vehicle_count += 1,
                EntityCategory::Aircraft => aircraft_count += 1,
                _ => continue,
            }
            let (anti_air, _, _) = weapon_capabilities(rules, ty);
            if anti_air
                && !ty.id.eq_ignore_ascii_case("ADOG")
                && !ty.id.eq_ignore_ascii_case("DOG")
            {
                aa_count += 1;
                if matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Aircraft
                ) {
                    mobile_aa_count += 1;
                }
            }
            if is_vehicle && ty.strength >= 300 && !ty.considered_aircraft && !ty.jumpjet {
                heavy_armor_count += 1;
            }
            *counts.entry(actor.type_ref()).or_insert(0) += 1;
        }
        (
            infantry_count,
            vehicle_count,
            aircraft_count,
            aa_count,
            mobile_aa_count,
            heavy_armor_count,
            counts,
        )
    }

    fn delegated_building_snapshot(&self, owner: InternedId, rules: &RuleSet) -> BuildingCounts {
        let mut counts = BuildingCounts::default();
        for actor in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            let id = actor.stable_id();
            if actor.owner() != owner || !self.order_actor_admits(id) {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            if ty.power > 0 {
                counts.power_plants += 1;
            }
            if is_refinery_building(rules, ty) {
                counts.refineries += 1;
            }
            if ty.factory_type() == Some(FactoryType::InfantryType) {
                counts.barracks += 1;
            }
            if ty.radar {
                counts.radars += 1;
            }
            if is_tech_center(rules, ty) {
                counts.tech_centers += 1;
            }
            if ty.ore_purifier {
                counts.ore_purifiers += 1;
            }
            if ty.factory_plant {
                counts.industrial_plants += 1;
            }
            if ty.factory_type() == Some(FactoryType::AircraftType) {
                counts.airfields += 1;
            }
            if ty.super_weapon.is_some() {
                counts.superweapons += 1;
            }
            if ty.unit_repair || ty.grinding {
                counts.service_depots += 1;
            }
            if ty.grinding {
                counts.grinders += 1;
            }
            if ty.bunker {
                counts.tank_bunkers += 1;
            }
            if is_defense_turret(rules, ty) {
                counts.defenses += 1;
                if ty.anti_air_value > 0 {
                    counts.aa_defenses += 1;
                }
                if ty.anti_armor_value > 0
                    || ty.anti_infantry_value > 0
                    || (ty.primary().is_some() && ty.anti_air_value == 0)
                {
                    counts.ground_defenses += 1;
                }
            }
        }
        counts
    }

    fn find_fallback_building_site(
        &self,
        owner: InternedId,
        owner_name: &str,
        ty: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        prefer_perimeter: bool,
    ) -> Option<(i16, i16)> {
        let base = self
            .houses
            .get(&owner)
            .map(|h| h.base_plan_center())
            .filter(|&c| c != (0, 0))
            .unwrap_or_else(|| self.rts_defense_anchor(owner, &[]));
        if base == (0, 0) {
            return None;
        }
        let cx = i16::try_from(base.0).ok()?;
        let cy = i16::try_from(base.1).ok()?;
        if prefer_perimeter {
            let mut enemy_dir: Option<(u16, u16)> = None;
            let mut best_enemy_dist = u32::MAX;
            let mut existing_defenses: Vec<(i16, i16)> = Vec::new();
            for actor in self.substrate.entities.values() {
                if !self.order_actor_admits(actor.stable_id()) {
                    continue;
                }
                let pt = (actor.position.rx(), actor.position.ry());
                if actor.owner() == owner
                    && actor.category() == EntityCategory::Structure
                    && self
                        .entity_object_type(actor, rules)
                        .is_some_and(|bty| is_defense_turret(rules, bty))
                {
                    existing_defenses.push((pt.0 as i16, pt.1 as i16));
                    continue;
                }
                if actor.owner() != owner
                    && !self
                        .house_alliances
                        .is_allied(&self.interner, owner, actor.owner())
                    && self
                        .houses
                        .get(&actor.owner())
                        .is_some_and(|h| !h.is_defeated() && !h.multiplay_passive())
                    && matches!(
                        actor.category(),
                        EntityCategory::Structure | EntityCategory::Unit | EntityCategory::Infantry
                    )
                {
                    let d = squads::cell_distance(base, pt);
                    if d < best_enemy_dist {
                        best_enemy_dist = d;
                        enemy_dir = Some(pt);
                    }
                }
            }
            let mut best_site: Option<((i32, i32, i32), (i16, i16))> = None;
            for radius in 4_i16..=11 {
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx.abs() != radius && dy.abs() != radius {
                            continue;
                        }
                        let sx = cx.saturating_add(dx);
                        let sy = cy.saturating_add(dy);
                        if sx < 0 || sy < 0 || !self.map_cell_in_bounds((sx, sy)) {
                            continue;
                        }
                        if !(production::is_within_build_area(
                            self,
                            rules,
                            owner_name,
                            ty,
                            sx as u16,
                            sy as u16,
                        ) && crate::sim::build_site::can_place_building_at(
                            self,
                            rules,
                            registry,
                            ty,
                            (sx, sy),
                            None,
                            None,
                            None,
                        )) {
                            continue;
                        }
                        let crowded = i32::from(existing_defenses.iter().any(|&(ex, ey)| {
                            (ex - sx).abs().max((ey - sy).abs()) < 3
                        }));
                        let enemy_dist = enemy_dir.map_or(i32::from(radius), |(ex, ey)| {
                            (i32::from(ex) - i32::from(sx))
                                .abs()
                                .max((i32::from(ey) - i32::from(sy)).abs())
                        });
                        let ring_bias = (i32::from(radius) - 6).abs();
                        let score = (crowded, enemy_dist, ring_bias);
                        if best_site.is_none_or(|(best_score, _)| score < best_score) {
                            best_site = Some((score, (sx, sy)));
                        }
                    }
                }
            }
            if let Some((_, site)) = best_site {
                return Some(site);
            }
        }
        let scan_radii: &[i16] = &[
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        ];
        let mut anchors: Vec<(i16, i16)> = vec![(cx, cy)];
        let mut owned_buildings: Vec<(u64, i16, i16)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|actor| {
                if actor.owner() != owner || !self.order_actor_admits(actor.stable_id()) {
                    return None;
                }
                let rx = i16::try_from(actor.position.rx()).ok()?;
                let ry = i16::try_from(actor.position.ry()).ok()?;
                Some((actor.stable_id(), rx, ry))
            })
            .collect();
        owned_buildings.sort_by_key(|&(id, _, _)| id);
        for (_, rx, ry) in owned_buildings {
            if !anchors.contains(&(rx, ry)) {
                anchors.push((rx, ry));
            }
        }
        for (anchor_idx, &(ax, ay)) in anchors.iter().enumerate() {
            let max_r = if anchor_idx == 0 { 24 } else { 12 };
            for &radius in scan_radii.iter().filter(|&&r| r <= max_r) {
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx.abs() != radius && dy.abs() != radius {
                            continue;
                        }
                        let sx = ax.saturating_add(dx);
                        let sy = ay.saturating_add(dy);
                        if sx < 0 || sy < 0 || !self.map_cell_in_bounds((sx, sy)) {
                            continue;
                        }
                        if production::is_within_build_area(
                            self,
                            rules,
                            owner_name,
                            ty,
                            sx as u16,
                            sy as u16,
                        ) && crate::sim::build_site::can_place_building_at(
                            self,
                            rules,
                            registry,
                            ty,
                            (sx, sy),
                            None,
                            None,
                            None,
                        ) {
                            return Some((sx, sy));
                        }
                    }
                }
            }
        }
        None
    }

    /// Count live tiberium/ore overlay cells within `radius` cells of `center`.
    fn count_live_ore_near(&self, rules: &RuleSet, center: (u16, u16), radius: u16) -> u32 {
        let Some(grid) = self.overlay_grid.as_ref() else {
            return 0;
        };
        let overlay_reg = rules.overlay_registry();
        let r = i32::from(radius);
        let min_x = (i32::from(center.0) - r).max(0) as u16;
        let max_x = (i32::from(center.0) + r).min(i32::from(grid.width().saturating_sub(1))) as u16;
        let min_y = (i32::from(center.1) - r).max(0) as u16;
        let max_y = (i32::from(center.1) + r).min(i32::from(grid.height().saturating_sub(1))) as u16;
        let mut count = 0_u32;
        let mut ry = min_y;
        while ry <= max_y {
            let mut rx = min_x;
            while rx <= max_x {
                if let Ok(Some(view)) = crate::sim::tiberium::tiberium_cell_view(
                    grid,
                    overlay_reg,
                    &rules.tiberium_types,
                    (rx, ry),
                ) && view.nominal_value > 0
                {
                    count = count.saturating_add(1);
                }
                rx = rx.saturating_add(2);
            }
            ry = ry.saturating_add(2);
        }
        count
    }

    /// Scan live tiberium/ore overlay cells to find the nearest rich, safe ore
    /// patch at least `min_dist_from_refineries` away from our existing
    /// refineries and at most `max_dist_from_base` from our base center.
    fn find_best_ore_target(
        &self,
        owner: InternedId,
        rules: &RuleSet,
        min_dist_from_refineries: u32,
        max_dist_from_base: u32,
    ) -> Option<(u16, u16)> {
        let grid = self.overlay_grid.as_ref()?;
        let overlay_reg = rules.overlay_registry();
        let base = self
            .houses
            .get(&owner)
            .map(|h| h.base_plan_center())
            .filter(|&c| c != (0, 0))
            .unwrap_or_else(|| self.rts_defense_anchor(owner, &[]));
        if base == (0, 0) {
            return None;
        }
        let territory =
            crate::sim::miner::ore_scan::EnemyTerritoryAvoidance::for_owner(self, owner);
        let mut own_refs: Vec<(u16, u16)> = Vec::new();
        let mut own_blds: Vec<(u16, u16)> = Vec::new();
        for actor in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            if !self.order_actor_admits(actor.stable_id()) || actor.owner() != owner {
                continue;
            }
            let pt = (actor.position.rx(), actor.position.ry());
            own_blds.push(pt);
            if self
                .entity_object_type(actor, rules)
                .is_some_and(|ty| is_refinery_building(rules, ty) || ty.resource_destination)
            {
                own_refs.push(pt);
            }
        }
        if own_blds.is_empty() {
            own_blds.push(base);
        }
        let r = max_dist_from_base.min(220) as i32;
        let min_x = (i32::from(base.0) - r).max(2) as u16;
        let max_x = (i32::from(base.0) + r).min(i32::from(grid.width().saturating_sub(2))) as u16;
        let min_y = (i32::from(base.1) - r).max(2) as u16;
        let max_y = (i32::from(base.1) + r).min(i32::from(grid.height().saturating_sub(2))) as u16;
        let mut best: Option<((u32, i32, u16, u16), (u16, u16))> = None;
        let mut ry = min_y;
        while ry <= max_y {
            let mut rx = min_x;
            while rx <= max_x {
                if let Ok(Some(view)) = crate::sim::tiberium::tiberium_cell_view(
                    grid,
                    overlay_reg,
                    &rules.tiberium_types,
                    (rx, ry),
                ) && view.nominal_value > 0
                {
                    let pt = (rx, ry);
                    let dist_base = squads::cell_distance(base, pt);
                    if dist_base <= max_dist_from_base {
                        let far_enough_from_refs = min_dist_from_refineries == 0
                            || own_refs.iter().all(|&r_pt| {
                                squads::cell_distance(r_pt, pt) >= min_dist_from_refineries
                            });
                        let safe_from_enemy = territory
                            .as_ref()
                            .is_none_or(|avoid| !avoid.is_hostile_cell(pt));
                        if far_enough_from_refs && safe_from_enemy {
                            let dist_own = own_blds
                                .iter()
                                .map(|&b_pt| squads::cell_distance(b_pt, pt))
                                .min()
                                .unwrap_or(dist_base);
                            let score = (dist_own, -view.nominal_value, rx, ry);
                            if best.is_none_or(|(bs, _)| score < bs) {
                                best = Some((score, pt));
                            }
                        }
                    }
                }
                rx = rx.saturating_add(2);
            }
            ry = ry.saturating_add(2);
        }
        best.map(|(_, pt)| pt)
    }

    /// Pick a valid buildable site within `owner`'s build area that is as close
    /// as possible to `target_ore`, enabling short-path refinery drops and
    /// step-by-step building creeping toward outer ore fields.
    fn find_ore_directed_building_site(
        &self,
        owner: InternedId,
        owner_name: &str,
        ty: &ObjectType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        target_ore: (u16, u16),
    ) -> Option<(i16, i16)> {
        let mut anchors: Vec<(i16, i16)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|actor| {
                if actor.owner() != owner || !self.order_actor_admits(actor.stable_id()) {
                    return None;
                }
                Some((
                    i16::try_from(actor.position.rx()).ok()?,
                    i16::try_from(actor.position.ry()).ok()?,
                ))
            })
            .collect();
        anchors.sort_by_key(|&(ax, ay)| {
            squads::cell_distance((ax as u16, ay as u16), target_ore)
        });
        anchors.dedup();
        anchors.truncate(4);
        let mut best: Option<((u32, u32, i16, i16), (i16, i16))> = None;
        for &(ax, ay) in &anchors {
            for radius in 2_i16..=10 {
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx.abs() != radius && dy.abs() != radius {
                            continue;
                        }
                        let sx = ax.saturating_add(dx);
                        let sy = ay.saturating_add(dy);
                        if sx < 0 || sy < 0 || !self.map_cell_in_bounds((sx, sy)) {
                            continue;
                        }
                        let pt = (sx as u16, sy as u16);
                        let d_ore = squads::cell_distance(pt, target_ore);
                        // Don't place directly on top of ore if another spot is close;
                        // prefer right beside the ore patch (2..4 cells away).
                        let ore_penalty = if d_ore < 2 { 4 } else { d_ore };
                        if let Some((bs, _)) = best
                            && ore_penalty > bs.0
                        {
                            continue;
                        }
                        if production::is_within_build_area(
                            self,
                            rules,
                            owner_name,
                            ty,
                            sx as u16,
                            sy as u16,
                        ) && crate::sim::build_site::can_place_building_at(
                            self,
                            rules,
                            registry,
                            ty,
                            (sx, sy),
                            None,
                            None,
                            None,
                        ) {
                            let score = (ore_penalty, u32::try_from(radius).unwrap_or(0), sx, sy);
                            if best.is_none_or(|(bs, _)| score < bs) {
                                best = Some((score, (sx, sy)));
                            }
                        }
                    }
                }
            }
        }
        best.map(|(_, site)| site)
    }

    /// Engineer tactical loop: dispatch owned Engineers to capture neutral
    /// tech buildings (Oil Derricks first, then Hospitals/Airports/Outposts),
    /// repair damaged garrisoned/owned buildings (especially inside an active
    /// `Occupy` zone), and opportunistically capture high-value enemy
    /// structures outside campaign mode.
    fn plan_engineer_captures(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        occupy_zone: Option<(u16, u16)>,
        is_campaign: bool,
    ) -> Vec<PlannedOrder> {
        let mut engineers: Vec<(u64, (u16, u16))> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Infantry)
            .filter_map(|actor| {
                let id = actor.stable_id();
                if actor.owner() != rts.owner
                    || !self.order_actor_admits(id)
                    || self.directly_piloted(id)
                    || rts.manual_claims.contains(&id)
                {
                    return None;
                }
                self.entity_object_type(actor, rules)
                    .is_some_and(|ty| ty.engineer)
                    .then_some((id, (actor.position.rx(), actor.position.ry())))
            })
            .collect();
        if engineers.is_empty() {
            return Vec::new();
        }
        engineers.sort_by_key(|&(id, _)| id);

        let zone_radius = OCCUPY_HOLD_RADIUS + 14;
        let mut targets: Vec<(u8, u64, (u16, u16))> = Vec::new();
        for bld in self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
        {
            let bid = bld.stable_id();
            if !self.order_actor_admits(bid) || bld.building_down() || bld.in_construction_bstate()
            {
                continue;
            }
            if is_campaign && self.campaign_protected_entity(bid) {
                continue;
            }
            let Some(ty) = self.entity_object_type(bld, rules) else {
                continue;
            };
            let pos = (bld.position.rx(), bld.position.ry());
            let in_zone = occupy_zone.is_some_and(|z| squads::cell_distance(pos, z) <= zone_radius);
            let max_hp = ty.strength.max(1);
            let cur_hp = bld.health.current();

            if bld.owner() == rts.owner {
                // Repair damaged owned structures: core base structures below 50% HP,
                // or any owned / garrisoned house inside the Occupy zone below 65% HP.
                let is_core = ty.construction_yard
                    || ty.weapons_factory
                    || is_refinery_building(rules, ty)
                    || is_tech_center(rules, ty)
                    || ty.super_weapon.is_some();
                let is_zone_house = in_zone && ty.can_be_occupied;
                let has_our_occupants = bld
                    .passenger_role()
                    .occupants()
                    .ids()
                    .iter()
                    .any(|&occ| {
                        self.substrate
                            .entities
                            .get(occ)
                            .is_some_and(|e| e.owner() == rts.owner)
                    });
                if (is_zone_house || (in_zone && has_our_occupants)) && cur_hp * 100 < max_hp * 65 {
                    targets.push((2, bid, pos));
                } else if in_zone && cur_hp * 100 < max_hp * 60 {
                    targets.push((2, bid, pos));
                } else if !is_campaign && is_core && cur_hp * 2 < max_hp {
                    targets.push((5, bid, pos));
                }
                continue;
            }

            // Neutral/passive garrisoned house repair inside Occupy zone when our
            // troops are actively holding a damaged building.
            let is_passive = self.rts_owner_is_neutral_or_passive(bld.owner());
            if in_zone && is_passive && ty.can_be_occupied && cur_hp * 100 < max_hp * 65 {
                let held_by_us = bld.passenger_role().occupants().ids().iter().any(|&occ| {
                    self.substrate
                        .entities
                        .get(occ)
                        .is_some_and(|e| e.owner() == rts.owner)
                });
                if held_by_us {
                    targets.push((2, bid, pos));
                    continue;
                }
            }

            if !ty.capturable {
                continue;
            }
            if is_passive {
                if in_zone {
                    let tier = if ty.produce_cash_amount > 0 { 0 } else { 1 };
                    targets.push((tier, bid, pos));
                } else if !is_campaign {
                    let tier = if ty.produce_cash_amount > 0 { 3 } else { 4 };
                    targets.push((tier, bid, pos));
                }
            } else if !is_campaign
                && !self
                    .house_alliances
                    .is_allied(&self.interner, rts.owner, bld.owner())
                && self
                    .houses
                    .get(&bld.owner())
                    .is_some_and(|h| !h.is_defeated())
            {
                let high_value = ty.construction_yard
                    || ty.weapons_factory
                    || is_refinery_building(rules, ty)
                    || is_tech_center(rules, ty)
                    || ty.super_weapon.is_some();
                if high_value {
                    targets.push((6, bid, pos));
                }
            }
        }
        if targets.is_empty() {
            return Vec::new();
        }

        let mut claimed_targets: BTreeSet<u64> = BTreeSet::new();
        for (&eid, order) in &rts.ordered {
            if order.task == IssuedTask::CaptureEngineer
                && let Some(tid) = order.objective
                && engineers.iter().any(|&(id, _)| id == eid)
                && targets.iter().any(|&(_, id, _)| id == tid)
            {
                claimed_targets.insert(tid);
            }
        }

        let mut orders = Vec::new();
        for (eid, epos) in engineers {
            // Keep an Engineer's existing live capture order if target is still valid.
            if let Some(IssuedOrder {
                task: IssuedTask::CaptureEngineer,
                objective: Some(tid),
                ..
            }) = rts.ordered.get(&eid).copied()
                && targets.iter().any(|&(_, id, _)| id == tid)
            {
                continue;
            }
            let best = targets
                .iter()
                .filter(|&&(_, tid, _)| !claimed_targets.contains(&tid))
                .min_by_key(|&&(tier, tid, tpos)| (tier, squads::cell_distance(epos, tpos), tid))
                .copied();
            if let Some((_, tid, _)) = best {
                claimed_targets.insert(tid);
                orders.push(PlannedOrder {
                    unit: eid,
                    task: IssuedTask::CaptureEngineer,
                    objective: Some(tid),
                    post: None,
                    command: Command::CaptureBuilding {
                        engineer_id: eid,
                        target_building_id: tid,
                    },
                });
            }
        }
        orders
    }

    /// Tank Bunker garrisoning: drive eligible friendly tanks (`Bunkerable=yes`,
    /// e.g. Lasher, Gatling, Rhino, Grizzly) into empty friendly Tank Bunkers
    /// (`Bunker=yes`, e.g. `NATBNK`/`YATBNK`) to fortify base approaches.
    fn plan_tank_bunker_garrison(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
    ) -> Vec<PlannedOrder> {
        let mut empty_bunkers: Vec<(u64, (u16, u16))> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|actor| {
                let id = actor.stable_id();
                if actor.owner() != rts.owner
                    || !self.order_actor_admits(id)
                    || actor.building_down()
                    || actor.in_construction_bstate()
                    || actor.bunker.occupant().is_some()
                {
                    return None;
                }
                self.entity_object_type(actor, rules)
                    .is_some_and(|ty| ty.bunker)
                    .then_some((id, (actor.position.rx(), actor.position.ry())))
            })
            .collect();
        if empty_bunkers.is_empty() {
            return Vec::new();
        }
        empty_bunkers.sort_by_key(|&(id, _)| id);

        let mut claimed_bunkers: BTreeSet<u64> = BTreeSet::new();
        let mut claimed_tanks: BTreeSet<u64> = BTreeSet::new();
        for (&uid, order) in &rts.ordered {
            if order.task == IssuedTask::EnterBunker
                && let Some(bid) = order.objective
                && empty_bunkers.iter().any(|&(id, _)| id == bid)
                && self.order_actor_admits(uid)
            {
                claimed_bunkers.insert(bid);
                claimed_tanks.insert(uid);
            }
        }

        let attack_launched = matches!(
            rts.attack,
            Some(AttackMode::Hunt { launched: true, .. } | AttackMode::Planned { launched: true, .. })
        );
        let mut orders = Vec::new();
        for (bid, bpos) in empty_bunkers {
            if claimed_bunkers.contains(&bid) {
                continue;
            }
            let best_tank = units
                .iter()
                .filter(|u| !claimed_tanks.contains(&u.id))
                .filter(|u| {
                    rts.squads.get(&u.id).is_some_and(|s| {
                        matches!(s.role, SquadRole::HomeGuard | SquadRole::Patrol)
                            || (!attack_launched && units.len() > 6 && s.role == SquadRole::Attack)
                    })
                })
                .filter_map(|u| {
                    let actor = self.substrate.entities.get(u.id)?;
                    if actor.category() != EntityCategory::Unit
                        || actor.is_harvester()
                        || actor.bunker.link() != crate::sim::docking::bunker_link::BunkerLink::None
                    {
                        return None;
                    }
                    let ty = self.entity_object_type(actor, rules)?;
                    if !ty.bunkerable {
                        return None;
                    }
                    let dist = squads::cell_distance((u.rx, u.ry), bpos);
                    if dist > 26 {
                        return None;
                    }
                    let prefer_mainline = ty.strength < 300;
                    Some((prefer_mainline, dist, u.id))
                })
                .min();
            if let Some((_, _, tank_id)) = best_tank {
                claimed_bunkers.insert(bid);
                claimed_tanks.insert(tank_id);
                orders.push(PlannedOrder {
                    unit: tank_id,
                    task: IssuedTask::EnterBunker,
                    objective: Some(bid),
                    post: None,
                    command: Command::clicked_mission(
                        tank_id,
                        MissionType::Enter,
                        TargetKind::Entity(bid),
                    ),
                });
            }
        }
        orders
    }

    /// Magnetron (`TELE`) lift-and-drop micro:
    /// 1) When a Magnetron holds an enemy vehicle aloft (`lift.target() == Some`)
    ///    and that lifted vehicle passes over **water** (instant drown kill),
    ///    **another enemy vehicle** (crushes both), or an **enemy building**
    ///    (heavy crush damage), immediately issue `Command::Stop` to drop it!
    /// 2) While the Magnetron is actively pulling a lifted vehicle that has not
    ///    yet crossed a drop-kill cell, mark it busy so `plan_attack`/`plan_guard`
    ///    do not interrupt the magnetic beam and prematurely drop it on empty ground.
    fn plan_magnetron_micro(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
    ) -> (Vec<PlannedOrder>, BTreeSet<u64>) {
        let mut orders = Vec::new();
        let mut busy = BTreeSet::new();
        let is_campaign = self.is_campaign_mode();
        let is_kill_drop_cell = |pos: (u16, u16), ignore_id: u64| {
            let over_water = self
                .resolved_terrain
                .as_ref()
                .and_then(|terrain| terrain.cell(pos.0, pos.1))
                .is_some_and(|cell| {
                    cell.land_type == crate::rules::terrain_rules::LandType::Water.as_index()
                });
            if over_water {
                return true;
            }
            let over_enemy_tank = self
                .substrate
                .entities
                .values_of_category(EntityCategory::Unit)
                .any(|other| {
                    let oid = other.stable_id();
                    oid != ignore_id
                        && other.owner() != rts.owner
                        && !other.lift.swap_active()
                        && self.order_actor_admits(oid)
                        && !(is_campaign && self.campaign_protected_entity(oid))
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, rts.owner, other.owner())
                        && squads::cell_distance(pos, (other.position.rx(), other.position.ry()))
                            <= 1
                });
            if over_enemy_tank {
                return true;
            }
            self.substrate
                .entities
                .values_of_category(EntityCategory::Structure)
                .any(|bld| {
                    let bid = bld.stable_id();
                    bld.owner() != rts.owner
                        && self.order_actor_admits(bid)
                        && !(is_campaign && self.campaign_protected_entity(bid))
                        && !self
                            .house_alliances
                            .is_allied(&self.interner, rts.owner, bld.owner())
                        && self
                            .houses
                            .get(&bld.owner())
                            .is_some_and(|h| !h.is_defeated() && !h.multiplay_passive())
                        && {
                            let (bx, by) = (bld.position.rx(), bld.position.ry());
                            let (w, h) = self
                                .entity_object_type(bld, rules)
                                .map_or((2, 2), |ty| ty.foundation.dimensions());
                            pos.0 >= bx
                                && pos.0 < bx.saturating_add(w as u16)
                                && pos.1 >= by
                                && pos.1 < by.saturating_add(h as u16)
                        }
                })
        };
        for unit in units {
            let Some(actor) = self.substrate.entities.get(unit.id) else {
                continue;
            };
            if let Some(lifted_id) = actor.lift.target() {
                if let Some(lifted) = self.substrate.entities.get(lifted_id) {
                    let lpos = (lifted.position.rx(), lifted.position.ry());
                    if is_kill_drop_cell(lpos, lifted_id) {
                        orders.push(PlannedOrder {
                            unit: unit.id,
                            task: IssuedTask::MagnetronDrop,
                            objective: Some(lifted_id),
                            post: Some(lpos),
                            command: Command::Stop { entity_id: unit.id },
                        });
                    }
                    // Protect active pull from being overwritten by Move/AttackMove.
                    busy.insert(unit.id);
                }
                continue;
            }
            // Proactive Magnetron target selection: when idle/not lifting, prefer
            // lifting an in-range enemy vehicle whose pull trajectory back toward
            // the Magnetron crosses water, another enemy vehicle, or an enemy building.
            let is_magnetron = self.entity_object_type(actor, rules).is_some_and(|ty| {
                ty.id.eq_ignore_ascii_case("TELE")
                    || ty
                        .weapon_at(0)
                        .and_then(|w| rules.weapon(w))
                        .and_then(|w| rules.weapon_warhead(w))
                        .is_some_and(|wh| wh.is_locomotor)
            });
            if !is_magnetron {
                continue;
            }
            let mpos = (unit.rx, unit.ry);
            let best_victim = self
                .substrate
                .entities
                .values_of_category(EntityCategory::Unit)
                .filter_map(|enemy| {
                    let eid = enemy.stable_id();
                    if enemy.owner() == rts.owner
                        || !self.order_actor_admits(eid)
                        || enemy.lift.swap_active()
                        || (is_campaign && self.campaign_protected_entity(eid))
                        || self
                            .house_alliances
                            .is_allied(&self.interner, rts.owner, enemy.owner())
                        || self
                            .houses
                            .get(&enemy.owner())
                            .is_none_or(|h| h.is_defeated() || h.multiplay_passive())
                    {
                        return None;
                    }
                    let epos = (enemy.position.rx(), enemy.position.ry());
                    let dist = squads::cell_distance(mpos, epos);
                    if dist == 0 || dist > 10 {
                        return None;
                    }
                    // Sample intermediate cells along the straight pull line from
                    // enemy -> magnetron to check if lifting drags it over a kill cell.
                    let steps = dist.max(1) as i32;
                    let crosses_kill_cell = (1..steps).any(|s| {
                        let cx = (i32::from(epos.0) * (steps - s) + i32::from(mpos.0) * s) / steps;
                        let cy = (i32::from(epos.1) * (steps - s) + i32::from(mpos.1) * s) / steps;
                        (cx >= 0 && cy >= 0)
                            && is_kill_drop_cell((cx as u16, cy as u16), eid)
                    });
                    crosses_kill_cell.then_some((dist, eid))
                })
                .min();
            if let Some((_, victim_id)) = best_victim {
                if !self.same_order(rts, unit.id, IssuedTask::Attack, Some(victim_id), None) {
                    orders.push(PlannedOrder {
                        unit: unit.id,
                        task: IssuedTask::Attack,
                        objective: Some(victim_id),
                        post: None,
                        command: Command::Attack {
                            attacker_id: unit.id,
                            target_id: victim_id,
                        },
                    });
                }
                busy.insert(unit.id);
            }
        }
        (orders, busy)
    }

    /// Fire any charged superweapons owned by `owner` (Nuke, Weather Storm,
    /// Psychic Dominator, Genetic Mutator, Paradrop, Spy Plane, Psychic Reveal,
    /// Iron Curtain) so late-game delegated AI never sits on idle superweapons
    /// while enemy AI fires theirs.
    fn delegated_fire_superweapons(
        &self,
        owner: InternedId,
        rules: &RuleSet,
        units: &[UnitFacts],
        send: &mut impl FnMut(Command),
    ) {
        use crate::rules::superweapon_type::SuperWeaponKind;

        let Some(house_sw) = self.super_weapons.get(&owner) else {
            return;
        };
        let has_any_ready = house_sw.values().any(|s| s.is_ready());
        if !has_any_ready {
            return;
        }
        let own_structures: Vec<(u16, u16)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter(|e| e.owner() == owner && self.order_actor_admits(e.stable_id()))
            .map(|e| (e.position.rx(), e.position.ry()))
            .collect();
        let enemy_structures: Vec<((u16, u16), i32)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|e| {
                if e.owner() == owner
                    || !self.order_actor_admits(e.stable_id())
                    || self
                        .house_alliances
                        .is_allied(&self.interner, owner, e.owner())
                    || self
                        .houses
                        .get(&e.owner())
                        .is_none_or(|h| h.is_defeated() || h.multiplay_passive())
                {
                    return None;
                }
                let ty = self.entity_object_type(e, rules)?;
                let weight = if ty.super_weapon.is_some() {
                    120
                } else if ty.construction_yard {
                    100
                } else if ty.weapons_factory || is_tech_center(rules, ty) {
                    70
                } else if is_refinery_building(rules, ty) {
                    55
                } else if is_defense_turret(rules, ty) {
                    40
                } else if ty.power > 0 {
                    30
                } else {
                    20
                };
                Some(((e.position.rx(), e.position.ry()), weight))
            })
            .collect();
        let enemy_infantry: Vec<(u16, u16)> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Infantry)
            .filter(|e| {
                e.owner() != owner
                    && self.order_actor_admits(e.stable_id())
                    && !self
                        .house_alliances
                        .is_allied(&self.interner, owner, e.owner())
                    && self
                        .houses
                        .get(&e.owner())
                        .is_some_and(|h| !h.is_defeated() && !h.multiplay_passive())
            })
            .map(|e| (e.position.rx(), e.position.ry()))
            .collect();

        for name in &rules.super_weapon_order {
            let Some(sw) = rules.super_weapon(name) else {
                continue;
            };
            let Some(sw_type_id) = self.interner.get(name) else {
                continue;
            };
            if !house_sw.get(&sw_type_id).is_some_and(|s| s.is_ready()) {
                continue;
            }
            let target: Option<(u16, u16)> = match sw.kind {
                SuperWeaponKind::MultiMissile
                | SuperWeaponKind::LightningStorm
                | SuperWeaponKind::PsychicDominator => enemy_structures
                    .iter()
                    .filter(|&&(pt, _)| {
                        own_structures
                            .iter()
                            .all(|&own| squads::cell_distance(pt, own) > 10)
                    })
                    .map(|&(pt, base_w)| {
                        let cluster_w: i32 = enemy_structures
                            .iter()
                            .filter(|&&(other, _)| squads::cell_distance(pt, other) <= 7)
                            .map(|&(_, w)| w)
                            .sum();
                        (cluster_w + base_w, pt)
                    })
                    .max_by_key(|&(score, pt)| (score, std::cmp::Reverse(pt)))
                    .map(|(_, pt)| pt),
                SuperWeaponKind::GeneticConverter => enemy_infantry
                    .iter()
                    .map(|&pt| {
                        let count = enemy_infantry
                            .iter()
                            .filter(|&&other| squads::cell_distance(pt, other) <= 4)
                            .count();
                        (count, pt)
                    })
                    .filter(|&(count, _)| count >= 3)
                    .max_by_key(|&(count, pt)| (count, std::cmp::Reverse(pt)))
                    .map(|(_, pt)| pt),
                SuperWeaponKind::AmerParaDrop | SuperWeaponKind::ParaDrop => {
                    let anchor = self.rts_defense_anchor(owner, units);
                    let valid = (anchor != (0, 0)
                        && self.map_cell_in_bounds((anchor.0 as i16, anchor.1 as i16)))
                    .then_some(anchor);
                    valid
                }
                SuperWeaponKind::SpyPlane | SuperWeaponKind::PsychicReveal => enemy_structures
                    .iter()
                    .max_by_key(|&&(pt, w)| (w, std::cmp::Reverse(pt)))
                    .map(|&(pt, _)| pt),
                SuperWeaponKind::IronCurtain => {
                    let armor_pts: Vec<(u16, u16)> = units
                        .iter()
                        .filter(|u| {
                            self.substrate
                                .entities
                                .get(u.id)
                                .is_some_and(|e| e.category() == EntityCategory::Unit)
                        })
                        .map(|u| (u.rx, u.ry))
                        .collect();
                    armor_pts
                        .iter()
                        .filter(|&&pt| {
                            enemy_structures
                                .iter()
                                .any(|&(e_pt, _)| squads::cell_distance(pt, e_pt) <= 14)
                        })
                        .map(|&pt| {
                            let count = armor_pts
                                .iter()
                                .filter(|&&other| squads::cell_distance(pt, other) <= 3)
                                .count();
                            (count, pt)
                        })
                        .filter(|&(count, _)| count >= 3)
                        .max_by_key(|&(count, pt)| (count, std::cmp::Reverse(pt)))
                        .map(|(_, pt)| pt)
                }
                _ => None,
            };
            if let Some((target_rx, target_ry)) = target
                && self.map_cell_in_bounds((target_rx as i16, target_ry as i16))
            {
                send(Command::LaunchSuperWeapon {
                    sw_type_id,
                    target_rx,
                    target_ry,
                });
            }
        }
    }

    /// Harvester territory & periodic stall watchdog:
    /// 1) Redirect any harvester in or heading toward hostile territory to safe
    ///    ore or home refinery;
    /// 2) Wake any idle / `WaitNoOre` / Stop / Sleep harvester or any harvester
    ///    heading toward a depleted ore cell;
    /// 3) Periodically detect harvesters stuck in place on distant ore runs and
    ///    alternate between fresh safe ore and returning to a refinery to un-jam;
    /// 4) Pack up dry deployed Yuri Slave Miners (`YAREFN`) when outer ore waits.
    fn plan_harvester_safety(&self, rts: &mut PlayerRts, rules: &RuleSet) -> Vec<PlannedOrder> {
        let territory =
            crate::sim::miner::ore_scan::EnemyTerritoryAvoidance::for_owner(self, rts.owner);
        let mut safe_refineries: Vec<_> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|actor| {
                let id = actor.stable_id();
                if actor.owner() != rts.owner
                    || !self.order_actor_admits(id)
                    || actor.building_down()
                    || actor.in_construction_bstate()
                {
                    return None;
                }
                let ty = self.entity_object_type(actor, rules)?;
                (is_refinery_building(rules, ty) || ty.resource_destination)
                    .then_some(((actor.position.rx(), actor.position.ry()), id, ty.id.as_str()))
            })
            .collect();
        safe_refineries.sort();
        let anchor = self.rts_defense_anchor(rts.owner, &[]);
        let safe_ore = self.find_best_ore_target(rts.owner, rules, 0, 220);
        let outer_ore = self.find_best_ore_target(rts.owner, rules, 18, 220);

        let mut live_harvesters = BTreeSet::new();
        let mut orders = Vec::new();
        for actor in self.substrate.entities.values_of_category(EntityCategory::Unit) {
            let id = actor.stable_id();
            if actor.owner() != rts.owner
                || !actor.is_harvester()
                || !self.order_actor_admits(id)
                || self.directly_piloted(id)
                || rts.manual_claims.contains(&id)
            {
                continue;
            }
            live_harvesters.insert(id);
            let pos = (actor.position.rx(), actor.position.ry());
            let mission = actor.mission.effective().known();
            // Only Harvest owns the miner cursor. Mission_Harvest state 2
            // (0x0073EB2C) targets a queue cell, deliberately off the ore.
            // Leave that route and the wait for a free bay to the miner FSM.
            let miner_state = if actor.mission.current().known() == Some(MissionType::Harvest) {
                actor.miner_state()
            } else {
                None
            };
            let loaded = actor.miner.as_ref().is_some_and(|m| !m.cargo().is_empty());
            let full = loaded && actor.miner.as_ref().is_some_and(|m| m.is_full());
            if matches!(miner_state, Some(MinerState::Harvest | MinerState::ReturnToRefinery | MinerState::Dock))
                || (full && miner_state == Some(MinerState::SearchOre))
                || matches!(mission, Some(MissionType::Enter | MissionType::Unload))
            {
                rts.harvester_watch.insert(id, (pos, 0, 0));
                continue;
            }
            let (stuck_visits, retries) = match rts.harvester_watch.get(&id).copied() {
                Some((last_pos, visits, r)) if last_pos == pos => (visits.saturating_add(1), r),
                _ => (0, 0),
            };
            rts.harvester_watch.insert(id, (pos, stuck_visits, retries));

            if mission == Some(MissionType::Return) && stuck_visits < 10 {
                continue;
            }
            let nav_cell = match actor.navigation.nav_com() {
                Some(crate::sim::components::NavTargetRef::Cell { rx, ry }) => Some((rx, ry)),
                _ => None,
            };
            let nav_hostile = nav_cell.is_some_and(|cell| {
                territory
                    .as_ref()
                    .is_some_and(|t| t.is_hostile_cell(cell))
            });
            let pos_hostile = territory.as_ref().is_some_and(|t| t.is_hostile_cell(pos));
            // A previous move can leave a loaded War Miner guarding just
            // outside the refinery. Enter the building by ID so the dock's
            // normal HELLO, queuing and payment logic owns the visit.
            let idle = actor.navigation.nav_com().is_none() && matches!(
                mission,
                None | Some(MissionType::Guard | MissionType::AreaGuard | MissionType::Stop
                    | MissionType::Sleep | MissionType::Move)
            );
            if loaded && !nav_hostile && !pos_hostile
                && (idle || miner_state == Some(MinerState::WaitNoOre)
                || (stuck_visits >= 10 && mission == Some(MissionType::Move)))
            {
                let Some(ty) = self.entity_object_type(actor, rules) else { continue };
                let Some(&(cell, bay, _)) = safe_refineries.iter()
                    .filter(|(_, bay, name)| {
                        ty.dock.iter().any(|d| d.eq_ignore_ascii_case(name))
                            && crate::sim::miner::miner_system::accepts_miner_return(
                                self, rules, id, *bay,
                            )
                    })
                    .min_by_key(|(cell, _, _)| squads::cell_distance(pos, *cell))
                else {
                    // Retry next visit if all valid bays are busy. A Move
                    // onto an occupied foundation cannot transfer cargo.
                    continue;
                };
                rts.harvester_watch.insert(id, (pos, 0, 0));
                orders.push(PlannedOrder {
                    unit: id,
                    task: IssuedTask::RetreatHarvester,
                    objective: Some(bay),
                    post: Some(cell),
                    command: Command::clicked_mission(id, MissionType::Enter, TargetKind::Entity(bay)),
                });
                continue;
            }
            if nav_hostile || pos_hostile {
                let fallback = safe_ore
                    .or_else(|| {
                        safe_refineries
                            .iter()
                            .map(|&(cell, _, _)| cell)
                            .min_by_key(|&r| squads::cell_distance(pos, r))
                    })
                    .or_else(|| {
                        (anchor != (0, 0)
                            && territory.as_ref().is_none_or(|t| !t.is_hostile_cell(anchor)))
                        .then_some(anchor)
                    });
                let Some(dest) = fallback else {
                    continue;
                };
                if self.same_order(rts, id, IssuedTask::RetreatHarvester, None, Some(dest)) {
                    continue;
                }
                let command = if safe_ore == Some(dest) {
                    Command::clicked_mission(
                        id,
                        MissionType::Harvest,
                        TargetKind::Cell(dest.0, dest.1),
                    )
                } else {
                    Command::Move {
                        entity_id: id,
                        target_rx: dest.0,
                        target_ry: dest.1,
                    }
                };
                orders.push(PlannedOrder {
                    unit: id,
                    task: IssuedTask::RetreatHarvester,
                    objective: None,
                    post: Some(dest),
                    command,
                });
                continue;
            }
            let dest_depleted = mission == Some(MissionType::Harvest)
                && nav_cell.is_some_and(|cell| {
                    self.overlay_grid.as_ref().is_some_and(|grid| {
                        crate::sim::tiberium::tiberium_cell_view(
                            grid,
                            rules.overlay_registry(),
                            &rules.tiberium_types,
                            cell,
                        )
                        .is_ok_and(|view| view.is_none_or(|v| v.nominal_value <= 0))
                    })
                });
            let stalled_idle = miner_state == Some(MinerState::WaitNoOre)
                || (actor.navigation.nav_com().is_none()
                    && matches!(
                        mission,
                        None | Some(
                            MissionType::Guard
                                | MissionType::AreaGuard
                                | MissionType::Stop
                                | MissionType::Sleep
                        )
                    ))
                || (mission == Some(MissionType::Harvest)
                    && actor.navigation.nav_com().is_none()
                    && stuck_visits >= 2)
                || dest_depleted
                || stuck_visits >= 10;
            if stalled_idle {
                let nearest_ref = safe_refineries
                    .iter()
                    .map(|&(cell, _, _)| cell)
                    .min_by_key(|&r| squads::cell_distance(pos, r));
                let alternate_to_ref = (mission == Some(MissionType::Return)
                    || (stuck_visits >= 10 && retries % 2 == 1))
                    && nearest_ref.is_some_and(|r| squads::cell_distance(pos, r) > 4);
                let ore_pick = if safe_ore.is_some() && safe_ore != nav_cell {
                    safe_ore
                } else {
                    outer_ore.or(safe_ore)
                };
                let (dest, command) = if alternate_to_ref && let Some(r) = nearest_ref {
                    (
                        r,
                        Command::Move {
                            entity_id: id,
                            target_rx: r.0,
                            target_ry: r.1,
                        },
                    )
                } else if let Some(ore) = ore_pick {
                    (
                        ore,
                        Command::clicked_mission(
                            id,
                            MissionType::Harvest,
                            TargetKind::Cell(ore.0, ore.1),
                        ),
                    )
                } else {
                    continue;
                };
                rts.harvester_watch
                    .insert(id, (pos, 0, retries.wrapping_add(1)));
                orders.push(PlannedOrder {
                    unit: id,
                    task: IssuedTask::RetreatHarvester,
                    objective: None,
                    post: Some(dest),
                    command,
                });
            }
        }
        rts.harvester_watch
            .retain(|id, _| live_harvesters.contains(id));
        // Relocate depleted deployed Yuri Slave Miners (`YAREFN`) to unserved outer ore.
        // Skip in Campaign mode so miners never trek blindly into unrevealed triggers.
        if !self.is_campaign_mode()
            && let Some(outer) = outer_ore
            && let Some(grid) = self.overlay_grid.as_ref()
            && safe_refineries.len() >= 1
        {
            let overlay_reg = rules.overlay_registry();
            for actor in self.substrate.entities.values_of_category(EntityCategory::Structure) {
                let id = actor.stable_id();
                if actor.owner() != rts.owner
                    || !self.order_actor_admits(id)
                    || actor.building_down()
                    || actor.in_construction_bstate()
                {
                    continue;
                }
                let Some(ty) = self.entity_object_type(actor, rules) else {
                    continue;
                };
                if ty.enslaves.is_none() || ty.undeploys_into.is_none() {
                    continue;
                }
                let pos = (actor.position.rx(), actor.position.ry());
                if squads::cell_distance(pos, outer) < 20 {
                    continue;
                }
                let mut local_ore = false;
                let min_x = pos.0.saturating_sub(14).max(1);
                let max_x = (i32::from(pos.0) + 14).min(i32::from(grid.width().saturating_sub(2))) as u16;
                let min_y = pos.1.saturating_sub(14).max(1);
                let max_y = (i32::from(pos.1) + 14).min(i32::from(grid.height().saturating_sub(2))) as u16;
                'ore_scan: for ry in min_y..=max_y {
                    for rx in min_x..=max_x {
                        if let Ok(Some(view)) = crate::sim::tiberium::tiberium_cell_view(
                            grid,
                            overlay_reg,
                            &rules.tiberium_types,
                            (rx, ry),
                        ) && view.nominal_value > 0
                        {
                            local_ore = true;
                            break 'ore_scan;
                        }
                    }
                }
                if !local_ore {
                    orders.push(PlannedOrder {
                        unit: id,
                        task: IssuedTask::RetreatHarvester,
                        objective: None,
                        post: Some(outer),
                        command: Command::DeployMcv { entity_id: id },
                    });
                    break;
                }
            }
        }
        orders.sort_by_key(|o| o.unit);
        orders
    }

    /// Yuri Mind-Control-to-Grinder cash loop: send enemy units captured via
    /// Psychic Towers, Yuri Clones, Masterminds, or Yuri Prime directly into
    /// the nearest friendly Grinder (`YAGRND`) for a 100% credit refund and to
    /// immediately free mind-control capacity for the next enemy unit.
    fn plan_yuri_grinder_harvest(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
    ) -> Vec<PlannedOrder> {
        let mut grinders: Vec<(u64, (u16, u16))> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|actor| {
                let id = actor.stable_id();
                if actor.owner() != rts.owner
                    || !self.order_actor_admits(id)
                    || actor.building_down()
                    || actor.in_construction_bstate()
                {
                    return None;
                }
                self.entity_object_type(actor, rules)
                    .is_some_and(|ty| ty.grinding)
                    .then_some((id, (actor.position.rx(), actor.position.ry())))
            })
            .collect();
        if grinders.is_empty() {
            return Vec::new();
        }
        grinders.sort_by_key(|&(id, _)| id);

        let mut victims: Vec<(u64, u64, u32)> = Vec::new();
        for actor in self.substrate.entities.values() {
            let id = actor.stable_id();
            if actor.owner() != rts.owner
                || self.directly_piloted(id)
                || rts.manual_claims.contains(&id)
                || !matches!(
                    actor.category(),
                    EntityCategory::Unit | EntityCategory::Infantry
                )
                || !self.order_actor_admits(id)
                || !actor.seldom.mind_control.is_mind_controlled()
            {
                continue;
            }
            let pos = (actor.position.rx(), actor.position.ry());
            let Some(&(grinder_id, gpos)) = grinders
                .iter()
                .min_by_key(|&&(_, gp)| squads::cell_distance(pos, gp))
            else {
                continue;
            };
            let dist = squads::cell_distance(pos, gpos);
            let controlled_by_tower = actor
                .seldom
                .mind_control
                .controller()
                .and_then(|cid| self.substrate.entities.get(cid))
                .is_some_and(|c| c.category() == EntityCategory::Structure);
            if dist <= 42 || controlled_by_tower {
                victims.push((id, grinder_id, dist));
            }
        }
        victims.sort_by_key(|&(id, _, dist)| (dist, id));

        let mut orders = Vec::new();
        for (victim_id, grinder_id, _) in victims {
            let already_eating = self
                .substrate
                .entities
                .get(victim_id)
                .is_some_and(|e| e.mission.effective().known() == Some(MissionType::Eaten));
            if already_eating
                || rts.ordered.get(&victim_id).copied()
                    == Some(IssuedOrder {
                        task: IssuedTask::Grind,
                        objective: Some(grinder_id),
                        post: None,
                    })
            {
                continue;
            }
            orders.push(PlannedOrder {
                unit: victim_id,
                task: IssuedTask::Grind,
                objective: Some(grinder_id),
                post: None,
                command: Command::clicked_mission(
                    victim_id,
                    MissionType::Eaten,
                    TargetKind::Entity(grinder_id),
                ),
            });
        }
        orders
    }

    /// Send heavily damaged (< 55% HP) expensive combat vehicles near home to a
    /// friendly Service Depot (`GADEPT`/`NADEPT`) for automatic repair instead
    /// of losing them.
    fn plan_depot_vehicle_repair(
        &self,
        rts: &PlayerRts,
        rules: &RuleSet,
        units: &[UnitFacts],
    ) -> Vec<PlannedOrder> {
        let owner_name = self.interner.resolve(rts.owner);
        if production::credits_for_owner(self, owner_name) < 350 {
            return Vec::new();
        }
        let mut depots: Vec<(u64, (u16, u16))> = self
            .substrate
            .entities
            .values_of_category(EntityCategory::Structure)
            .filter_map(|actor| {
                let id = actor.stable_id();
                if actor.owner() != rts.owner
                    || !self.order_actor_admits(id)
                    || actor.building_down()
                    || actor.in_construction_bstate()
                {
                    return None;
                }
                self.entity_object_type(actor, rules)
                    .is_some_and(|ty| ty.unit_repair && !ty.grinding)
                    .then_some((id, (actor.position.rx(), actor.position.ry())))
            })
            .collect();
        if depots.is_empty() {
            return Vec::new();
        }
        depots.sort_by_key(|&(id, _)| id);

        // Never queue multiple tanks onto a single depot pad (they block each
        // other and deadlock in `MissionType::Repair`), and skip repairs when
        // credits are too low to finish healing.
        let owner_name = self.interner.resolve(rts.owner).to_string();
        if production::credits_for_owner(self, &owner_name) < 300 {
            return Vec::new();
        }
        let already_repairing = rts
            .ordered
            .values()
            .filter(|order| order.task == IssuedTask::RepairUnit)
            .count()
            + self
                .substrate
                .entities
                .values_of_category(EntityCategory::Unit)
                .filter(|actor| {
                    actor.owner() == rts.owner
                        && self.order_actor_admits(actor.stable_id())
                        && actor.mission.effective().known() == Some(MissionType::Repair)
                        && !rts
                            .ordered
                            .get(&actor.stable_id())
                            .is_some_and(|o| o.task == IssuedTask::RepairUnit)
                })
                .count();
        if already_repairing >= 1 {
            return Vec::new();
        }

        let mut orders = Vec::new();
        for unit in units {
            let Some(actor) = self.substrate.entities.get(unit.id) else {
                continue;
            };
            if actor.category() != EntityCategory::Unit {
                continue;
            }
            let Some(ty) = self.entity_object_type(actor, rules) else {
                continue;
            };
            if ty.cost < 700 || ty.strength <= 0 || unit.health * 100 >= ty.strength * 45 {
                continue;
            }
            if actor.mission.effective().known() == Some(MissionType::Repair)
                || actor.attack_target.target().is_some()
            {
                continue;
            }
            let pos = (unit.rx, unit.ry);
            let Some(&(depot_id, dpos)) = depots
                .iter()
                .min_by_key(|&&(_, dp)| squads::cell_distance(pos, dp))
            else {
                continue;
            };
            if squads::cell_distance(pos, dpos) > 18 {
                continue;
            }
            if rts.ordered.get(&unit.id).copied()
                == Some(IssuedOrder {
                    task: IssuedTask::RepairUnit,
                    objective: Some(depot_id),
                    post: None,
                })
            {
                continue;
            }
            orders.push(PlannedOrder {
                unit: unit.id,
                task: IssuedTask::RepairUnit,
                objective: Some(depot_id),
                post: None,
                command: Command::clicked_mission(
                    unit.id,
                    MissionType::Repair,
                    TargetKind::Entity(depot_id),
                ),
            });
            break;
        }
        orders
    }
}

#[derive(Default)]
struct BuildingCounts {
    power_plants: usize,
    refineries: usize,
    barracks: usize,
    radars: usize,
    tech_centers: usize,
    ore_purifiers: usize,
    industrial_plants: usize,
    airfields: usize,
    superweapons: usize,
    service_depots: usize,
    grinders: usize,
    tank_bunkers: usize,
    defenses: usize,
    aa_defenses: usize,
    ground_defenses: usize,
}

fn is_refinery_building(rules: &RuleSet, ty: &ObjectType) -> bool {
    ty.refinery
        || rules
            .build_refinery_types
            .iter()
            .any(|refinery| refinery.eq_ignore_ascii_case(&ty.id))
}

fn is_tech_center(rules: &RuleSet, ty: &ObjectType) -> bool {
    rules.is_build_tech(&ty.id) && !ty.naval
}

fn is_defense_turret(rules: &RuleSet, ty: &ObjectType) -> bool {
    !ty.wall
        && !ty.gate
        && !ty.naval
        && !ty.construction_yard
        && !is_refinery_building(rules, ty)
        && !ty.weapons_factory
        && ty.deploys_into.is_none()
        && ty.undeploys_into.is_none()
        && ty.power <= 0
        && ty.factory_type().is_none()
        && ty.super_weapon.is_none()
        && (ty.primary().is_some()
            || ty.anti_air_value > 0
            || ty.anti_armor_value > 0
            || ty.anti_infantry_value > 0)
}

fn cell_in_mcv_exclusion((rx, ry): (u16, u16), (ox, oy, w, h): (i16, i16, i16, i16)) -> bool {
    let x = i16::try_from(rx).unwrap_or(i16::MAX);
    let y = i16::try_from(ry).unwrap_or(i16::MAX);
    x >= ox.saturating_sub(1)
        && x <= ox.saturating_add(w)
        && y >= oy.saturating_sub(1)
        && y <= oy.saturating_add(h)
}

/// Best warhead damage multiplier against structure armor classes
/// (`wood`=6, `steel`=7, `concrete`=8) across the unit's primary/deployed weapons.
/// Units like Desolator (`DESO`) and Sniper (`SNIPE`) score `0.0` here because
/// their warheads cannot damage structures at all.
fn warhead_building_effectiveness(rules: &RuleSet, ty: &ObjectType) -> f64 {
    let mut best = 0.0_f64;
    let check_slots = if ty.deployer && ty.deploy_fire { 2 } else { 1 };
    for slot in 0..check_slots.min(ty.weapon_record_count()) {
        let Some(wname) = ty.weapon_at(slot) else {
            continue;
        };
        let Some(weapon) = rules.weapon(wname) else {
            continue;
        };
        if weapon.damage <= 0 || weapon.range_leptons < 512 {
            continue;
        }
        let Some(wh) = rules.weapon_warhead(weapon) else {
            best = best.max(0.5);
            continue;
        };
        for armor_idx in [6_usize, 7, 8] {
            let mult = f64::from_bits(
                wh.interaction(crate::rules::armor::ArmorId::from_index(armor_idx))
                    .multiplier()
                    .bits(),
            );
            if mult.is_finite() {
                best = best.max(mult);
            }
        }
    }
    best
}

/// Whether `ty`'s primary weapon is a mind-control weapon (`YURI`, `YURIPR`,
/// `MIND`), enabling Yuri's capture-and-grind economy.
fn is_mind_controller(rules: &RuleSet, ty: &ObjectType) -> bool {
    ty.weapon_at(0)
        .and_then(|name| rules.weapon(name))
        .and_then(|w| rules.weapon_warhead(w))
        .is_some_and(|wh| wh.mind_control)
}

/// Per-type hard cap for delegated Player RTS production so niche, hero, or
/// non-siege specialist infantry (SEAL, Tanya, Desolator, Sniper, Chrono
/// Legionnaire, etc.) are never spammed at the expense of cost-effective core
/// frontline armies.
fn delegated_unit_cap(rules: &RuleSet, ty: &ObjectType, infantry_count: usize) -> Option<usize> {
    if ty.build_limit == 1
        || ty.id.eq_ignore_ascii_case("TANY")
        || ty.id.eq_ignore_ascii_case("BORIS")
        || ty.id.eq_ignore_ascii_case("YURIPR")
    {
        return Some(1);
    }
    // Chaos Drone (`CAOS`) deals zero damage to structures/armor; never spam it
    // instead of real frontline tanks (`LTNK`/`YTNK`).
    if ty.id.eq_ignore_ascii_case("CAOS") {
        return Some(0);
    }
    // Cap light AA transports (`HTK` Flak Track, `FV` IFV) and fragile/niche
    // siege vehicles (`TELE` Magnetron, `V3`, `SCHP`) so they support a heavy
    // tank frontline instead of replacing it.
    if ty.id.eq_ignore_ascii_case("HTK")
        || ty.id.eq_ignore_ascii_case("FV")
    {
        return Some(4);
    }
    if ty.id.eq_ignore_ascii_case("V3")
        || ty.id.eq_ignore_ascii_case("SCHP")
    {
        return Some(3);
    }
    if ty.id.eq_ignore_ascii_case("TELE") {
        return Some(4);
    }
    if is_mind_controller(rules, ty) {
        // Cap Yuri Clones (`YURI`) at 3 and Masterminds (`MIND`) at 2 so Yuri
        // captures enemy armor/harvesters into the Grinder without over-spending.
        return Some(if matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle) {
            2
        } else {
            3
        });
    }
    if !matches!(ty.category, crate::rules::object_type::ObjectCategory::Infantry) {
        return None;
    }
    if ty.detect_disguise
        || ty.id.eq_ignore_ascii_case("ADOG")
        || ty.id.eq_ignore_ascii_case("DOG")
    {
        return Some(2);
    }
    if crate::sim::ai_unit_choice::is_basic_combat_infantry_type(&ty.id) {
        return None;
    }
    if crate::sim::ai_unit_choice::is_navy_seal_type(&ty.id)
        || ty.id.eq_ignore_ascii_case("DESO")
        || ty.id.eq_ignore_ascii_case("SNIPE")
        || ty.id.eq_ignore_ascii_case("CLEG")
    {
        return Some(2);
    }
    let bld_eff = warhead_building_effectiveness(rules, ty);
    if ty.cost >= 450 && bld_eff < 0.15 {
        return Some(2);
    }
    if ty.cost >= 450 {
        return Some((infantry_count / 4).clamp(2, 4));
    }
    if ty.cost >= 250 {
        // Mid-cost support troopers (GGI, Flak Trooper): useful mix, but never
        // displace the cheap GI/Conscript/Initiate swarm backbone.
        return Some((infantry_count / 2).clamp(3, 7));
    }
    None
}

/// RA2 pro harvester scaling target ("五牛两重、六牛三重"):
/// - 1 WF -> 3-4 standard harvesters
/// - 2 WF -> 5 standard harvesters ("五牛两重")
/// - 3+ WF -> 6 standard harvesters ("六牛三重")
/// Yuri Slave Miners (`SMIN`/`YAREFN`, 5 slaves each) scale to 3-4.
fn delegated_harvester_target(
    refineries: i32,
    war_factories: i32,
    vehicle_count: usize,
    enemy_near_base: bool,
    uses_slave_miners: bool,
) -> i32 {
    if war_factories <= 0 || refineries <= 0 {
        return 0;
    }
    if uses_slave_miners {
        if war_factories >= 2 && vehicle_count >= 4 && !enemy_near_base {
            4
        } else if vehicle_count >= 3 && !enemy_near_base {
            3
        } else {
            refineries.min(3)
        }
    } else if war_factories >= 3 && vehicle_count >= 5 && !enemy_near_base {
        6
    } else if war_factories >= 2 && vehicle_count >= 4 && !enemy_near_base {
        5
    } else if vehicle_count >= 3 && !enemy_near_base {
        4.max(refineries)
    } else if vehicle_count >= 2 && !enemy_near_base {
        3.max(refineries)
    } else {
        refineries
    }
}

/// Off-map or one-shot script aircraft (`PDPLANE`, `SPYP`, `ASW`, missiles)
/// that should never trigger AA-spam or distract ground tank armies.
fn is_transient_script_aircraft(ty: &ObjectType) -> bool {
    ty.id.eq_ignore_ascii_case("PDPLANE")
        || ty.id.eq_ignore_ascii_case("SPYP")
        || ty.id.eq_ignore_ascii_case("ASW")
        || ty.id.eq_ignore_ascii_case("CMISL")
        || ty.id.eq_ignore_ascii_case("V3ROCKET")
        || ty.id.eq_ignore_ascii_case("DMISL")
}

fn delegated_combat_unit_eligible(rules: &RuleSet, ty: &ObjectType) -> bool {
    if !combat_type(ty)
        || ty.naval
        || ty.engineer
        || ty.agent
        || ty.thief
        || ty.ivan
        || ty.id.eq_ignore_ascii_case("SHAD")
    {
        return false;
    }
    let (weapon_aa, _, _) = weapon_capabilities(rules, ty);
    let is_aa = ty.anti_air_value > 0 || weapon_aa;
    if matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle)
        && ty.passengers > 1
        && ty.prevent_attack_move
        && !is_aa
    {
        return false;
    }
    let Some(name) = ty.weapon_at(0) else {
        return false;
    };
    let Some(weapon) = rules.weapon(name) else {
        return true;
    };
    if matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle)
        && ty.passengers >= 4
        && !is_aa
        && weapon.damage < 80
    {
        return false;
    }
    !weapon.suicide && weapon.damage > 0 && weapon.range_leptons >= 512
}

#[allow(clippy::too_many_arguments)]
fn strategic_army_score(
    rules: &RuleSet,
    ty: &ObjectType,
    count_owned: usize,
    aa_count: usize,
    mobile_aa_count: usize,
    heavy_armor_count: usize,
    combat_total: usize,
    _vehicle_count: usize,
    enemy_air_exists: bool,
    tech_centers: usize,
    pressure: &BTreeMap<usize, i32>,
) -> i32 {
    let (mut anti_air, ground, mut damage) = weapon_capabilities(rules, ty);
    if ty.id.eq_ignore_ascii_case("ADOG") || ty.id.eq_ignore_ascii_case("DOG") {
        anti_air = false;
    }
    let is_vehicle = matches!(ty.category, crate::rules::object_type::ObjectCategory::Vehicle);
    let is_infantry = matches!(ty.category, crate::rules::object_type::ObjectCategory::Infantry);
    let is_basic_inf = is_infantry && crate::sim::ai_unit_choice::is_basic_combat_infantry_type(&ty.id);
    let mind_ctrl = is_mind_controller(rules, ty);
    let bld_eff = warhead_building_effectiveness(rules, ty);
    let is_aa_support_inf =
        is_infantry && anti_air && ty.cost >= 250 && ty.cost <= 450 && !mind_ctrl;
    let non_siege_inf =
        is_infantry && !is_basic_inf && !is_aa_support_inf && !mind_ctrl && bld_eff < 0.15;

    let is_light_aa_transport = is_vehicle && anti_air && ty.passengers > 0 && ty.cost <= 650;
    let need_mobile_aa = if enemy_air_exists {
        // Counter real enemy air (Kirovs/Harriers/Discs) without drowning out
        // Tier-3 siege armor with 4-5 IFVs/Flak Tracks before Prism/Apoc arrive.
        let aa_cap = if tech_centers > 0 && heavy_armor_count < 14 {
            2
        } else {
            heavy_armor_count.max(2).min(4)
        };
        mobile_aa_count < aa_cap && count_owned < aa_cap
    } else {
        false
    };
    let aa_needed = if enemy_air_exists {
        aa_count < 5 || aa_count.saturating_mul(3) < combat_total.max(6)
    } else {
        // Without enemy air threats, keep at most 1-2 precautionary AA units
        // instead of letting GGI/Flak/IFV choke out core GI/Conscript/Tanks.
        aa_count < 2 && combat_total >= 6
    };
    let aa_bonus = if is_vehicle && anti_air && need_mobile_aa {
        if enemy_air_exists && mobile_aa_count < 2 {
            3800
        } else if heavy_armor_count < 3 && is_light_aa_transport {
            1200
        } else {
            3400
        }
    } else if is_light_aa_transport && !enemy_air_exists {
        -1500
    } else if is_aa_support_inf && count_owned < 5 && (enemy_air_exists || tech_centers > 0) {
        // Deployed Guardian GIs / Flak Troopers shred both Kirovs & Apocalypses at home.
        if enemy_air_exists { 3400 } else { 1900 }
    } else if anti_air && aa_needed {
        if enemy_air_exists { 3000 } else { 550 }
    } else if anti_air && !ground {
        -600
    } else if anti_air {
        if enemy_air_exists { 400 } else { 40 }
    } else {
        0
    };
    let ground_bonus = if ground { 250 } else { 0 };
    let armor_backbone = if is_vehicle && ground && ty.strength >= 300 {
        if heavy_armor_count < 4 { 1900 } else { 1350 }
    } else if is_vehicle && ground && ty.strength >= 250 {
        950
    } else {
        0
    };
    // Basic frontline infantry (`E1` GI / `E2` Conscript / `INIT` Initiate)
    // provide the strongest HP- and DPS-per-credit backbone in RA2.
    let basic_inf_swarm_bonus = if is_basic_inf {
        if count_owned < 10 {
            1350
        } else if count_owned < 18 {
            950
        } else {
            450
        }
    } else {
        0
    };
    // Penalize non-siege specialist infantry (DESO, SNIPE, SEAL) that cannot
    // damage enemy structures so they remain bounded support, never a swarm.
    let non_siege_penalty = if non_siege_inf {
        if count_owned == 0 {
            -400
        } else {
            -1400
        }
    } else {
        0
    };
    // Favor durable faction mainlines (`MTNK`, `HTNK`, `APOC`, `DISK`) while
    // keeping fragile long-range/support vehicles (`<= 220` HP) behind a 4+
    // tank frontline rather than relying on glass-cannon artillery alone.
    let fragile_siege = is_vehicle && ty.strength <= 220;
    let siege_ready = heavy_armor_count >= 2
        && (count_owned < 4 || count_owned.saturating_mul(2) <= heavy_armor_count.max(6));
    let is_specialty_tech = ty.tech_level >= 6 || ty.build_limit == 1;
    let tech_bonus = if tech_centers > 0 && is_specialty_tech && (ground || anti_air) {
        if is_infantry {
            // Tech/hero infantry are expensive situational force-multipliers,
            // NOT a replacement for basic infantry swarms or armored mainlines.
            // Only a unique BuildLimit=1 faction hero gets a one-time bonus for
            // its single allowed copy; repeatable specialists never get +2400.
            if non_siege_inf {
                0
            } else if ty.build_limit == 1 && count_owned == 0 {
                3600
            } else if count_owned == 0 {
                450
            } else {
                0
            }
        } else {
            let first_hero_bonus = if count_owned == 0 && (ty.build_limit == 1 || ty.cost >= 1000) {
                650
            } else {
                0
            };
            if fragile_siege && !siege_ready {
                550 + first_hero_bonus
            } else {
                2400 + first_hero_bonus
            }
        }
    } else {
        0
    };
    let primary_weapon = ty.weapon_at(0).and_then(|name| rules.weapon(name));
    let mut rof = primary_weapon.map_or(45, |w| w.rof.max(15));
    // Recognize deploy-fire infantry (notably GI `E1` switching to heavy MG
    // sandbag mode) so their true combat firepower is reflected.
    if is_infantry
        && ty.deployer
        && ty.deploy_fire
        && !ty.id.eq_ignore_ascii_case("DESO")
        && let Some(sec_w) = ty.weapon_at(1).and_then(|n| rules.weapon(n))
        && !sec_w.area_fire
        && sec_w.damage > 0
    {
        let sec_rof = sec_w.rof.max(15);
        let prim_dps = damage.clamp(0, 500).saturating_mul(60) / rof;
        let sec_dps = sec_w.damage.clamp(0, 500).saturating_mul(60) / sec_rof;
        if sec_dps > prim_dps {
            damage = sec_w.damage;
            rof = sec_rof;
        }
    }
    let range_leptons = primary_weapon.map_or(0, |w| w.range_leptons);
    let range_bonus = if !is_infantry
        && tech_centers > 0
        && combat_total >= 4
        && range_leptons >= 2304
        && (!fragile_siege || siege_ready)
    {
        2600
    } else if !is_infantry
        && tech_centers > 0
        && combat_total >= 4
        && range_leptons >= 2048
        && (!fragile_siege || siege_ready)
    {
        850
    } else if !is_infantry
        && tech_centers > 0
        && ty.tech_level >= 6
        && combat_total >= 4
        && heavy_armor_count >= 4
        && range_leptons >= 1792
        && (!fragile_siege || siege_ready)
    {
        1850
    } else if range_leptons >= 1792 && !non_siege_inf {
        220
    } else {
        0
    };
    let firepower = damage.clamp(0, 500).saturating_mul(60) / rof;
    let hp_score = ty.strength.max(0);
    // Basic infantry scale as a swarm (gentle diminishing returns); expensive
    // specialty infantry diminish sharply so we never spam a single niche type.
    let repeat_step = if is_basic_inf {
        35
    } else if is_aa_support_inf && (enemy_air_exists || tech_centers > 0) {
        100
    } else if non_siege_inf {
        500
    } else if is_infantry && ty.cost >= 450 {
        380
    } else if is_infantry {
        220
    } else if range_leptons >= 2304 && !is_infantry {
        85
    } else {
        180
    };
    let repeat_penalty = i32::try_from(count_owned.min(16))
        .unwrap_or(16)
        .saturating_mul(repeat_step);
    // True value-per-credit: avoid the old +300 fixed denominator that crushed
    // $100-$200 basic infantry by 2.5x-4x relative to expensive specialists.
    let cost_denom = if is_infantry {
        ty.cost.max(80).saturating_add(40)
    } else {
        ty.cost.max(1).saturating_add(220)
    };
    let value = (firepower * 3 + hp_score.clamp(0, 2000)).saturating_mul(900) / cost_denom;
    // Blend in effectiveness against observed units. A neutral prior and a
    // bounded bonus prevent a single scout from displacing the core army.
    let counter = if ground && !pressure.is_empty()
        && let Some(wh) = primary_weapon.and_then(|w| rules.weapon_warhead(w))
    {
        let mut weighted = 0_i64;
        let mut total = 6_i64;
        for (&index, &weight) in pressure {
            let armor = crate::rules::armor::ArmorId::from_index(index);
            let multiplier = f64::from_bits(wh.interaction(armor).multiplier().bits());
            let percent = (multiplier * 100.0).clamp(0.0, 180.0) as i64;
            weighted += (percent - 75) * i64::from(weight);
            total += i64::from(weight);
        }
        (weighted * 12 / total).clamp(-800, 950) as i32
    } else {
        0
    };
    // Reward bounded mind-controllers (`YURI` Clone / `MIND` Mastermind) once
    // frontline exists so Yuri can capture enemy armor/harvesters into Grinder.
    let mind_ctrl_bonus = if mind_ctrl {
        if is_vehicle && tech_centers > 0 && heavy_armor_count >= 3 && count_owned < 2 {
            2800
        } else if is_infantry && combat_total >= 10 && count_owned < 2 {
            2200
        } else {
            0
        }
    } else {
        0
    };
    (firepower.saturating_mul(2)
        + hp_score / 2
        + value.min(1900)
        + counter
        + aa_bonus
        + ground_bonus
        + armor_backbone
        + basic_inf_swarm_bonus
        + non_siege_penalty
        + mind_ctrl_bonus
        + tech_bonus
        + range_bonus)
        .saturating_sub(repeat_penalty)
}

fn weapon_capabilities(rules: &RuleSet, ty: &ObjectType) -> (bool, bool, i32) {
    let mut anti_air = false;
    let mut ground = false;
    let mut damage = 0;
    for index in 0..ty.weapon_record_count() {
        let Some(name) = ty.weapon_at(index) else {
            continue;
        };
        let Some(weapon) = rules.weapon(name) else {
            continue;
        };
        damage = damage.max(weapon.damage.max(0));
        match rules.weapon_projectile(weapon) {
            Some(projectile) => {
                anti_air |= projectile.aa;
                ground |= projectile.ag;
            }
            // A weapon naming no projectile section reads the reader's
            // defaults, AA=no / AG=yes, exactly as weapon selection does.
            None => ground = true,
        }
    }
    if ty.id.eq_ignore_ascii_case("ADOG") || ty.id.eq_ignore_ascii_case("DOG") {
        // Attack dogs carry an AA-flagged projectile in retail rules but cannot
        // shoot down aircraft/discs; never assign them to AA guard/defense slots.
        anti_air = false;
    }
    (anti_air, ground, damage)
}

fn combat_type(ty: &ObjectType) -> bool {
    !ty.resource_gatherer
        && !ty.slaved
        && !ty.id.eq_ignore_ascii_case("SLAV")
        && (0..ty.weapon_record_count()).any(|index| ty.weapon_at(index).is_some())
}

#[cfg(all(test, tests_sim_world_p_s))]
mod tests {
    use super::*;
    use crate::sim::house_state::HouseState;
    use crate::sim::world::TickLane;
    use crate::sim::world::entry_test_fixture::fixture_with_rules;
    use std::collections::BTreeSet;

    const SOLDIER_RULES: &str = "[InfantryTypes]\n2=SOLDIER\n[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n";

    /// A ground-only rifle plus an anti-air infantry and projectile, with the
    /// stock HORNET as the air threat.
    const SQUAD_RULES: &str = "[InfantryTypes]\n2=SOLDIER\n3=AAGI\n[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n[AAGI]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=AAGun\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n[AAGun]\nDamage=30\nRange=6\nWarhead=SA\nProjectile=MissileAA\n[MissileAA]\nAA=yes\nAG=no\n";

    fn const_rules_with_hq() -> String {
        format!("{SOLDIER_RULES}[BuildingTypes]\n0=CABHUT\n1=HQ\n[HQ]\nFoundation=1x1\nStrength=500\n")
    }

    fn setup(
        rules_text: &str,
    ) -> (
        Simulation,
        RuleSet,
        crate::rules::overlay_types::OverlayTypeRegistry,
        InternedId,
        InternedId,
    ) {
        let (mut sim, rules, registry) = fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, None, false, 0, 10));
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((15, 15)));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        (sim, rules, registry, player, enemy)
    }

    fn spawn(
        sim: &mut Simulation,
        rules: &RuleSet,
        registry: &crate::rules::overlay_types::OverlayTypeRegistry,
        kind: &str,
        owner: &str,
        rx: u16,
        ry: u16,
    ) -> u64 {
        sim.spawn_object_with_overlay_registry(kind, owner, rx, ry, 0, rules, registry)
            .unwrap()
    }

    fn combat_pass(sim: &mut Simulation, rules: &RuleSet) -> Vec<Command> {
        let mut controller = sim.player_rts.take().expect("controller");
        let mut generated = Vec::new();
        sim.delegated_combat(&mut controller, rules, |command| generated.push(command));
        sim.player_rts = Some(controller);
        generated
    }

    fn actor_of(command: &Command) -> Option<u64> {
        match command {
            Command::Move { entity_id, .. }
            | Command::MoveToObject { entity_id, .. }
            | Command::Stop { entity_id }
            | Command::Attack {
                attacker_id: entity_id,
                ..
            }
            | Command::AttackMove { entity_id, .. }
            | Command::Guard { entity_id, .. } => Some(*entity_id),
            _ => None,
        }
    }

    #[test]
    fn local_delegation_preserves_human_house_and_rejects_network() {
        let mut sim = Simulation::new();
        let player = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 8000, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.player_rts_delegated());
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        assert!(sim.owner_is_human(player));
        assert!(sim.set_player_rts_delegated(false));
        assert!(!sim.player_rts_delegated());
        assert!(!sim.set_player_rts_directive(RtsDirective::Normal));
        assert_eq!(sim.session.current_house(), Some(player));
        assert_eq!(production::credits_for_owner(&sim, "Americans"), 8000);
        sim.session.set_game_mode(ScenarioGameMode::Lan);
        assert!(!sim.set_player_rts_delegated(true));
    }

    #[test]
    fn campaign_quick_orders_wait_for_a_valid_order_and_leave_the_base_manual() {
        let (mut sim, rules, registry, player, _) = setup(SOLDIER_RULES);
        assert!(!sim.enable_campaign_quick_orders());
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        assert!(sim.enable_campaign_quick_orders());
        assert!(sim.player_rts_orders_available());
        assert!(!sim.player_rts_delegated());
        assert!(!sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        assert_eq!(sim.active_player_rts_directive(), None);

        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 20, 20);
        let escort = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 6, 6);
        sim.set_fps_controlled_entity(Some(leader));
        let mut commands = Vec::new();
        let mut fx = FrameEffects::default();
        sim.update_player_rts(&rules, player, Some(&registry), &mut fx, &mut commands);
        assert!(commands.is_empty());
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));

        sim.session.set_input_locked_for_test(true);
        assert!(!sim.player_rts_orders_available());
        assert!(!sim.set_player_rts_directive(RtsDirective::PlannedAttack));
        sim.update_player_rts(&rules, player, Some(&registry), &mut fx, &mut commands);
        assert!(commands.is_empty());
        sim.session.set_input_locked_for_test(false);
        sim.update_player_rts(&rules, player, Some(&registry), &mut fx, &mut commands);
        assert!(!commands.is_empty());
        assert!(commands.iter().all(|cmd| actor_of(&cmd.payload) == Some(escort)));
        assert!(!sim.player_rts_owns(player));

        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.player_rts_owns(player));
        assert!(sim.set_player_rts_delegated(false));
        assert!(!sim.player_rts_orders_available());
    }

    #[test]
    fn delegated_starting_yard_builds_with_a_retained_base_center() {
        let Some(retail) =
            crate::rules::retail_ini_fixture::retail_battle_rules_for_map("XMP03T4.MAP")
        else {
            return;
        };
        let rules = retail.rules;
        let registry = rules.overlay_registry();
        let mut sim = Simulation::with_seed(31);
        sim.intern_rule_type_ids(&rules);
        sim.resolve_type_handles(&rules);
        let player = sim.interner.intern("Americans");
        let rival = sim.interner.intern("Russians");
        let mut house = HouseState::new(player, 0, Some(player), true, 10_000, 10);
        let start = (16, 16);
        house.set_base_center(start);
        house.anchor_base_plan(start);
        sim.houses.register(house);
        sim.houses
            .register(HouseState::new(rival, 1, Some(rival), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        sim.session.game_options_mut_for_test().short_game = false;
        crate::sim::arena_fixture::flat_arena(&mut sim, &rules);
        assert!(sim.map_cell_in_bounds((start.0 as i16, start.1 as i16)));
        let yard = sim
            .spawn_object_with_overlay_registry(
                "GACNST",
                "Americans",
                start.0,
                start.1,
                0,
                &rules,
                registry,
            )
            .expect("starting construction yard");
        sim.spawn_object_with_overlay_registry("NACNST", "Russians", 25, 24, 0, &rules, registry)
            .expect("rival construction yard");
        assert!(sim.houses[&player].base_plan().nodes().is_empty());
        assert_ne!(sim.houses[&player].base_plan_center(), (0, 0));
        assert!(sim.set_player_rts_delegated(true));
        for _ in 0..900 {
            sim.advance_master_frame(
                &[],
                &rules,
                Some(registry),
                67,
                TickLane::Ordinary,
                false,
                &mut FrameEffects::default(),
            )
            .unwrap();
            if sim.substrate.entities.values().any(|building| {
                building.owner() == player
                    && building.stable_id() != yard
                    && building.category() == EntityCategory::Structure
                    && sim.order_actor_admits(building.stable_id())
            }) {
                assert!(sim.owner_is_human(player));
                return;
            }
        }
        let house = &sim.houses[&player];
        let ready = production::ready_buildings_for_owner(&sim, &rules, "Americans");
        let options = production::build_options_for_owner(&sim, &rules, "Americans");
        let enabled: Vec<_> = options
            .iter()
            .filter(|option| option.enabled)
            .map(|option| sim.interner.resolve(option.type_id))
            .collect();
        panic!(
            "RTS delegate did not place its first building at tick {}. Delegated: {}. Yards: {:?}. Plan: {:?}. Money: {}. Factory: {:?}. Ready: {:?}. Enabled: {:?}.",
            sim.session.tick(),
            sim.player_rts_delegated(),
            house.build_const_order(),
            house.base_plan().nodes(),
            production::credits_for_owner(&sim, "Americans"),
            sim.production
                .factories()
                .view(player, ProductionCategory::Building)
                .map(|slot| (
                    slot.progress,
                    slot.on_hold,
                    slot.suspended,
                    slot.object.is_some()
                )),
            ready
                .iter()
                .map(|building| sim.interner.resolve(building.type_id))
                .collect::<Vec<_>>(),
            enabled,
        );
    }

    #[test]
    fn rts_orders_skip_the_fps_unit_until_it_is_released() {
        let (mut sim, rules, registry) = fixture_with_rules(SOLDIER_RULES);
        let first = sim
            .spawn_object_with_overlay_registry(
                "SOLDIER",
                "Americans",
                15,
                15,
                0,
                &rules,
                &registry,
            )
            .unwrap();
        let second = sim
            .spawn_object_with_overlay_registry(
                "SOLDIER",
                "Americans",
                16,
                15,
                0,
                &rules,
                &registry,
            )
            .unwrap();
        let order = |entity_id| Command::Move {
            entity_id,
            target_rx: 18,
            target_ry: 15,
        };
        sim.take_fps_unit_control(first, &rules);
        assert_eq!(sim.click_order_receivers(&[first, second], false), [second]);
        assert!(!sim.apply_command("Americans", &order(first), Some(&rules)));
        assert!(!sim.apply_command(
            "Americans",
            &Command::Stop { entity_id: first },
            Some(&rules)
        ));
        assert!(sim.apply_command("Americans", &order(second), Some(&rules)));
        sim.set_fps_controlled_entity(None);
        assert!(sim.apply_command("Americans", &order(first), Some(&rules)));
        sim.session.set_game_mode(ScenarioGameMode::Lan);
        sim.take_fps_unit_control(first, &rules);
        assert_eq!(
            sim.click_order_receivers(&[first, second], false),
            [first, second]
        );
        assert!(sim.apply_command("Americans", &order(first), Some(&rules)));
    }

    #[test]
    fn attack_never_drags_the_home_and_mining_guards() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((10, 18)));
        let friendlies: Vec<u64> = [
            (10, 18),
            (11, 18),
            (9, 18),
            (10, 19),
            (11, 19),
            (12, 18),
            (12, 19),
            (13, 18),
        ]
        .into_iter()
        .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
        .collect();
        let _enemy_unit = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 22);
        assert!(sim.map_cell_in_bounds((26, 22)));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        let generated = combat_pass(&mut sim, &rules);
        let mut guarding = BTreeSet::new();
        let mut attacking = BTreeSet::new();
        for command in &generated {
            match command {
                Command::Guard { entity_id, .. } => {
                    guarding.insert(*entity_id);
                }
                Command::Attack { attacker_id, .. }
                | Command::AttackMove {
                    entity_id: attacker_id,
                    ..
                } => {
                    attacking.insert(*attacker_id);
                }
                _ => {}
            }
        }
        assert!(!attacking.is_empty(), "the attack squad advances");
        assert!(!guarding.is_empty(), "home and mining guards stay posted");
        assert!(attacking.iter().all(|id| friendlies.contains(id)));
        assert!(guarding.iter().all(|id| friendlies.contains(id)));
        assert!(attacking.is_disjoint(&guarding));
        let controller = sim.player_rts.as_ref().unwrap();
        for id in &attacking {
            assert_eq!(controller.squads[id].role, SquadRole::Attack);
        }
        for id in &guarding {
            assert!(matches!(
                controller.squads[id].role,
                SquadRole::HomeGuard | SquadRole::Patrol
            ));
        }
        // Both tasks emitted in the same pass, so they run in parallel.
        assert_eq!(guarding.len() + attacking.len(), friendlies.len());
    }

    #[test]
    fn defend_sends_the_nearest_capable_squad_for_an_air_threat() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SQUAD_RULES);
        let ground = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 16, 15);
        let anti_air = spawn(&mut sim, &rules, &registry, "AAGI", "Americans", 18, 15);
        let _far = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let aircraft = spawn(&mut sim, &rules, &registry, "HORNET", "Russians", 17, 15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        let generated = combat_pass(&mut sim, &rules);
        let attackers: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::Attack {
                    attacker_id,
                    target_id,
                } if *target_id == aircraft => Some(*attacker_id),
                _ => None,
            })
            .collect();
        assert_eq!(attackers, [anti_air], "only the anti-air squad answers");
        assert!(!attackers.contains(&ground));
        let controller = sim.player_rts.as_ref().unwrap();
        assert_eq!(controller.defenders.get(&anti_air), Some(&aircraft));
    }

    #[test]
    fn guard_intercepts_a_threat_then_returns_to_its_post() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _guards: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let threat = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 17, 15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        let generated = combat_pass(&mut sim, &rules);
        let interceptors: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::Attack {
                    attacker_id,
                    target_id,
                } if *target_id == threat => Some(*attacker_id),
                _ => None,
            })
            .collect();
        assert!(!interceptors.is_empty(), "guards engage a nearby threat");
        sim.uninit_with_rules(threat, &rules);
        let generated = combat_pass(&mut sim, &rules);
        let returned: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::Guard { entity_id, .. } if interceptors.contains(entity_id) => {
                    Some(*entity_id)
                }
                _ => None,
            })
            .collect();
        let expected: BTreeSet<u64> = interceptors.into_iter().collect();
        let actual: BTreeSet<u64> = returned.into_iter().collect();
        assert_eq!(actual, expected, "the guards resume their posts");
    }

    #[test]
    fn rally_force_follows_fps_unit_in_spread_and_fights_nearby_threats() {
        let base_rules = const_rules_with_hq();
        let (mut sim, rules, registry, player, _enemy) = setup(&base_rules);
        let _hq = spawn(&mut sim, &rules, &registry, "HQ", "Americans", 15, 16);
        // Three home-side guards and two mobile rally units; the piloted one
        // is excluded from every squad and followed automatically.
        let home: Vec<u64> = [(15, 15), (16, 15), (14, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let fps = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let follower = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12);
        let other = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 13);
        let far_foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 29, 29);
        sim.take_fps_unit_control(fps, &rules);
        assert_eq!(sim.fps_controlled_entity, Some(fps));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.player_rts_directive_admits(RtsDirective::RallyForce(None)));
        assert!(!sim.player_rts_directive_admits(RtsDirective::RallyForce(Some(far_foe))));
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        let generated = combat_pass(&mut sim, &rules);
        let followers: Vec<u64> = generated
            .iter()
            .filter_map(|command| match command {
                Command::AttackMove {
                    entity_id,
                    destination: Some(TargetKind::Cell(rx, ry)),
                    ..
                } if (*entity_id == follower || *entity_id == other)
                    && squads::cell_distance((*rx, *ry), (12, 12)) <= 4 =>
                {
                    Some(*entity_id)
                }
                Command::Move {
                    entity_id,
                    target_rx,
                    target_ry,
                } if (*entity_id == follower || *entity_id == other)
                    && squads::cell_distance((*target_rx, *target_ry), (12, 12)) <= 4 =>
                {
                    Some(*entity_id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(followers, [follower, other], "escorts spread around the leader");
        assert!(
            !generated.iter().any(|command| matches!(
                command,
                Command::MoveToObject { target_id, .. } if *target_id == fps
            )),
            "escorts must not all crowd the leader's exact cell"
        );
        assert!(
            generated
                .iter()
                .all(|command| actor_of(command) != Some(fps))
        );
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Guard { entity_id, .. } if home.contains(entity_id)
        )));
        // When a threat gets within 12 cells of the FPS unit, escorts assist in combat.
        let near_foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 12, 18);
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Attack { attacker_id, target_id }
                if followers.contains(attacker_id) && *target_id == near_foe
        )));
        assert_eq!(sim.substrate.entities.get(fps).unwrap().owner(), player);
    }

    #[test]
    fn a_dead_attack_target_falls_back_to_the_next_enemy() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let friendlies: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14), (15, 16), (14, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let first = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 22, 22);
        let second = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 23, 22);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(RtsTarget::Entity(first))));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|command| matches!(
            command,
            Command::Attack { target_id, .. } if *target_id == first
        )));
        sim.uninit_with_rules(first, &rules);
        let generated = combat_pass(&mut sim, &rules);
        // The dead named target hands off to its last known cell so the squad
        // clears the strike area instead of instantly withdrawing home.
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::PrecisionStrike(RtsTarget::Cell { rx: 22, ry: 22 }))
        );
        let second_cell = (
            sim.substrate.entities.get(second).unwrap().position.rx(),
            sim.substrate.entities.get(second).unwrap().position.ry(),
        );
        assert!(generated.iter().any(|command| match command {
            Command::Attack { target_id, .. } => *target_id == second,
            Command::AttackMove {
                destination: Some(TargetKind::Cell(rx, ry)),
                ..
            } => (*rx, *ry) == second_cell,
            _ => false,
        }));
        assert!(
            generated
                .iter()
                .all(|command| { actor_of(command).is_none_or(|id| friendlies.contains(&id)) })
        );
    }

    #[test]
    fn precision_strike_cell_drives_attack_squad_to_target_cell() {
        let mut rules_with_amove = String::from(SOLDIER_RULES);
        rules_with_amove.push_str("[SOLDIER]\nCanPassiveAquire=yes\n");
        let (mut sim, rules, registry, _player, _enemy) = setup(&rules_with_amove);
        let friendlies: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let target_cell = RtsTarget::Cell { rx: 24, ry: 20 };
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(target_cell)));
        let generated = combat_pass(&mut sim, &rules);
        let directed = generated.iter().any(|command| match command {
            Command::AttackMove {
                entity_id,
                destination: Some(TargetKind::Cell(24, 20)),
                ..
            }
            | Command::Move {
                entity_id,
                target_rx: 24,
                target_ry: 20,
            } => friendlies.contains(entity_id),
            _ => false,
        });
        assert!(directed, "attack squad advances to aimed ground cell: {generated:?}");
    }

    #[test]
    fn planned_attack_stages_scattered_forces_before_assaulting() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((10, 18)));
        let _home: Vec<u64> = [(10, 18), (11, 18), (9, 18), (10, 19)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        // Scattered stragglers far from forward staging point (~16, 20), and enemy > DEFEND_RADIUS away.
        let straggler_a = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 8);
        let straggler_b = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 8);
        let enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 22);
        assert!(sim.map_cell_in_bounds((26, 22)));
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PlannedAttack));
        let generated = combat_pass(&mut sim, &rules);
        assert!(
            !generated.iter().any(|c| matches!(c, Command::Attack { target_id, .. } if *target_id == enemy)),
            "scattered stragglers should stage together before attacking the enemy"
        );
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::AttackMove { entity_id, .. }
                if *entity_id == straggler_a || *entity_id == straggler_b
        )), "staging columns travel under arms: {generated:?}");
    }

    #[test]
    fn occupy_moves_into_zone_and_guards_or_defends_zone() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 15);
        let far = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 20, 20);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 24, ry: 20 })));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Guard { entity_id, target: Some(TargetKind::Cell(24, 20)) } if *entity_id == far
        )));

        // Far outside radius moves first before guarding.
        let mover = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 4, 4);
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Move { entity_id, target_rx: 24, target_ry: 20 }
            | Command::AttackMove { entity_id, destination: Some(TargetKind::Cell(24, 20)), .. }
            if *entity_id == mover
        )));
    }

    #[test]
    fn area_defense_reinforces_and_counterattacks_threat_near_zone() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 15);
        let defender = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 22, 22);
        let threat = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 25, 22);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 24, ry: 22 })));
        let generated = combat_pass(&mut sim, &rules);
        assert!(generated.iter().any(|c| matches!(
            c,
            Command::Attack { attacker_id, target_id } if *attacker_id == defender && *target_id == threat
        )));
    }

    #[test]
    fn mcv_deploy_evacuates_blocking_units_and_keeps_guard_posts_outside() {
        let mcv_rules = concat!(
            "[AI]\nBuildConst=GACNST\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[InfantryTypes]\n2=SOLDIER\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[AMCV]\nCost=3000\nStrength=600\nSpeed=4\nSpeedType=Track\nTechLevel=1\nOwner=Americans\nDeploysInto=GACNST\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=4x4\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                mcv_rules,
                &art,
            );
        let player = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let _mcv = spawn(&mut sim, &rules, &registry, "AMCV", "Americans", 16, 16);
        let blocker = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 16, 17);
        assert!(sim.set_player_rts_delegated(true));

        let prod_cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            !prod_cmds.iter().any(|c| matches!(c, Command::DeployMcv { .. })),
            "do not spam DeployMcv while friendly blocker still occupies foundation"
        );

        let combat_cmds = combat_pass(&mut sim, &rules);
        let evac_move = combat_cmds.iter().find_map(|c| match c {
            Command::Move {
                entity_id,
                target_rx,
                target_ry,
            } if *entity_id == blocker => Some((*target_rx, *target_ry)),
            _ => None,
        });
        let post = evac_move.expect("blocking soldier must evacuate MCV footprint");
        assert!(
            !cell_in_mcv_exclusion(post, (15, 15, 4, 4)),
            "evacuation target {post:?} must be outside MCV deploy footprint"
        );
    }

    #[test]
    fn delegated_production_saves_for_war_factory_instead_of_spamming_cheap_infantry() {
        let tech_rules = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n",
            "[VehicleTypes]\n0=HARV\n1=MTNK\n",
            "[InfantryTypes]\n2=E1\n3=GGI\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=200\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[GGI]\nCost=400\nStrength=130\nSpeed=4\nPrimary=HeavyCannon\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[MTNK]\nCost=700\nStrength=350\nSpeed=7\nPrimary=HeavyCannon\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=15\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
            "[HeavyCannon]\nDamage=90\nRange=6\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                tech_rules,
                &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((15, 15)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 12, 17);
        spawn(&mut sim, &rules, &registry, "HARV", "Americans", 10, 18);
        // Existing early garrison >= cap and treasury sits at 1500 while saving
        // for the 2000-credit War Factory (`GAWEAP`).
        for (rx, ry) in [(18, 12), (18, 13), (18, 14)] {
            spawn(&mut sim, &rules, &registry, "E1", "Americans", rx, ry);
        }
        // Advance one frame before delegating so PowerStates reflects existing plants.
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 1500 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            cmds.is_empty(),
            "must save 1500 credits for 2000-credit GAWEAP instead of draining cash on E1: {cmds:?}"
        );

        // Once income brings credits to 2000, GAWEAP queues immediately.
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 2000 - cur);
        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAWEAP")),
            "expected GAWEAP to queue once 2000 credits reached: {cmds:?}"
        );

        // Once GAWEAP stands and power is sufficient, 1000 credits queues MTNK (700), not E1 (100).
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 12);
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 1000 - cur);
        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        let opts: Vec<_> = production::build_options_for_owner(&sim, &rules, "Americans")
            .into_iter()
            .map(|o| (sim.interner.resolve(o.type_id).to_owned(), o.enabled, o.reason, o.cost))
            .collect();
        let eb = sim.delegated_economy_expansion(player, &rules);
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "MTNK")),
            "expected GAWEAP to prioritize MTNK over cheap infantry: cmds={cmds:?} opts={opts:?} eb={eb:?}"
        );
    }

    #[test]
    fn delegated_production_skips_walls_and_builds_real_defenses() {
        let base_rules = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\nBuildDefenses=GAPILL\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n6=GAWALL\n7=GAPILL\n",
            "[VehicleTypes]\n0=HARV\n",
            "[InfantryTypes]\n2=E1\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=300\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GAWALL]\nCost=100\nStrength=200\nWall=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILL]\nCost=500\nStrength=400\nPower=-10\nBuildCat=Combat\nPrimary=Rifle\nAntiInfantryValue=5\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n[GAWALL]\nFoundation=1x1\n[GAPILL]\nFoundation=1x1\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                base_rules, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((15, 15)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 12, 17);
        spawn(&mut sim, &rules, &registry, "HARV", "Americans", 10, 18);
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 12);
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 3000 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = sim.delegated_production_for_test(
            player,
            &rules,
            Some(&registry),
            FrameEffects::default(),
        );
        assert!(
            !cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAWALL")),
            "must never queue wall blocks (GAWALL): {cmds:?}"
        );
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAPILL")),
            "expected first base defense turret (GAPILL) after War Factory: {cmds:?}"
        );
    }

    #[test]
    fn autonomous_stages_small_strike_group_before_marching_across_map() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n",
            "[InfantryTypes]\n2=SOLDIER\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nTechLevel=1\nOwner=Americans\n",
            "[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nCanPassiveAquire=yes\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let rival = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(rival, 1, None, false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        // Fixed Construction Yard keeps the defense anchor at (8, 15) inside the isometric diamond.
        let _yard = spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 8, 15);
        // Far enemy (25, 22) is 11 cells from forward stage ~(14, 17), outside NEAR_ENGAGE_RADIUS (10).
        let enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 25, 22);
        let _home: Vec<u64> = [(10, 15), (11, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        // Only 2 attackers near forward rally -> below AUTO_STRIKE_MIN (4) -> must stage first.
        let s1 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 14, 17);
        let s2 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 17);
        assert!(sim.set_player_rts_delegated(true));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == enemy
            ) || matches!(
                c,
                Command::AttackMove { destination: Some(TargetKind::Cell(rx, ry)), .. } if (*rx, *ry) == (25, 22)
            )),
            "2 lone attackers should not trickle-charge across the map: {cmds:?}"
        );

        // Reinforce up to >= 4 staged Attack-role units at the forward rally cell -> coordinated strike launches!
        let _s3 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 14, 18);
        let _s4 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 15, 18);
        let _s5 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 16, 18);
        let _home2 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 10, 16);
        let _home3 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 11, 16);
        let _ = (s1, s2);
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == enemy
            ) || matches!(
                c,
                Command::AttackMove { destination: Some(TargetKind::Cell(rx, ry)), .. }
                if squads::cell_distance((*rx, *ry), (25, 22)) <= 3
            )),
            "4 staged attackers should launch together: {cmds:?}"
        );
    }

    #[test]
    fn delegated_guard_does_not_activate_radiation() {
        let text = SOLDIER_RULES.replace("SOLDIER", "DESO").replace("Speed=4", "Speed=4\nDeployer=yes\nDeployFire=yes\nUndeployDelay=-1");
        let (mut sim,rules,registry,_,_) = setup(&text);
        let id=spawn(&mut sim,&rules,&registry,"DESO","Americans",15,15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(!combat_pass(&mut sim,&rules).iter().any(|c| matches!(c,Command::ToggleInfantryDeploy{entity_id} if *entity_id==id)));
    }

    #[test]
    fn delegated_guard_enters_friendly_building_once() {
        let text = SOLDIER_RULES.replace("Speed=4", "Speed=4\nOccupier=yes") +
            "[BuildingTypes]\n0=CABHUT\n1=POST\n[POST]\nStrength=500\nCanBeOccupied=yes\nCanOccupyFire=yes\nMaxNumberOccupants=1\n";
        let (mut sim,rules,registry,_,_) = setup(&text);
        let host=spawn(&mut sim,&rules,&registry,"POST","Americans",15,15);
        for x in 10..14 { spawn(&mut sim,&rules,&registry,"SOLDIER","Americans",x,15); }
        assert!(sim.set_player_rts_delegated(true));
        let cmds=combat_pass(&mut sim,&rules);
        assert_eq!(cmds.iter().filter(|c| matches!(c,Command::CaptureBuilding{target_building_id,..} if *target_building_id==host)).count(),1,"{cmds:?}");
    }

    #[test]
    fn deployable_infantry_automatically_deploys_when_holding_post() {
        let gi_rules = concat!(
            "[AI]\nBuildConst=GACNST\n",
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n",
            "[InfantryTypes]\n2=E1\n",
            "[E1]\nStrength=130\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nSecondary=Rifle\nDeployer=yes\nDeployFire=yes\nUndeployDelay=-1\nTechLevel=1\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=25\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let (mut sim, rules, registry, player, _enemy) = setup(gi_rules);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((12, 12)));
        let gi = spawn(&mut sim, &rules, &registry, "E1", "Americans", 12, 12);
        assert!(sim.set_player_rts_delegated(true));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::ToggleInfantryDeploy { entity_id } if *entity_id == gi
            )),
            "stationary guarding GI should auto-deploy: {cmds:?}"
        );
    }

    #[test]
    fn rally_force_without_target_falls_back_cleanly_to_normal_when_fps_unit_missing() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12);
        assert!(sim.set_player_rts_delegated(true));
        sim.take_fps_unit_control(leader, &rules);
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        sim.set_fps_controlled_entity(None);
        let _ = combat_pass(&mut sim, &rules);
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::Normal)
        );
    }

    #[test]
    fn area_defense_engages_across_16_cell_zone_and_keeps_home_defenders() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((4, 4)));
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 4, 4);
        let defender = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 14, 14);
        // Threat 15 cells from defense center (inside 16-cell AREA_DEFENSE_ENGAGE_RADIUS, beyond old 10-cell radius).
        let threat = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 29, 14);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 14, ry: 14 })));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { attacker_id, target_id }
                if *attacker_id == defender && *target_id == threat
            )),
            "area defense should engage threats up to 16 cells from zone center: {cmds:?}"
        );
    }

    #[test]
    fn delegated_production_caps_refineries_at_two_and_sells_surplus() {
        let rules_text = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\nBuildRadar=GARADR\nBuildTech=GATECH\nBuildDefenses=GAPILL\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n6=GARADR\n7=GATECH\n8=GAAIRC\n9=GAPILL\n",
            "[VehicleTypes]\n0=HARV\n1=MTNK\n",
            "[InfantryTypes]\n2=E1\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=500\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GARADR]\nCost=1000\nStrength=800\nPower=-50\nRadar=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GATECH]\nCost=2000\nStrength=800\nPower=-50\nTechLevel=1\nOwner=Americans\nPrerequisite=GARADR,GAWEAP\n",
            "[GAAIRC]\nCost=1000\nStrength=800\nPower=-50\nFactory=AircraftType\nTechLevel=1\nOwner=Americans\nPrerequisite=GARADR\n",
            "[GAPILL]\nCost=500\nStrength=400\nPower=-10\nBuildCat=Combat\nPrimary=Rifle\nAntiInfantryValue=5\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[MTNK]\nCost=700\nStrength=350\nSpeed=7\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n[GARADR]\nFoundation=2x2\n[GATECH]\nFoundation=2x2\n[GAAIRC]\nFoundation=2x2\n[GAPILL]\nFoundation=1x1\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((16, 16)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 10);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        for (x, y) in [(12, 17), (15, 18), (9, 17)] {
            spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", x, y);
        }
        for (x, y) in [(8, 18), (9, 20), (10, 21)] {
            spawn(&mut sim, &rules, &registry, "HARV", "Americans", x, y);
        }
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 12);
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 16);
        spawn(&mut sim, &rules, &registry, "GARADR", "Americans", 10, 12);
        spawn(&mut sim, &rules, &registry, "GATECH", "Americans", 10, 14);
        spawn(&mut sim, &rules, &registry, "GAAIRC", "Americans", 12, 10);
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 5000 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        assert!(
            cmds.iter().any(|c| matches!(c, Command::SellBuilding { .. })),
            "expected AI to sell surplus refineries past 2: {cmds:?}"
        );
        assert!(
            !cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAREFN")),
            "expected AI never to queue extra refineries when 2+ already stand: {cmds:?}"
        );
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAPILL")),
            "expected AI to continue building perimeter defenses on Defense tab: {cmds:?}"
        );
    }

    #[test]
    fn delegated_production_builds_purifier_industrial_and_faction_tech_units() {
        let rules_text = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\nBuildRadar=GARADR\nBuildTech=GATECH\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n6=GARADR\n7=GATECH\n8=GAOREP\n9=NAINDP\n",
            "[VehicleTypes]\n0=HARV\n1=MTNK\n2=SREF\n",
            "[InfantryTypes]\n3=E1\n4=BORIS\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=800\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GARADR]\nCost=1000\nStrength=800\nPower=-50\nRadar=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GATECH]\nCost=2000\nStrength=800\nPower=-50\nTechLevel=1\nOwner=Americans\nPrerequisite=GARADR,GAWEAP\n",
            "[GAOREP]\nCost=2500\nStrength=900\nPower=-200\nOrePurifier=yes\nTechLevel=7\nOwner=Americans\nPrerequisite=GATECH\n",
            "[NAINDP]\nCost=2500\nStrength=900\nPower=-200\nFactoryPlant=yes\nTechLevel=7\nOwner=Americans\nPrerequisite=GATECH\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[MTNK]\nCost=700\nStrength=350\nSpeed=7\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[SREF]\nCost=1200\nStrength=250\nSpeed=6\nPrimary=PrismBeam\nTechLevel=7\nOwner=Americans\nPrerequisite=GAWEAP,GATECH\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[BORIS]\nCost=1500\nStrength=200\nSpeed=6\nPrimary=Rifle\nBuildLimit=1\nTechLevel=7\nOwner=Americans\nPrerequisite=GAPILE,GATECH\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
            "[PrismBeam]\nDamage=100\nRange=10\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n[GARADR]\nFoundation=2x2\n[GATECH]\nFoundation=2x2\n[GAOREP]\nFoundation=2x2\n[NAINDP]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((16, 16)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 10);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        for (x, y) in [(12, 17), (15, 18)] {
            spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", x, y);
        }
        for (x, y) in [(8, 18), (9, 20), (10, 21), (11, 21), (12, 21)] {
            spawn(&mut sim, &rules, &registry, "HARV", "Americans", x, y);
        }
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 12);
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 20, 16);
        spawn(&mut sim, &rules, &registry, "GARADR", "Americans", 10, 12);
        spawn(&mut sim, &rules, &registry, "GATECH", "Americans", 10, 14);
        for (idx, (rx, ry)) in [(18, 20), (19, 20), (20, 20), (21, 20)].into_iter().enumerate() {
            let _ = idx;
            spawn(&mut sim, &rules, &registry, "MTNK", "Americans", rx, ry);
        }
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 8000 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        let queued_names: Vec<String> = cmds
            .iter()
            .filter_map(|c| match c {
                Command::QueueProduction { type_id } => {
                    Some(sim.interner.resolve(*type_id).to_owned())
                }
                _ => None,
            })
            .collect();
        assert!(
            queued_names.iter().any(|n| n == "GAOREP"),
            "expected post-tech AI to prioritize Ore Purifier (GAOREP), got {queued_names:?} (raw: {cmds:?})"
        );
        assert!(
            queued_names.iter().any(|n| n == "SREF"),
            "expected post-tech AI to train faction tech vehicle SREF, got {queued_names:?} (raw: {cmds:?})"
        );
        assert!(
            queued_names.iter().any(|n| n == "BORIS"),
            "expected post-tech AI to train faction hero BORIS, got {queued_names:?} (raw: {cmds:?})"
        );
    }

    #[test]
    fn assault_advances_abreast_via_attack_move_and_clears_nearest_first() {
        let mut rules_with_amove = String::from(SOLDIER_RULES);
        rules_with_amove.push_str("[SOLDIER]\nCanPassiveAquire=yes\n");
        let (mut sim, rules, registry, player, _enemy) = setup(&rules_with_amove);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((4, 15)));
        let _home: Vec<u64> = [(3, 15), (4, 15), (3, 16), (4, 16)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let pack: Vec<u64> = [(10, 14), (10, 15), (10, 16), (11, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let _near_enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 18, 15);
        let _deep_enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 29, 15);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        let amove_dests: Vec<(u16, u16)> = cmds
            .iter()
            .filter_map(|c| match c {
                Command::AttackMove {
                    entity_id,
                    target: None,
                    destination: Some(TargetKind::Cell(rx, ry)),
                } if pack.contains(entity_id) => Some((*rx, *ry)),
                _ => None,
            })
            .collect();
        assert_eq!(amove_dests.len(), pack.len(), "expected abreast AttackMove for all pack units: {cmds:?}");
        let unique_dests: std::collections::BTreeSet<(u16, u16)> = amove_dests.into_iter().collect();
        assert!(
            unique_dests.len() >= 3,
            "pack units must fan out abreast rather than funneling onto one tile: {unique_dests:?}"
        );
    }

    #[test]
    fn delegated_production_builds_early_rush_defense_when_threatened() {
        let rules_text = concat!(
            "[AI]\nBuildConst=GACNST\nBuildPower=GAPOWR\nBuildBarracks=GAPILE\nBuildRefinery=GAREFN\nBuildWeapons=GAWEAP\nBuildDefenses=GAPILL\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPOWR\n3=GAPILE\n4=GAREFN\n5=GAWEAP\n6=GAPILL\n",
            "[VehicleTypes]\n0=HARV\n",
            "[InfantryTypes]\n2=E1\n",
            "[GACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Americans\n",
            "[GAPOWR]\nCost=800\nStrength=750\nPower=300\nTechLevel=1\nOwner=Americans\nPrerequisite=GACNST\n",
            "[GAPILE]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPOWR\n",
            "[GAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAREFN\n",
            "[GAPILL]\nCost=500\nStrength=400\nPower=-10\nBuildCat=Combat\nPrimary=Rifle\nAntiInfantryValue=5\nTechLevel=1\nOwner=Americans\nPrerequisite=GAPILE\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Americans\nPrerequisite=GAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E1]\nCost=100\nStrength=100\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Americans,Russians\nPrerequisite=GAPILE\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n[GAWEAP]\nFoundation=3x4\n[GAPILL]\nFoundation=1x1\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let rival = sim.interner.intern("Russians");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((15, 15)));
        sim.houses.register(house);
        sim.houses
            .register(HouseState::new(rival, 1, None, false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 12, 17);
        spawn(&mut sim, &rules, &registry, "HARV", "Americans", 10, 18);
        // Enemy rush near base before War Factory stands.
        spawn(&mut sim, &rules, &registry, "E1", "Russians", 22, 16);
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Americans");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 1500 - cur);
        assert!(sim.set_player_rts_delegated(true));

        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        let opts: Vec<_> = production::build_options_for_owner(&sim, &rules, "Americans")
            .into_iter()
            .map(|o| (sim.interner.resolve(o.type_id).to_owned(), o.enabled, format!("{:?}", o.queue_category), o.reason, o.cost))
            .collect();
        let bld = sim.delegated_building_snapshot(player, &rules);
        let pwr = sim.power_states.get(&player).map(|p| (p.total_output(), p.total_drain()));
        assert!(
            cmds.iter().any(|c| matches!(c, Command::QueueProduction { type_id } if sim.interner.resolve(*type_id) == "GAPILL")),
            "expected early defense turret (GAPILL) against rush before War Factory: cmds={cmds:?} opts={opts:?} bar={} def={} pwr={pwr:?} defeated={}",
            bld.barracks, bld.defenses, sim.houses[&rival].is_defeated()
        );
    }

    #[test]
    fn launched_assault_ball_regroups_overextended_vanguard_and_stragglers() {
        let mut rules_with_amove = String::from(SOLDIER_RULES);
        rules_with_amove.push_str("[SOLDIER]\nCanPassiveAquire=yes\n");
        let (mut sim, rules, registry, player, _enemy) = setup(&rules_with_amove);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((3, 15)));
        let _home: Vec<u64> = [(3, 15), (4, 15), (3, 16), (4, 16)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let _pack: Vec<u64> = [(11, 15), (12, 15), (11, 16), (12, 16)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        // Distant enemy across the isometric map (> 15 cells from pack).
        let _enemy_unit = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 28, 15);
        assert!(sim.set_player_rts_delegated(true));
        // Pass 1: clustered pack at (11..12, 15..16) is above AUTO_STRIKE_MIN -> launches.
        let _ = combat_pass(&mut sim, &rules);

        // Now add an overextended solo vanguard ahead AND a trailing straggler behind.
        let vanguard = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 18, 15);
        let straggler = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 5, 15);
        let cmds = combat_pass(&mut sim, &rules);
        let vanguard_regrouped = cmds.iter().any(|c| matches!(
            c,
            Command::AttackMove { entity_id, destination: Some(TargetKind::Cell(rx, ry)), .. }
            if *entity_id == vanguard && squads::cell_distance((*rx, *ry), (11, 15)) <= 3
        ));
        let straggler_rallied = cmds.iter().any(|c| matches!(
            c,
            Command::AttackMove { entity_id, destination: Some(TargetKind::Cell(rx, ry)), .. }
            if *entity_id == straggler && squads::cell_distance((*rx, *ry), (11, 15)) <= 3
        ));
        assert!(
            vanguard_regrouped,
            "overextended vanguard must regroup back toward pack instead of charging solo: {cmds:?}"
        );
        assert!(
            straggler_rallied,
            "trailing straggler must rally into the pack centroid: {cmds:?}"
        );
    }

    #[test]
    fn assault_prioritizes_outer_combat_and_defenses_over_deep_interior() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=GACNST\n2=GAPILL\n",
            "[InfantryTypes]\n2=SOLDIER\n",
            "[GACNST]\nStrength=1500\nConstructionYard=yes\nTechLevel=1\nOwner=Americans,Russians\n",
            "[GAPILL]\nStrength=400\nBuildCat=Combat\nPrimary=Rifle\nAntiInfantryValue=5\nTechLevel=1\nOwner=Russians\n",
            "[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nCanPassiveAquire=yes\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=2x2\n[GAPILL]\nFoundation=1x1\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let rival = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(rival, 1, None, false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let _my_yard = spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 8, 18);
        let _home: Vec<u64> = [(8, 20), (9, 20)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let attackers: Vec<UnitFacts> = [(10, 18), (11, 18), (10, 19), (11, 19)]
            .into_iter()
            .map(|(rx, ry)| {
                let id = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry);
                UnitFacts {
                    id,
                    rx,
                    ry,
                    anti_air: false,
                    ground: true,
                    can_attack_move: true,
                    damage: 20,
                    health: 100,
                    deployer: false,
                    deployed: false,
                    idle_guard: true,
                }
            })
            .collect();
        let attacker_refs: Vec<&UnitFacts> = attackers.iter().collect();
        let deep_yard = spawn(&mut sim, &rules, &registry, "GACNST", "Russians", 25, 22);
        let outer_turret = spawn(&mut sim, &rules, &registry, "GAPILL", "Russians", 18, 20);
        let outer_trooper = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 16, 20);

        let objectives = sim.rts_enemy_objectives(player, &rules, false, &attacker_refs);
        assert_eq!(
            objectives.first().map(|o| o.id),
            Some(outer_trooper),
            "frontline combat unit should come before defenses and deep yard: {objectives:?}"
        );
        let turret_pos = objectives.iter().position(|o| o.id == outer_turret).unwrap();
        let yard_pos = objectives.iter().position(|o| o.id == deep_yard).unwrap();
        assert!(
            turret_pos < yard_pos,
            "outer defense turret must be cleared before deep interior Construction Yard"
        );
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle delegated AI vs Hard AI"]
    fn retail_arctic_circle_delegated_ai_simulation() {
        use crate::assets::asset_manager::{AssetManager, MediaArchiveMode};
        use crate::headless_scenario::{battle_session, load_session};
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        use std::collections::{BTreeMap, BTreeSet};

        let ra2 = std::path::PathBuf::from(
            std::env::var("RA2_DIR").expect("set RA2_DIR to retail directory"),
        );
        let mut assets = AssetManager::new(&ra2, MediaArchiveMode::STOCK_DIGITAL).unwrap();
        let records = crate::map::scenario_sources::list_skirmish_scenario_records_with_assets(
            &ra2,
            &mut assets,
            None,
        )
        .unwrap();
        let arctic = records
            .iter()
            .find(|r| {
                r.file_name.eq_ignore_ascii_case("XMP32S8.MAP")
                    || r.display_name.to_ascii_lowercase().contains("arctic")
                    || r.file_name.to_ascii_lowercase().contains("arctic")
                    || r.display_name.contains("冰天")
            })
            .map(|r| r.file_name.clone());
        eprintln!("Found maps ({} total), arctic={arctic:?}", records.len());
        let map_name = arctic.unwrap_or_else(|| "XMP03T4.MAP".to_string());
        let session = battle_session(
            &map_name,
            &[(LaunchCountry::Russia, AiDifficulty::Hard)],
        );
        let mut scenario = load_session(&ra2, &map_name, 0x1234_5678, session).unwrap();
        {
            let rules = &scenario.runtime.resources.rules;
            eprintln!("build_tech_types: {:?}", rules.build_tech_types);
            eprintln!("build_radar_types: {:?}", rules.build_radar_types);
            eprintln!("allied_base_defense_types: {:?}", rules.allied_base_defense_types);
            eprintln!("soviet_base_defense_types: {:?}", rules.soviet_base_defense_types);
            eprintln!("third_base_defense_types: {:?}", rules.third_base_defense_types);
            for id in ["GAPOWR", "GAREFN", "GAPILE", "GAWEAP", "GAAIRC", "AMRADR", "GATECH", "GAPILL", "NASAM", "ATESLA", "NAPOWR", "NAREFN", "NAHAND", "NAWEAP", "NARADR", "NATECH", "NALASR", "NAFLAK", "TESLA", "YAPOWR", "YAREFN", "YABRCK", "YAWEAP", "NAPSIS", "YATECH", "YAGGUN", "YAPSYT"] {
                if let Some(ty) = rules.object(id) {
                    eprintln!(
                        "  BLD {id}: cost={} pwr={} fac={:?} ref={} weap={} radar={} tech={} turret={} sw={:?}",
                        ty.cost, ty.power, ty.factory_type(), is_refinery_building(rules, ty), ty.weapons_factory, ty.radar, is_tech_center(rules, ty), is_defense_turret(rules, ty), ty.super_weapon
                    );
                }
            }
            for id in ["E1", "GGI", "MTNK", "FV", "MGTK", "SREF", "ORCA", "E2", "FLAKT", "HTK", "HTNK", "TTNK", "APOC", "INIT", "LTNK", "YTNK", "DISK"] {
                if let Some(ty) = rules.object(id) {
                    let w0 = ty.weapon_at(0).and_then(|n| rules.weapon(n));
                    let dmg = w0.map_or(0, |w| w.damage);
                    let rof = w0.map_or(0, |w| w.rof);
                    let rng = w0.map_or(0, |w| w.range_leptons);
                    let score0 = strategic_army_score(rules, ty, 0, 2, 1, 3, 10, 5, false, 1, &BTreeMap::new());
                    eprintln!(
                        "  UNIT {id}: cost={} hp={} tech={} cat={:?} dmg={dmg} rof={rof} rng={rng} score0={score0} elig={}",
                        ty.cost, ty.strength, ty.tech_level, ty.category, delegated_combat_unit_eligible(rules, ty)
                    );
                }
            }
        }
        let sim = &mut scenario.runtime.simulation;
        {
            let rules = &scenario.runtime.resources.rules;
            for id in ["E1", "GGI", "ADOG", "MTNK", "FV", "MGTK", "SREF"] {
                if let Some(ty) = rules.object(id) {
                    let (aa, gnd, dmg) = weapon_capabilities(rules, ty);
                    let bld_eff = warhead_building_effectiveness(rules, ty);
                    let s_noair = strategic_army_score(rules, ty, 1, 3, 2, 9, 21, 11, false, 1, &BTreeMap::new());
                    let s_air = strategic_army_score(rules, ty, 1, 3, 2, 9, 21, 11, true, 1, &BTreeMap::new());
                    eprintln!("  SCORE {id}: cost={} hp={} aa={aa} gnd={gnd} dmg={dmg} bld_eff={bld_eff:.2} air0={s_noair} air1={s_air}", ty.cost, ty.strength);
                }
            }
        }
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));

        let mut player_houses = Vec::new();
        for (&id, h) in &sim.houses {
            if !h.multiplay_passive() {
                player_houses.push((id, sim.interner.resolve(id).to_string(), h.is_controlled_by_human(sim.session.rule_policy())));
            }
        }
        eprintln!("Active houses on {map_name}: {player_houses:?}");

        for frame in 1..=30_000u32 {
            scenario.tick();
            if frame % 1500 == 0 || frame == 600 {
                let sim = scenario.sim();
                let rules = &scenario.runtime.resources.rules;
                eprintln!("=== FRAME {frame} ===");
                for (hid, hname, is_human) in &player_houses {
                    let house = &sim.houses[hid];
                    let mut blds: BTreeMap<String, usize> = BTreeMap::new();
                    let mut units: BTreeMap<String, usize> = BTreeMap::new();
                    for e in sim.substrate.entities.values() {
                        if e.owner() == *hid && sim.order_actor_admits(e.stable_id()) {
                            let name = sim.interner.resolve(e.type_ref()).to_string();
                            if e.category() == EntityCategory::Structure {
                                *blds.entry(name).or_default() += 1;
                            } else {
                                *units.entry(name).or_default() += 1;
                            }
                        }
                    }
                    let ready: Vec<String> = production::ready_buildings_for_owner(sim, rules, hname)
                        .into_iter()
                        .map(|b| sim.interner.resolve(b.type_id).to_string())
                        .collect();
                    let slot_b = sim.production.factories().view(*hid, ProductionCategory::Building)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_d = sim.production.factories().view(*hid, ProductionCategory::Defense)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_v = sim.production.factories().view(*hid, ProductionCategory::Vehicle)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_i = sim.production.factories().view(*hid, ProductionCategory::Infantry)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let slot_a = sim.production.factories().view(*hid, ProductionCategory::Aircraft)
                        .and_then(|s| s.object.as_ref().map(|o| (sim.interner.resolve(o.type_id).to_string(), s.progress, s.on_hold)));
                    let (pout, pdrain) = sim.power_states.get(hid).map_or((0, 0), |p| (p.total_output(), p.total_drain()));
                    let credits = production::credits_for_owner(sim, hname);
                    eprintln!(
                        "  [{hname} human={is_human}] $={credits} pwr={pout}/{pdrain} defeated={} slotB={slot_b:?} slotD={slot_d:?} slotV={slot_v:?} slotI={slot_i:?} slotA={slot_a:?} ready={ready:?} blds={blds:?} units={units:?}",
                        house.is_defeated()
                    );
                }
                if player_houses.iter().filter(|(_, _, is_h)| !*is_h).all(|(id, _, _)| sim.houses[id].is_defeated())
                    || player_houses.iter().find(|(_, _, is_h)| *is_h).is_some_and(|(id, _, _)| sim.houses[id].is_defeated())
                {
                    break;
                }
            }
        }
        let sim = scenario.sim();
        let human_defeated = player_houses
            .iter()
            .find(|(_, _, is_h)| *is_h)
            .is_some_and(|(id, _, _)| sim.houses[id].is_defeated());
        let enemy_defeated = player_houses
            .iter()
            .filter(|(_, _, is_h)| !*is_h)
            .all(|(id, _, _)| sim.houses[id].is_defeated());
        eprintln!("1v1 RESULT: human_defeated={human_defeated} enemy_defeated={enemy_defeated}");
        assert!(
            !human_defeated,
            "delegated Player AI should not be defeated by Hard AI on Arctic Circle"
        );
        let _ = enemy_defeated;
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle 1v3 (Hard+2 Normal, $10k start)"]
    fn retail_arctic_circle_1v3_delegated_ai_simulation() {
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        run_arctic_1v3_sim(
            "1v3(Hard+2Norm)",
            [
                (LaunchCountry::Russia, AiDifficulty::Hard, 1),
                (LaunchCountry::Yuri, AiDifficulty::Normal, 2),
                (LaunchCountry::France, AiDifficulty::Normal, 3),
            ],
        );
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle 1v3 (3 Normal, $10k start)"]
    fn retail_arctic_circle_1v3_normal_delegated_ai_simulation() {
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        run_arctic_1v3_sim(
            "1v3(3Norm)",
            [
                (LaunchCountry::Russia, AiDifficulty::Normal, 1),
                (LaunchCountry::Yuri, AiDifficulty::Normal, 2),
                (LaunchCountry::France, AiDifficulty::Normal, 3),
            ],
        );
    }

    #[test]
    #[ignore = "requires RA2_DIR: simulates retail Arctic Circle 1v3 (3 Hard, $10k start)"]
    fn retail_arctic_circle_1v3_all_hard_delegated_ai_simulation() {
        use crate::skirmish_launch::{AiDifficulty, LaunchCountry};
        run_arctic_1v3_sim(
            "1v3(3Hard)",
            [
                (LaunchCountry::Russia, AiDifficulty::Hard, 1),
                (LaunchCountry::Yuri, AiDifficulty::Hard, 2),
                (LaunchCountry::France, AiDifficulty::Hard, 3),
            ],
        );
    }

    fn run_arctic_1v3_sim(
        label: &str,
        enemies: [(crate::skirmish_launch::LaunchCountry, crate::skirmish_launch::AiDifficulty, u8); 3],
    ) {
        use crate::headless_scenario::load_session;
        use crate::skirmish_launch::{
            BATTLE_MODE_ID, LaunchCountry, LaunchHumanRole, LaunchStartPosition, LaunchTeam,
            SkirmishAiSlot, SkirmishHumanSlot, SkirmishLaunchMode, SkirmishLaunchOptions,
            SkirmishLaunchSession, SkirmishLocalSlot,
        };
        use std::collections::{BTreeMap, BTreeSet};

        let ra2 = std::path::PathBuf::from(
            std::env::var("RA2_DIR").expect("set RA2_DIR to retail directory"),
        );
        let map_name = "XMP32S8.MAP";
        let session = SkirmishLaunchSession::from_rows(
            SkirmishLaunchMode::stock(BATTLE_MODE_ID).expect("stock Battle row"),
            Some(map_name.to_string()),
            vec![SkirmishHumanSlot {
                raw_slot_index: Some(0),
                name: "Player".to_string(),
                slot: SkirmishLocalSlot {
                    country: LaunchCountry::America,
                    country_random: false,
                    color_index: 0,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(0),
                },
                role: LaunchHumanRole::from_observer(false),
            }],
            0,
            enemies
                .into_iter()
                .map(|(country, difficulty, idx)| SkirmishAiSlot {
                    raw_slot_index: idx,
                    country,
                    country_random: false,
                    color_index: idx,
                    color_random: false,
                    start_position: LaunchStartPosition::Auto,
                    team: LaunchTeam::Team(1),
                    difficulty,
                })
                .collect(),
            SkirmishLaunchOptions::default(),
        );
        let mut scenario = load_session(&ra2, map_name, 0x1234_5678, session).unwrap();
        let sim = &mut scenario.runtime.simulation;
        {
            let rules = &scenario.runtime.resources.rules;
            for id in ["E1", "GGI", "ADOG", "MTNK", "FV", "MGTK", "SREF"] {
                if let Some(ty) = rules.object(id) {
                    let (aa, gnd, dmg) = weapon_capabilities(rules, ty);
                    let bld_eff = warhead_building_effectiveness(rules, ty);
                    let s_noair = strategic_army_score(rules, ty, 1, 3, 2, 9, 21, 11, false, 1, &BTreeMap::new());
                    let s_air = strategic_army_score(rules, ty, 1, 3, 2, 9, 21, 11, true, 1, &BTreeMap::new());
                    eprintln!("  SCORE {id}: cost={} hp={} aa={aa} gnd={gnd} dmg={dmg} bld_eff={bld_eff:.2} air0={s_noair} air1={s_air}", ty.cost, ty.strength);
                }
            }
        }
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));

        let mut player_houses = Vec::new();
        for (&id, h) in &sim.houses {
            if !h.multiplay_passive() {
                player_houses.push((id, sim.interner.resolve(id).to_string(), h.is_controlled_by_human(sim.session.rule_policy())));
            }
        }
        eprintln!("{label} Active houses on {map_name}: {player_houses:?}");

        let mut prev_player_blds: BTreeMap<u64, (String, u16, u16, InternedId)> = BTreeMap::new();
        for frame in 1..=60_000u32 {
            scenario.tick();
            if frame % 150 == 0 {
                let sim = scenario.sim();
                if let Some((hid, _, _)) = player_houses.iter().find(|(_, _, is_h)| *is_h) {
                    let mut cur: BTreeMap<u64, (String, u16, u16, InternedId)> = BTreeMap::new();
                    for e in sim.substrate.entities.values_of_category(EntityCategory::Structure) {
                        if e.owner() == *hid && sim.order_actor_admits(e.stable_id()) {
                            cur.insert(
                                e.stable_id(),
                                (sim.interner.resolve(e.type_ref()).to_string(), e.position.rx(), e.position.ry(), e.owner()),
                            );
                        }
                    }
                    for (sid, (name, rx, ry, _)) in &prev_player_blds {
                        if !cur.contains_key(sid) {
                            let new_owner = sim.substrate.entities.get(*sid).map(|e| sim.interner.resolve(e.owner()).to_string());
                            let nearby_enemies: Vec<String> = sim.substrate.entities.values()
                                .filter(|e| e.owner() != *hid && sim.order_actor_admits(e.stable_id()) && !matches!(e.category(), EntityCategory::Structure))
                                .filter(|e| squads::cell_distance((*rx, *ry), (e.position.rx(), e.position.ry())) <= 14)
                                .map(|e| format!("{}:{}@{},{}", sim.interner.resolve(e.owner()), sim.interner.resolve(e.type_ref()), e.position.rx(), e.position.ry()))
                                .take(10)
                                .collect();
                            eprintln!("  [F{frame}] LOST BLD {sid}({name}@{rx},{ry}) now={new_owner:?} near={nearby_enemies:?}");
                        }
                    }
                    prev_player_blds = cur;
                }
            }
            if frame % 1500 == 0 && (frame <= 30_000 || frame % 3000 == 0) {
                let sim = scenario.sim();
                eprintln!("=== {label} FRAME {frame} ===");
                for (hid, hname, is_human) in &player_houses {
                    let house = &sim.houses[hid];
                    let mut blds: BTreeMap<String, usize> = BTreeMap::new();
                    let mut units: BTreeMap<String, usize> = BTreeMap::new();
                    for e in sim.substrate.entities.values() {
                        if e.owner() == *hid && sim.order_actor_admits(e.stable_id()) {
                            let name = sim.interner.resolve(e.type_ref()).to_string();
                            if e.category() == EntityCategory::Structure {
                                *blds.entry(name).or_default() += 1;
                            } else {
                                *units.entry(name).or_default() += 1;
                            }
                        }
                    }
                    let (pout, pdrain) = sim.power_states.get(hid).map_or((0, 0), |p| (p.total_output(), p.total_drain()));
                    let credits = production::credits_for_owner(sim, hname);
                    let dbg = if *is_human {
                        let miners: Vec<String> = sim
                            .substrate
                            .entities
                            .values_of_category(EntityCategory::Unit)
                            .filter(|e| e.owner() == *hid && sim.order_actor_admits(e.stable_id()) && e.is_harvester())
                            .map(|e| format!("{}@{},{}(hp={},m={:?},nav={:?})", e.stable_id(), e.position.rx(), e.position.ry(), e.health.current(), e.mission.effective().known(), e.navigation.nav_com()))
                            .collect();
                        format!(" {} miners={miners:?}", sim.player_rts_debug_summary(*hid))
                    } else {
                        String::new()
                    };
                    eprintln!(
                        "  [{hname} human={is_human}] $={credits} pwr={pout}/{pdrain} defeated={} blds={blds:?} units={units:?}{dbg}",
                        house.is_defeated()
                    );
                }
                if player_houses.iter().filter(|(_, _, is_h)| !*is_h).all(|(id, _, _)| sim.houses[id].is_defeated())
                    || player_houses.iter().find(|(_, _, is_h)| *is_h).is_some_and(|(id, _, _)| sim.houses[id].is_defeated())
                {
                    break;
                }
            }
        }
        let sim = scenario.sim();
        let human_defeated = player_houses
            .iter()
            .find(|(_, _, is_h)| *is_h)
            .is_some_and(|(id, _, _)| sim.houses[id].is_defeated());
        let enemy_defeated = player_houses
            .iter()
            .filter(|(_, _, is_h)| !*is_h)
            .all(|(id, _, _)| sim.houses[id].is_defeated());
        eprintln!("1v1 RESULT: human_defeated={human_defeated} enemy_defeated={enemy_defeated}");
        assert!(
            !human_defeated,
            "delegated Player AI should not be defeated by Hard AI on Arctic Circle"
        );
        let _ = enemy_defeated;
    }

    #[test]
    fn six_directives_switch_and_report_targets_and_radii() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        let enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 22, 22);
        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        sim.take_fps_unit_control(leader, &rules);
        assert!(sim.set_player_rts_delegated(true));
        let cell = RtsTarget::Cell { rx: 24, ry: 20 };

        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        assert_eq!(sim.active_player_rts_directive(), Some(RtsDirective::Normal));
        assert_eq!(player_rts_zone_radii(RtsDirective::Normal), None);

        assert!(sim.set_player_rts_directive(RtsDirective::ActiveDefense));
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::ActiveDefense)
        );
        assert_eq!(
            player_rts_zone_radii(RtsDirective::ActiveDefense),
            Some((14.0, 24.0))
        );

        assert!(sim.set_player_rts_directive(RtsDirective::PlannedAttack));
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::PlannedAttack)
        );
        assert_eq!(player_rts_zone_radii(RtsDirective::PlannedAttack), None);

        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(
            RtsTarget::Entity(enemy)
        )));
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::PrecisionStrike(RtsTarget::Entity(enemy)))
        );
        let (_, target_cell, target_entity) = sim
            .player_rts_effective_target()
            .expect("effective precision target");
        assert_eq!(target_cell, Some((22, 22)));
        assert_eq!(target_entity, Some(enemy));
        assert_eq!(
            player_rts_zone_radii(RtsDirective::PrecisionStrike(cell)),
            Some((2.0, 12.0))
        );

        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(cell)));
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::Occupy(cell))
        );
        let (_, occupy_cell, occupy_entity) = sim
            .player_rts_effective_target()
            .expect("effective occupy target");
        assert_eq!(occupy_cell, Some((24, 20)));
        assert_eq!(occupy_entity, None);
        assert_eq!(
            player_rts_zone_radii(RtsDirective::Occupy(cell)),
            Some((6.0, 16.0))
        );

        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::RallyForce(None))
        );
        let (_, leader_cell, leader_entity) = sim
            .player_rts_effective_target()
            .expect("effective rally leader");
        assert_eq!(leader_cell, Some((12, 12)));
        assert_eq!(leader_entity, Some(leader));
        assert_eq!(
            player_rts_zone_radii(RtsDirective::RallyForce(None)),
            Some((4.0, 14.0))
        );
    }

    #[test]
    fn active_defense_intercepts_inside_24_cells_but_normal_does_not() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((9, 9)));
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 9, 9);
        let mobile = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        // ~21.2 cells from the anchor (inside the 33x33 diamond): outside
        // DEFEND_RADIUS (14) and AREA_DEFENSE_ENGAGE_RADIUS (16), inside
        // ACTIVE_DEFENSE_RADIUS (24).
        let raider = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 24, 24);
        assert!(sim.set_player_rts_delegated(true));

        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == raider
            )),
            "normal guards do not chase a raider 23 cells out: {cmds:?}"
        );

        assert!(sim.set_player_rts_directive(RtsDirective::ActiveDefense));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { attacker_id, target_id }
                    if *attacker_id == mobile && *target_id == raider
            )),
            "active defense intercepts inside the widened 24-cell ring: {cmds:?}"
        );
    }

    #[test]
    fn precision_strike_filters_ground_units_from_an_air_target() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SQUAD_RULES);
        let _home: Vec<u64> = [(15, 15), (14, 15), (13, 15)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let ground = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 17, 15);
        let anti_air = spawn(&mut sim, &rules, &registry, "AAGI", "Americans", 19, 15);
        let aircraft = spawn(&mut sim, &rules, &registry, "HORNET", "Russians", 20, 15);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(
            RtsTarget::Entity(aircraft)
        )));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { attacker_id, target_id }
                    if *attacker_id == anti_air && *target_id == aircraft
            )),
            "anti-air unit strikes the aircraft: {cmds:?}"
        );
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { attacker_id, target_id }
                    if *attacker_id == ground && *target_id == aircraft
            )),
            "ground-only unit must not be ordered to shoot an aircraft: {cmds:?}"
        );
    }

    #[test]
    fn precision_strike_cell_returns_to_normal_once_the_zone_is_secure() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((24, 20)));
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 24, 20);
        let _attacker = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 23, 20);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(
            RtsTarget::Cell { rx: 24, ry: 20 }
        )));
        let _ = combat_pass(&mut sim, &rules);
        assert_eq!(
            sim.active_player_rts_directive(),
            Some(RtsDirective::Normal),
            "an empty, already-held strike cell falls back to Normal"
        );
    }

    #[test]
    fn rally_force_caps_reserves_and_keeps_the_rest_attacking() {
        let base_rules = const_rules_with_hq();
        let (mut sim, rules, registry, player, _enemy) = setup(&base_rules);
        let _hq = spawn(&mut sim, &rules, &registry, "HQ", "Americans", 15, 16);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((15, 15)));
        let _home: Vec<u64> = [(15, 15), (16, 15), (14, 15), (15, 14)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let mut mobile = Vec::new();
        for (rx, ry) in [
            (28, 28),
            (29, 28),
            (30, 28),
            (31, 28),
            (28, 29),
            (29, 29),
            (30, 29),
            (31, 29),
            (28, 30),
            (29, 30),
            (30, 30),
            (31, 30),
        ] {
            mobile.push(spawn(
                &mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry,
            ));
        }
        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 31, 31);
        sim.take_fps_unit_control(leader, &rules);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        let cmds = combat_pass(&mut sim, &rules);
        let controller = sim.player_rts.as_ref().unwrap();
        let reserve: BTreeSet<u64> = controller
            .squads
            .iter()
            .filter(|(_, s)| s.role == SquadRole::Reserve)
            .map(|(&id, _)| id)
            .collect();
        let attack: BTreeSet<u64> = controller
            .squads
            .iter()
            .filter(|(_, s)| s.role == SquadRole::Attack)
            .map(|(&id, _)| id)
            .collect();
        assert_eq!(
            reserve.len(),
            squads::RALLY_SQUAD_MAX,
            "only the nearest six mobile units detach"
        );
        assert!(attack.len() >= 5, "the rest keep attacking: {attack:?}");
        assert!(
            attack.iter().all(|id| mobile.contains(id)),
            "attack roles come from the mobile half"
        );
        assert!(
            cmds.iter().any(|c| actor_of(c).is_some_and(|id| attack.contains(&id))),
            "the non-rally attackers still receive orders: {cmds:?}"
        );
    }

    #[test]
    fn rally_force_gathers_all_units_when_no_base_or_mcv() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        // Stale base_center remains set in memory after losing the last building,
        // with zero live structures, harvesters, or mobile MCVs.
        assert_eq!(sim.houses[&player].base_center(), Some((15, 15)));
        let soldiers: Vec<u64> = [
            (14, 15),
            (15, 15),
            (16, 15),
            (15, 14),
            (15, 16),
            (14, 14),
            (16, 14),
            (14, 16),
        ]
        .into_iter()
        .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
        .collect();
        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 28, 28);
        // Enemy near the stale ghost base (outside leader's 12-cell escort scan)
        // must not trigger plan_defense / Guard peel-off when we have no base/MCV.
        let ghost_base_foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 15, 19);
        sim.take_fps_unit_control(leader, &rules);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        sim.player_rts
            .as_mut()
            .unwrap()
            .defenders
            .insert(soldiers[0], ghost_base_foe);

        let cmds = combat_pass(&mut sim, &rules);
        let controller = sim.player_rts.as_ref().unwrap();
        assert!(
            controller.defenders.is_empty(),
            "stale defenders must be cleared when rallying all forces"
        );
        for &id in &soldiers {
            let role = controller.squads.get(&id).map(|a| a.role);
            assert_eq!(
                role,
                Some(SquadRole::Reserve),
                "unit {id} should join Reserve when no base or MCV exists, got {role:?}"
            );
        }
        assert!(
            !cmds.iter().any(|c| matches!(c, Command::Guard { .. })),
            "no unit should stay behind to Guard a destroyed base: {cmds:?}"
        );
        let rallied: BTreeSet<u64> = cmds
            .iter()
            .filter_map(|c| match c {
                Command::AttackMove {
                    entity_id,
                    destination: Some(TargetKind::Cell(rx, ry)),
                    ..
                } if soldiers.contains(entity_id)
                    && squads::cell_distance((*rx, *ry), (28, 28)) <= 6 =>
                {
                    Some(*entity_id)
                }
                Command::Move {
                    entity_id,
                    target_rx,
                    target_ry,
                } if soldiers.contains(entity_id)
                    && squads::cell_distance((*target_rx, *target_ry), (28, 28)) <= 6 =>
                {
                    Some(*entity_id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            rallied.len(),
            soldiers.len(),
            "all {} idle units (beyond RALLY_SQUAD_MAX={}) must rally to the leader: {cmds:?}",
            soldiers.len(),
            squads::RALLY_SQUAD_MAX
        );
    }

    #[test]
    fn rally_force_assists_the_fps_recent_fire_target() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((2, 2)));
        let _home: Vec<u64> = [(2, 2), (3, 2)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let crew = [
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12),
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12),
        ];
        let fps = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 11, 12);
        // 18 cells from the leader (inside RALLY_FPS_TARGET_RADIUS 26) but far
        // from the base and outside the ordinary escort scan.
        let foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 29, 12);
        sim.take_fps_unit_control(fps, &rules);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(None)));
        sim.fps_recent_target = Some((
            foe,
            sim.session.tick() + crate::sim::world::FPS_RECENT_TARGET_TICKS,
        ));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Attack { attacker_id, target_id }
                    if crew.contains(attacker_id) && *target_id == foe
            )),
            "escorts focus the player's recent FPS fire target: {cmds:?}"
        );

        // An expired record no longer pulls the escorts onto that enemy.
        sim.fps_recent_target = Some((foe, sim.session.tick()));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == foe
            )),
            "expired FPS focus must not keep the escorts chasing: {cmds:?}"
        );
    }

    #[test]
    fn occupy_does_not_chase_threats_outside_the_16_cell_engage_ring() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((8, 9)));
        let _home = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 8, 9);
        let _defender = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 8, 10);
        // >16 cells from the zone center (and >14 from home) while staying
        // inside the 33x33 diamond, outside AREA_DEFENSE_ENGAGE_RADIUS (16).
        let baiter = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 25, 23);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(
            RtsTarget::Cell { rx: 8, ry: 10 }
        )));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == baiter
            )),
            "zone holders must not be kited outside their engage ring: {cmds:?}"
        );
    }

    #[test]
    fn delegated_production_caps_desolator_and_prefers_cost_effective_basic_infantry() {
        let rules_text = concat!(
            "[AI]\nBuildConst=NACNST\nBuildPower=NAPOWR\nBuildBarracks=NAHAND\nBuildRefinery=NAREFN\nBuildWeapons=NAWEAP\nBuildTech=NATECH\nBuildRadar=NARADR\n",
            "[General]\nHarvesterUnit=HARV\nHarvestersPerRefinery=1,1,1\n",
            "[Countries]\n0=Iraq\n[Iraq]\nSide=Nod\n",
            "[BuildingTypes]\n0=CABHUT\n1=NACNST\n2=NAPOWR\n3=NAHAND\n4=NAREFN\n5=NAWEAP\n6=NARADR\n7=NATECH\n",
            "[VehicleTypes]\n0=HARV\n1=HTNK\n",
            "[InfantryTypes]\n2=E2\n3=DESO\n",
            "[NACNST]\nCost=2500\nStrength=1000\nConstructionYard=yes\nFactory=BuildingType\nTechLevel=1\nOwner=Iraq\n",
            "[NAPOWR]\nCost=600\nStrength=750\nPower=300\nTechLevel=1\nOwner=Iraq\nPrerequisite=NACNST\n",
            "[NAHAND]\nCost=500\nStrength=600\nPower=-10\nFactory=InfantryType\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAPOWR\n",
            "[NAREFN]\nCost=2000\nStrength=1000\nPower=-50\nRefinery=yes\nResourceDestination=yes\nStorage=1000\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAPOWR\n",
            "[NAWEAP]\nCost=2000\nStrength=1000\nPower=-50\nFactory=UnitType\nWeaponsFactory=yes\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAREFN\n",
            "[NARADR]\nCost=1000\nStrength=800\nPower=-50\nRadar=yes\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAREFN\n",
            "[NATECH]\nCost=2000\nStrength=800\nPower=-50\nTechLevel=1\nOwner=Iraq\nPrerequisite=NARADR,NAWEAP\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[HTNK]\nCost=900\nStrength=400\nSpeed=6\nPrimary=Cannon\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAWEAP\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E2]\nCost=100\nStrength=125\nSpeed=4\nPrimary=Rifle\nTechLevel=1\nOwner=Iraq\nPrerequisite=NAHAND\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[DESO]\nCost=600\nStrength=150\nSpeed=4\nPrimary=RadBeam\nTechLevel=6\nOwner=Iraq\nPrerequisite=NAHAND,NATECH\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Cannon]\nDamage=90\nROF=65\nRange=6\nWarhead=AP\nProjectile=Invisible\n",
            "[Rifle]\nDamage=15\nROF=25\nRange=4\nWarhead=SA\nProjectile=Invisible\n",
            "[RadBeam]\nDamage=125\nROF=60\nRange=6\nWarhead=RadBeamWH\nProjectile=Invisible\n",
            "[Warheads]\n0=SA\n1=AP\n2=RadBeamWH\n",
            "[SA]\nVerses=100%,80%,60%,50%,25%,25%,50%,25%,25%,100%,100%\n",
            "[AP]\nVerses=25%,25%,25%,75%,100%,100%,75%,100%,100%,100%,100%\n",
            "[RadBeamWH]\nVerses=100%,100%,100%,50%,50%,50%,0%,0%,0%,100%,100%\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[NACNST]\nFoundation=4x4\n[NAPOWR]\nFoundation=2x2\n[NAHAND]\nFoundation=2x2\n[NAREFN]\nFoundation=3x3\n[NAWEAP]\nFoundation=3x4\n[NARADR]\nFoundation=2x2\n[NATECH]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Iraq");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((16, 16)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "NACNST", "Iraq", 12, 12);
        spawn(&mut sim, &rules, &registry, "NAPOWR", "Iraq", 16, 12);
        spawn(&mut sim, &rules, &registry, "NAPOWR", "Iraq", 16, 10);
        spawn(&mut sim, &rules, &registry, "NAHAND", "Iraq", 16, 15);
        spawn(&mut sim, &rules, &registry, "NAREFN", "Iraq", 12, 17);
        spawn(&mut sim, &rules, &registry, "HARV", "Iraq", 10, 18);
        spawn(&mut sim, &rules, &registry, "NAWEAP", "Iraq", 20, 12);
        spawn(&mut sim, &rules, &registry, "NARADR", "Iraq", 10, 12);
        spawn(&mut sim, &rules, &registry, "NATECH", "Iraq", 10, 14);
        for (rx, ry) in [(18, 20), (19, 20), (20, 20), (21, 20), (22, 20)] {
            spawn(&mut sim, &rules, &registry, "HTNK", "Iraq", rx, ry);
        }
        // Even with 2 Desolators already owned and $8000 cash, Barracks must train E2 Conscripts, never a 3rd DESO.
        spawn(&mut sim, &rules, &registry, "DESO", "Iraq", 17, 18);
        spawn(&mut sim, &rules, &registry, "DESO", "Iraq", 18, 18);
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        let cur = production::credits_for_owner(&sim, "Iraq");
        crate::sim::credit_income::add_credits(&mut sim.houses, player, 8000 - cur);
        assert!(sim.set_player_rts_delegated(true));
        let cmds =
            sim.delegated_production_for_test(player, &rules, Some(&registry), FrameEffects::default());
        let queued: Vec<String> = cmds
            .iter()
            .filter_map(|c| match c {
                Command::QueueProduction { type_id } => {
                    Some(sim.interner.resolve(*type_id).to_owned())
                }
                _ => None,
            })
            .collect();
        assert!(
            !queued.iter().any(|n| n == "DESO"),
            "must cap non-siege DESO at 2 and never spam it: {queued:?}"
        );
        assert!(
            queued.iter().any(|n| n == "E2"),
            "must prefer cost-effective basic infantry E2 swarm: {queued:?}"
        );
    }

    #[test]
    fn committed_assault_wave_presses_enemy_instead_of_retreating_after_vanguard_losses() {
        let mut rules_with_amove = String::from(SOLDIER_RULES);
        rules_with_amove.push_str("[SOLDIER]\nCanPassiveAquire=yes\n");
        let (mut sim, rules, registry, player, _enemy) = setup(&rules_with_amove);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((3, 15)));
        let _home: Vec<u64> = [(3, 15), (4, 15), (3, 16), (4, 16)]
            .into_iter()
            .map(|(rx, ry)| spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", rx, ry))
            .collect();
        let survivors = [
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 22, 15),
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 22, 16),
        ];
        let vanguard = [
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 23, 15),
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 23, 16),
        ];
        let foe = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 28, 15);
        assert!(sim.set_player_rts_delegated(true));
        // Pass 1: 4 attackers launch on the enemy front at (28, 15).
        let _ = combat_pass(&mut sim, &rules);
        // Simulate 2 vanguard units dying in the opening volley, leaving only 2 survivors right near the enemy.
        for dead in vanguard {
            sim.substrate.entities.remove(dead);
        }
        let cmds = combat_pass(&mut sim, &rules);
        // Survivors must keep pressing toward the enemy (x >= 24), NOT abort and retreat home to stage (x ~ 9).
        let retreated_home = cmds.iter().any(|c| match c {
            Command::AttackMove {
                entity_id,
                destination: Some(TargetKind::Cell(rx, _)),
                ..
            }
            | Command::Move {
                entity_id,
                target_rx: rx,
                ..
            }
            | Command::Guard {
                entity_id,
                target: Some(TargetKind::Cell(rx, _)),
            } => survivors.contains(entity_id) && *rx < 15,
            _ => false,
        });
        assert!(
            !retreated_home,
            "committed attackers engaged near enemy ({foe}) must not abort and retreat home after vanguard losses: {cmds:?}"
        );
    }

    #[test]
    fn yuri_grinder_sends_mind_controlled_enemy_unit_into_grinder() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=YAGRND\n",
            "[VehicleTypes]\n0=HTNK\n",
            "[YAGRND]\nStrength=1000\nGrinding=yes\nOwner=Americans\n",
            "[HTNK]\nCost=900\nStrength=400\nSpeed=6\nPrimary=Cannon\nOwner=Russians\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[Cannon]\nDamage=90\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[YAGRND]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((12, 12)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let grinder = spawn(&mut sim, &rules, &registry, "YAGRND", "Americans", 12, 12);
        let captured = spawn(&mut sim, &rules, &registry, "HTNK", "Americans", 16, 12);
        sim.substrate
            .entities
            .get_mut(captured)
            .unwrap()
            .seldom
            .mind_control = crate::sim::capture_manager::MindControlLink::controlled_by_for_test(grinder);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        let expected = Command::clicked_mission(
            captured,
            MissionType::Eaten,
            TargetKind::Entity(grinder),
        );
        assert!(
            cmds.iter().any(|c| *c == expected),
            "expected mind-controlled enemy tank to be sent into YAGRND grinder: {cmds:?}"
        );
    }

    #[test]
    fn delegated_harvester_target_follows_five_miner_two_wf_and_six_miner_three_wf() {
        // 1 WF ramps to 3-4 harvesters once early armor stands.
        assert_eq!(delegated_harvester_target(2, 1, 1, false, false), 2);
        assert_eq!(delegated_harvester_target(2, 1, 2, false, false), 3);
        assert_eq!(delegated_harvester_target(2, 1, 3, false, false), 4);
        // 2 WF -> 5 harvesters ("五牛两重").
        assert_eq!(delegated_harvester_target(2, 2, 4, false, false), 5);
        // 3 WF -> 6 harvesters ("六牛三重").
        assert_eq!(delegated_harvester_target(2, 3, 5, false, false), 6);
        // Under immediate base attack, hold at refinery replacement floor.
        assert_eq!(delegated_harvester_target(2, 2, 6, true, false), 2);
        // Yuri Slave Miners stay bounded to 3-4.
        assert_eq!(delegated_harvester_target(2, 2, 4, false, true), 4);
        assert_eq!(delegated_harvester_target(2, 3, 6, false, true), 4);
    }

    #[test]
    fn outer_harvester_receives_priority_patrol_escort_over_static_buildings() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=GACNST\n1=GAPOWR\n2=GAPILE\n3=GAREFN\n",
            "[VehicleTypes]\n0=HARV\n1=MTNK\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[GAPOWR]\nStrength=750\nPower=500\nOwner=Americans\n",
            "[GAPILE]\nStrength=600\nOwner=Americans\n",
            "[GAREFN]\nStrength=1000\nRefinery=yes\nResourceDestination=yes\nOwner=Americans\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[MTNK]\nCost=700\nStrength=350\nSpeed=7\nPrimary=Cannon\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[Cannon]\nDamage=60\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=4x4\n[GAPOWR]\nFoundation=2x2\n[GAPILE]\nFoundation=2x2\n[GAREFN]\nFoundation=3x3\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((12, 12)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 12);
        spawn(&mut sim, &rules, &registry, "GAPOWR", "Americans", 16, 12);
        spawn(&mut sim, &rules, &registry, "GAPILE", "Americans", 16, 15);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 12, 16);
        let outer_harv_pos = (28_u16, 12_u16);
        spawn(&mut sim, &rules, &registry, "HARV", "Americans", outer_harv_pos.0, outer_harv_pos.1);
        for idx in 0..8_u16 {
            spawn(&mut sim, &rules, &registry, "MTNK", "Americans", 10 + (idx % 4), 10 + (idx / 4));
        }

        let units = sim.rts_combat_units(player, &rules);
        let geom = sim.rts_squad_geometry(player, &rules, &units, None);
        assert_eq!(
            geom.patrol.first().copied(),
            Some(outer_harv_pos),
            "exposed outer harvester must take priority at front of patrol posts: {:?}",
            geom.patrol
        );
        let squads = squads::assign_squads(
            &units,
            geom.anchor,
            &geom.defensive,
            &geom.patrol,
            MobileMode::AttackOnly,
            None,
        );
        let patrol_posts: Vec<_> = squads
            .values()
            .filter(|a| a.role == SquadRole::Patrol)
            .map(|a| a.post)
            .collect();
        assert!(
            !patrol_posts.is_empty() && patrol_posts.iter().all(|&p| p == Some(outer_harv_pos)),
            "patrol escort units should be posted directly on the exposed outer harvester: {patrol_posts:?}"
        );
    }

    #[test]
    fn delegated_harvester_avoids_ore_inside_enemy_territory() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[VehicleTypes]\n0=HARV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans,Russians\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((8, 18)));
        sim.houses.register(p_house);
        let mut e_house = HouseState::new(enemy, 1, Some(enemy), false, 0, 10);
        e_house.set_base_center_for_test(Some((26, 12)));
        sim.houses.register(e_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 8, 18);
        spawn(&mut sim, &rules, &registry, "GACNST", "Russians", 26, 12);
        let harv = spawn(&mut sim, &rules, &registry, "HARV", "Americans", 16, 15);
        assert!(sim.set_player_rts_delegated(true));

        let avoid =
            crate::sim::miner::ore_scan::EnemyTerritoryAvoidance::for_owner(&sim, player)
                .expect("enemy structure creates territory avoidance");
        assert!(
            avoid.is_hostile_cell((22, 12)),
            "ore 4 cells from enemy ConYard must be classified as hostile enemy territory"
        );
        assert!(
            !avoid.is_hostile_cell((8, 16)),
            "ore 2 cells from friendly ConYard and 18 cells from enemy must be safe"
        );

        // If harvester somehow heads into enemy territory, watchdog recalls it safely.
        sim.substrate
            .entities
            .get_mut(harv)
            .unwrap()
            .navigation
            .set_nav_com_for_test(Some(crate::sim::components::NavTargetRef::cell(22, 12)));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Move { entity_id, .. } | Command::MegaMission { entity_id, .. }
                if *entity_id == harv
            )),
            "expected harvester safety watchdog to pull back harvester heading into enemy base: {cmds:?}"
        );
    }

    #[test]
    fn neutral_tech_buildings_are_ignored_and_enemy_tech_is_deprioritized() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n2=Neutral\n",
            "[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n[Neutral]\nSide=Civilian\n",
            "[BuildingTypes]\n0=CABHUT\n1=CAOILD\n2=NAPOWR\n",
            "[InfantryTypes]\n2=SOLDIER\n",
            "[CAOILD]\nStrength=1000\nCapturable=yes\nOwner=Americans,Russians,Neutral\n",
            "[NAPOWR]\nStrength=750\nPower=150\nOwner=Russians\n",
            "[SOLDIER]\nStrength=100\nSpeed=4\nSpeedType=Foot\nPrimary=Rifle\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[CAOILD]\nFoundation=2x2\n[NAPOWR]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let neutral = sim.interner.intern("Neutral");
        sim.houses
            .register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        // Deliberately leave multiplay_passive=false to verify Neutral house
        // name filtering also protects gray/uncaptured tech buildings.
        sim.houses
            .register(HouseState::new(neutral, 2, Some(neutral), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);

        let neutral_oil = spawn(&mut sim, &rules, &registry, "CAOILD", "Neutral", 14, 14);
        let enemy_oil = spawn(&mut sim, &rules, &registry, "CAOILD", "Russians", 22, 14);
        let enemy_pwr = spawn(&mut sim, &rules, &registry, "NAPOWR", "Russians", 22, 18);
        let soldier = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 10, 14);
        let facts = [UnitFacts {
            id: soldier,
            rx: 10,
            ry: 14,
            health: 100,
            ground: true,
            anti_air: false,
            can_attack_move: true,
            damage: 20,
            deployer: false,
            deployed: false,
            idle_guard: true,
        }];
        let objs = sim.rts_enemy_objectives(player, &rules, false, &[&facts[0]]);
        assert!(
            objs.iter().all(|o| o.id != neutral_oil),
            "uncaptured neutral tech building must never be targeted: {objs:?}"
        );
        assert!(
            objs.iter().any(|o| o.id == enemy_oil),
            "enemy-owned tech building remains targetable as a low-priority objective"
        );
        assert_eq!(
            sim.classify_objective_threat(&rules, enemy_pwr, false),
            4,
            "regular enemy structure stays tier 4"
        );
        assert_eq!(
            sim.classify_objective_threat(&rules, enemy_oil, false),
            5,
            "unarmed capturable tech structure is deprioritized to tier 5"
        );
    }

    #[test]
    fn loaded_truck_avoids_an_offline_dock_and_waits_when_all_are_busy() {
        let mut s = crate::sim::world::refinery_dock_cycle_tests::returning_scene();
        let owner = s.sim.interner.get("Americans").unwrap();
        let mut ai = PlayerRts::network_operator(owner, crate::skirmish_launch::AiDifficulty::Normal);
        let now = s.sim.session.binary_frame();
        s.sim.substrate.mission_assign_exact(
            s.miner, crate::sim::mission::MissionId::from_known(MissionType::Guard), now,
        ).unwrap();
        s.sim.substrate.entities.get_mut(s.refinery).unwrap().set_temporal_for_test(
            crate::sim::temporal::TemporalState::warped_by_for_test(s.other),
        );
        let orders = s.sim.plan_harvester_safety(&mut ai, &s.rules);
        assert!(orders.iter().any(|o| o.unit == s.miner && o.objective == Some(s.other)));
        s.sim.substrate.entities.get_mut(s.other).unwrap().seldom.radio_contacts
            .set_slot(0, s.refinery);
        let orders = s.sim.plan_harvester_safety(&mut ai, &s.rules);
        assert!(orders.iter().all(|o| o.unit != s.miner));
    }

    #[test]
    fn network_operator_lets_loaded_miners_queue_dock_and_pay() {
        use crate::sim::world::refinery_dock_cycle_tests::{frame, returning_scene};
        use crate::sim::mission::MissionId;
        for stranded in [false, true] {
            let mut s = returning_scene();
            let owner = s.sim.interner.get("Americans").unwrap();
            let mut ai = PlayerRts::network_operator(owner, crate::skirmish_launch::AiDifficulty::Hard);
            if stranded {
                let now = s.sim.session.binary_frame();
                s.sim.substrate.mission_assign_exact(
                    s.miner, MissionId::from_known(MissionType::Guard), now,
                ).unwrap();
                let orders = s.sim.plan_harvester_safety(&mut ai, &s.rules);
                let order = orders.iter().find(|o| o.unit == s.miner)
                    .expect("a stranded loaded truck needs a dock order");
                assert_eq!(order.command, Command::clicked_mission(
                    s.miner, MissionType::Enter, TargetKind::Entity(s.refinery),
                ));
                assert!(s.sim.apply_command("Americans", &order.command, Some(&s.rules)));
            }
            let mut staged = false;
            let mut paid = 0;
            for i in 0..1500 {
                paid = frame(&mut s);
                if paid == 1000 { break; }
                let truck = s.sim.substrate.entities.get(s.miner).unwrap();
                let returning = truck.mission.current().known() == Some(MissionType::Harvest)
                    && truck.miner_state() == Some(MinerState::ReturnToRefinery);
                let queue_cell = returning && matches!(truck.navigation.nav_com(),
                    Some(crate::sim::components::NavTargetRef::Cell { .. }));
                if (queue_cell && !staged) || i % 15 == 0 {
                    staged |= queue_cell;
                    let orders = s.sim.plan_harvester_safety(&mut ai, &s.rules);
                    assert!(!orders.iter().any(|o| o.unit == s.miner),
                        "planner interrupted the ore trip on frame {i}, queued={queue_cell}");
                }
            }
            if !stranded { assert!(staged, "must exercise the non-ore queue cell"); }
            assert_eq!(paid, 1000, "40 bales must reach the house, stranded={stranded}");
            assert!(s.sim.substrate.entities.get(s.miner).unwrap().miner.as_ref().unwrap().cargo().is_empty());
        }
    }

    #[test]
    fn harvester_watchdog_recovers_stuck_harvest_and_resets_when_moving() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=GACNST\n1=GAREFN\n",
            "[VehicleTypes]\n0=HARV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[GAREFN]\nStrength=1000\nRefinery=yes\nResourceDestination=yes\nOwner=Americans\n",
            "[HARV]\nCost=1400\nStrength=600\nSpeed=5\nHarvester=yes\nResourceGatherer=yes\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=2x2\n[GAREFN]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((8, 18)));
        sim.houses.register(p_house);
        sim.houses
            .register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);

        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 8, 18);
        spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 8, 14);
        let harv = spawn(&mut sim, &rules, &registry, "HARV", "Americans", 22, 18);
        assert!(sim.set_player_rts_delegated(true));

        // Simulate a harvester frozen in place on a distant Harvest run for 10 visits.
        {
            let ent = sim.substrate.entities.get_mut(harv).unwrap();
            ent.mission.set_current_for_test(
                crate::sim::mission::MissionId::from_known(MissionType::Harvest),
                0,
            );
            ent.navigation
                .set_nav_com_for_test(Some(crate::sim::components::NavTargetRef::cell(24, 18)));
        }
        sim.player_rts
            .as_mut()
            .unwrap()
            .harvester_watch
            .insert(harv, ((22, 18), 9, 1));
        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::Move { entity_id, target_rx: 8, target_ry: 14 } if *entity_id == harv
            )),
            "expected stuck distant harvester to redirect back to refinery to un-jam: {cmds:?}"
        );

        // Moving to a new cell resets the stuck counter cleanly.
        sim.substrate
            .entities
            .get_mut(harv)
            .unwrap()
            .position
            .set_rx_for_test(21);
        let _ = combat_pass(&mut sim, &rules);
        let entry = sim
            .player_rts
            .as_ref()
            .unwrap()
            .harvester_watch
            .get(&harv)
            .copied();
        assert_eq!(entry, Some(((21, 18), 0, 0)));
    }

    #[test]
    fn base_defense_prioritizes_enemy_engineer_over_closer_rifleman() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[InfantryTypes]\n0=SOLDIER\n1=SENGINEER\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[SOLDIER]\nStrength=125\nSpeed=4\nPrimary=Rifle\nOwner=Americans,Russians\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[SENGINEER]\nStrength=75\nSpeed=4\nEngineer=yes\nOwner=Russians\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=25\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((12, 14)));
        sim.houses.register(p_house);
        let mut e_house = HouseState::new(enemy, 1, Some(enemy), false, 0, 10);
        e_house.set_base_center_for_test(Some((24, 14)));
        sim.houses.register(e_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 12, 14);
        for (x, y) in [(10, 14), (10, 15), (11, 16)] {
            spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", x, y);
        }
        let _closer_rifle = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 15, 14);
        let engineer = spawn(&mut sim, &rules, &registry, "SENGINEER", "Russians", 18, 14);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        let eng_attackers = cmds
            .iter()
            .filter(|c| matches!(c, Command::Attack { target_id, .. } if *target_id == engineer))
            .count();
        assert!(
            eng_attackers >= 2,
            "base defenders must focus-fire enemy engineer ({engineer}) before closer rifleman: {cmds:?}"
        );
    }

    #[test]
    fn war_factory_hunt_stages_deathball_instead_of_four_unit_trickle() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=GACNST\n1=GAWEAP\n",
            "[VehicleTypes]\n0=MTNK\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans,Russians\n",
            "[GAWEAP]\nStrength=1000\nWeaponsFactory=yes\nFactory=UnitType\nOwner=Americans\n",
            "[MTNK]\nCost=700\nStrength=350\nSpeed=7\nPrimary=Cannon\nCanPassiveAquire=yes\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[Cannon]\nDamage=65\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[GACNST]\nFoundation=2x2\n[GAWEAP]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((8, 18)));
        sim.houses.register(p_house);
        let mut e_house = HouseState::new(enemy, 1, Some(enemy), false, 0, 10);
        e_house.set_base_center_for_test(Some((26, 12)));
        sim.houses.register(e_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 8, 18);
        spawn(&mut sim, &rules, &registry, "GAWEAP", "Americans", 10, 18);
        spawn(&mut sim, &rules, &registry, "GACNST", "Russians", 26, 12);
        // 8 tanks total -> 4 home/patrol + 4 attackers (below 11-unit WF deathball threshold).
        for (x, y) in [
            (7, 16),
            (8, 16),
            (9, 16),
            (10, 16),
            (11, 16),
            (12, 16),
            (11, 15),
            (12, 15),
        ] {
            spawn(&mut sim, &rules, &registry, "MTNK", "Americans", x, y);
        }
        sim.advance_master_frame(
            &[],
            &rules,
            Some(&registry),
            67,
            TickLane::Ordinary,
            false,
            &mut FrameEffects::default(),
        )
        .unwrap();
        assert!(sim.set_player_rts_delegated(true));
        let _ = combat_pass(&mut sim, &rules);
        let launched = matches!(
            sim.player_rts.as_ref().and_then(|r| r.attack),
            Some(AttackMode::Hunt { launched: true, .. })
        );
        assert!(
            !launched,
            "1-WF army with only 4 attackers must keep staging a real deathball instead of trickle-launching"
        );
    }

    #[test]
    fn garrison_spreads_troopers_across_second_building_instead_of_stopping_at_one() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Neutral\n[Americans]\nSide=GDI\n[Neutral]\nSide=Civilian\nMultiplayPassive=yes\n",
            "[BuildingTypes]\n0=CABHUT\n1=CACITY\n",
            "[InfantryTypes]\n0=E1\n",
            "[CABHUT]\nStrength=600\nCanBeOccupied=yes\nMaxNumberOccupants=6\nOwner=Neutral\n",
            "[CACITY]\nStrength=600\nCanBeOccupied=yes\nMaxNumberOccupants=6\nOwner=Neutral\n",
            "[E1]\nStrength=125\nSpeed=4\nPrimary=Rifle\nOccupier=yes\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[Rifle]\nDamage=20\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[CABHUT]\nFoundation=2x2\n[CACITY]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let neutral = sim.interner.intern("Neutral");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((14, 14)));
        sim.houses.register(p_house);
        let mut n_house = HouseState::new(neutral, 1, Some(neutral), false, 0, 10);
        n_house.set_multiplay_passive_for_test(true);
        sim.houses.register(n_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let bld1 = spawn(&mut sim, &rules, &registry, "CABHUT", "Neutral", 14, 14);
        let bld2 = spawn(&mut sim, &rules, &registry, "CACITY", "Neutral", 18, 14);
        sim.fog = crate::sim::vision::FogState::new(33, 33);
        sim.fog.reveal_all_for_owner(player);
        for (x, y) in [(12, 14), (12, 15), (13, 16), (16, 16), (17, 16), (18, 16), (19, 16), (15, 17)] {
            spawn(&mut sim, &rules, &registry, "E1", "Americans", x, y);
        }
        assert!(sim.set_player_rts_delegated(true));

        let cmds1 = combat_pass(&mut sim, &rules);
        let targets1: BTreeSet<u64> = cmds1
            .iter()
            .filter_map(|c| match c {
                Command::CaptureBuilding { target_building_id, .. } => Some(*target_building_id),
                _ => None,
            })
            .collect();
        assert!(
            targets1.contains(&bld1) && targets1.contains(&bld2),
            "garrison orders must spread troopers across BOTH buildings ({bld1} & {bld2}), got {cmds1:?}"
        );
    }

    #[test]
    fn engineer_captures_neutral_oil_derrick_and_enemy_structure() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n2=Neutral\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n[Neutral]\nSide=Civilian\nMultiplayPassive=yes\n",
            "[BuildingTypes]\n0=CAOILD\n1=NACNST\n",
            "[InfantryTypes]\n0=ENGINEER\n",
            "[CAOILD]\nStrength=1000\nCapturable=yes\nProduceCashAmount=20\nProduceCashDelay=100\nOwner=Neutral\n",
            "[NACNST]\nStrength=1000\nConstructionYard=yes\nCapturable=yes\nOwner=Russians\n",
            "[ENGINEER]\nStrength=75\nSpeed=4\nEngineer=yes\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[CAOILD]\nFoundation=2x2\n[NACNST]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let neutral = sim.interner.intern("Neutral");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((12, 14)));
        sim.houses.register(p_house);
        sim.houses.register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        let mut n_house = HouseState::new(neutral, 2, Some(neutral), false, 0, 10);
        n_house.set_multiplay_passive_for_test(true);
        sim.houses.register(n_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let oil = spawn(&mut sim, &rules, &registry, "CAOILD", "Neutral", 18, 14);
        let enemy_cy = spawn(&mut sim, &rules, &registry, "NACNST", "Russians", 22, 14);
        let eng1 = spawn(&mut sim, &rules, &registry, "ENGINEER", "Americans", 14, 14);
        let eng2 = spawn(&mut sim, &rules, &registry, "ENGINEER", "Americans", 14, 16);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::CaptureBuilding { engineer_id, target_building_id }
                if (*engineer_id == eng1 || *engineer_id == eng2) && *target_building_id == oil
            )),
            "expected engineer to capture neutral Oil Derrick ({oil}): {cmds:?}"
        );
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::CaptureBuilding { engineer_id, target_building_id }
                if (*engineer_id == eng1 || *engineer_id == eng2) && *target_building_id == enemy_cy
            )),
            "expected second engineer to capture enemy ConYard ({enemy_cy}): {cmds:?}"
        );
    }

    #[test]
    fn occupy_garrison_fills_multiple_houses_past_old_cap() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Neutral\n[Americans]\nSide=GDI\n[Neutral]\nSide=Civilian\nMultiplayPassive=yes\n",
            "[BuildingTypes]\n0=CAHSE01\n",
            "[InfantryTypes]\n0=E1\n",
            "[CAHSE01]\nStrength=600\nCanBeOccupied=yes\nMaxNumberOccupants=10\nOwner=Neutral\n",
            "[E1]\nStrength=125\nSpeed=4\nOccupier=yes\nPrimary=M60\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
            "[M60]\nDamage=15\nRange=4\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[CAHSE01]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let neutral = sim.interner.intern("Neutral");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((10, 10)));
        sim.houses.register(p_house);
        let mut n_house = HouseState::new(neutral, 1, Some(neutral), false, 0, 10);
        n_house.set_multiplay_passive_for_test(true);
        sim.houses.register(n_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        sim.fog = crate::sim::vision::FogState::new(33, 33);
        sim.fog.reveal_all_for_owner(player);

        let h1 = spawn(&mut sim, &rules, &registry, "CAHSE01", "Neutral", 20, 20);
        let h2 = spawn(&mut sim, &rules, &registry, "CAHSE01", "Neutral", 26, 20);
        for i in 0..10 {
            let x = 18 + (i % 5) as u16;
            let y = 23 + (i / 5) as u16;
            spawn(&mut sim, &rules, &registry, "E1", "Americans", x, y);
        }
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 23, ry: 20 })));

        let cmds = combat_pass(&mut sim, &rules);
        let mut per_house: BTreeMap<u64, usize> = BTreeMap::new();
        for c in &cmds {
            if let Command::CaptureBuilding {
                target_building_id, ..
            } = *c
            {
                *per_house.entry(target_building_id).or_default() += 1;
            }
        }
        let total: usize = per_house.values().sum();
        assert!(
            total >= 10,
            "Occupy should dispatch >= 10 troopers in a single pass (old limit was 4): {cmds:?}"
        );
        assert!(
            per_house.get(&h1).copied().unwrap_or(0) >= 4
                && per_house.get(&h2).copied().unwrap_or(0) >= 4,
            "Occupy should fill both houses with solid fireteams: {per_house:?}"
        );
    }

    #[test]
    fn occupy_engineer_prioritizes_zone_neutral_tech_and_repairs_damaged_house() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Neutral\n[Americans]\nSide=GDI\n[Neutral]\nSide=Civilian\nMultiplayPassive=yes\n",
            "[BuildingTypes]\n0=CAOILD\n1=CAHSE01\n",
            "[InfantryTypes]\n0=ENGINEER\n",
            "[CAOILD]\nStrength=1000\nCapturable=yes\nProduceCashAmount=20\nProduceCashDelay=100\nOwner=Neutral\n",
            "[CAHSE01]\nStrength=600\nCanBeOccupied=yes\nMaxNumberOccupants=10\nOwner=Americans\n",
            "[ENGINEER]\nStrength=75\nSpeed=4\nEngineer=yes\nOwner=Americans\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str(
            "[CAOILD]\nFoundation=2x2\n[CAHSE01]\nFoundation=2x2\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let neutral = sim.interner.intern("Neutral");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((10, 10)));
        sim.houses.register(p_house);
        let mut n_house = HouseState::new(neutral, 1, Some(neutral), false, 0, 10);
        n_house.set_multiplay_passive_for_test(true);
        sim.houses.register(n_house);
        sim.session.set_current_house_for_test(Some(player));
        // Also verify Occupy explicitly enables zone engineers in Campaign mode!
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        sim.fog = crate::sim::vision::FogState::new(33, 33);
        sim.fog.reveal_all_for_owner(player);

        let oil_zone = spawn(&mut sim, &rules, &registry, "CAOILD", "Neutral", 18, 18);
        let house_zone = spawn(&mut sim, &rules, &registry, "CAHSE01", "Americans", 22, 18);
        if let Some(h) = sim.substrate.entities.get_mut(house_zone) {
            h.health.set_for_test(200);
        }
        let eng1 = spawn(&mut sim, &rules, &registry, "ENGINEER", "Americans", 16, 18);
        let eng2 = spawn(&mut sim, &rules, &registry, "ENGINEER", "Americans", 17, 19);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 20, ry: 18 })));

        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::CaptureBuilding { engineer_id, target_building_id }
                if (*engineer_id == eng1 || *engineer_id == eng2) && *target_building_id == oil_zone
            )),
            "expected engineer to prioritize neutral tech in Occupy zone ({oil_zone}): {cmds:?}"
        );
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                Command::CaptureBuilding { engineer_id, target_building_id }
                if (*engineer_id == eng1 || *engineer_id == eng2) && *target_building_id == house_zone
            )),
            "expected second engineer to repair damaged house in Occupy zone ({house_zone}): {cmds:?}"
        );
    }

    #[test]
    fn tank_bunker_garrisons_eligible_tank_automatically() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=NATBNK\n",
            "[VehicleTypes]\n0=HTNK\n",
            "[NATBNK]\nStrength=600\nBunker=yes\nOwner=Americans\n",
            "[HTNK]\nStrength=400\nSpeed=6\nBunkerable=yes\nPrimary=Cannon\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[Cannon]\nDamage=90\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[NATBNK]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((14, 14)));
        sim.houses.register(p_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let bunker = spawn(&mut sim, &rules, &registry, "NATBNK", "Americans", 14, 14);
        let tank = spawn(&mut sim, &rules, &registry, "HTNK", "Americans", 18, 14);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        let expected = Command::clicked_mission(tank, MissionType::Enter, TargetKind::Entity(bunker));
        assert!(
            cmds.iter().any(|c| *c == expected),
            "expected eligible tank to enter empty friendly Tank Bunker: {cmds:?}"
        );
    }

    #[test]
    fn magnetron_drops_lifted_enemy_tank_over_enemy_building() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[BuildingTypes]\n0=NACNST\n",
            "[VehicleTypes]\n0=TELE\n1=HTNK\n",
            "[NACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Russians\n",
            "[TELE]\nStrength=150\nSpeed=5\nPrimary=MagBeam\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[HTNK]\nStrength=400\nSpeed=6\nPrimary=Cannon\nOwner=Russians\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[MagBeam]\nDamage=1\nRange=10\nWarhead=MagWH\nProjectile=Invisible\n",
            "[MagWH]\nIsLocomotor=yes\n",
            "[Cannon]\nDamage=90\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[NACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let mut p_house = HouseState::new(player, 0, Some(player), true, 0, 10);
        p_house.set_base_center_for_test(Some((10, 14)));
        sim.houses.register(p_house);
        sim.houses.register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let mag = spawn(&mut sim, &rules, &registry, "TELE", "Americans", 12, 14);
        let _enemy_bld = spawn(&mut sim, &rules, &registry, "NACNST", "Russians", 16, 14);
        let lifted = spawn(&mut sim, &rules, &registry, "HTNK", "Russians", 18, 15);
        sim.substrate
            .entities
            .get_mut(mag)
            .unwrap()
            .lift
            .set_target_for_test(Some(lifted));
        {
            let lifted_ent = sim.substrate.entities.get_mut(lifted).unwrap();
            lifted_ent.position.set_rx_for_test(17);
            lifted_ent.position.set_ry_for_test(15);
            lifted_ent.lift.set_swap_active_for_test(true);
        }
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(c, Command::Stop { entity_id } if *entity_id == mag)),
            "magnetron holding lifted enemy tank directly over enemy building must Stop to drop-crush it: {cmds:?}"
        );
    }

    #[test]
    fn ai_tier_selection_persists_before_and_across_rts_delegation_toggles() {
        let rules_text = "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n";
        let (mut sim, _rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        assert!(!sim.player_rts_delegated());
        assert_eq!(sim.player_rts_ai_tier(), RtsAiTier::Pro);

        // Player can change AI tier before turning RTS delegation on (e.g. Campaign Cooperative).
        assert_eq!(sim.cycle_player_rts_ai_tier(), Some(RtsAiTier::Novice));
        assert_eq!(sim.player_rts_ai_tier(), RtsAiTier::Novice);

        // Enabling RTS delegation picks up the chosen tier.
        assert!(sim.set_player_rts_delegated(true));
        assert_eq!(sim.player_rts_ai_tier(), RtsAiTier::Novice);

        // Cycling while delegated updates both active controller and persisted tier.
        assert_eq!(sim.cycle_player_rts_ai_tier(), Some(RtsAiTier::Standard));
        assert_eq!(sim.player_rts_ai_tier(), RtsAiTier::Standard);

        // Disabling and re-enabling RTS delegation preserves Standard tier.
        assert!(sim.set_player_rts_delegated(false));
        assert_eq!(sim.player_rts_ai_tier(), RtsAiTier::Standard);
        assert!(sim.set_player_rts_delegated(true));
        assert_eq!(sim.player_rts_ai_tier(), RtsAiTier::Standard);
    }

    #[test]
    fn second_mcv_deploys_even_when_main_conyard_exists() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[AI]\nBuildConst=GACNST\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[AMCV]\nStrength=1000\nSpeed=4\nDeploysInto=GACNST\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((10, 10)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let _yard = spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 10, 10);
        let mcv2 = spawn(&mut sim, &rules, &registry, "AMCV", "Americans", 18, 18);
        assert!(sim.set_player_rts_delegated(true));

        let mut generated = Vec::new();
        let mut effects = FrameEffects::default();
        sim.update_player_rts(&rules, player, None, &mut effects, &mut generated);
        let deployed_or_moved = generated.iter().any(|env| {
            matches!(
                env.payload,
                Command::DeployMcv { entity_id } | Command::Move { entity_id, .. }
                if entity_id == mcv2
            )
        });
        assert!(
            deployed_or_moved,
            "2nd MCV must deploy or move to deploy even when a main ConYard already exists: {generated:?}"
        );
    }

    #[test]
    fn crusher_tank_runs_over_crushable_infantry_instead_of_plinking() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[VehicleTypes]\n0=HTNK\n",
            "[InfantryTypes]\n0=E1\n",
            "[HTNK]\nStrength=400\nSpeed=6\nCost=900\nCrusher=yes\nPrimary=ApCannon\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[E1]\nStrength=125\nSpeed=4\nCrushable=yes\nPrimary=Rifle\nOwner=Russians\n",
            "[ApCannon]\nDamage=90\nRange=5.75\nWarhead=AP\nProjectile=Invisible\n",
            "[AP]\nVerses=25%,25%,25%,75%,100%,100%,50%,50%,50%,100%,100%\n",
            "[Rifle]\nDamage=15\nRange=4\nWarhead=SA\nProjectile=Invisible\n",
            "[SA]\nVerses=100%,100%,100%,50%,25%,25%,50%,50%,50%,100%,100%\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let tank = spawn(&mut sim, &rules, &registry, "HTNK", "Americans", 12, 12);
        let _tank2 = spawn(&mut sim, &rules, &registry, "HTNK", "Americans", 12, 13);
        let _inf = spawn(&mut sim, &rules, &registry, "E1", "Russians", 16, 12);
        assert!(sim.set_player_rts_delegated(true));

        let cmds = combat_pass(&mut sim, &rules);
        let crushed = cmds.iter().any(|c| {
            matches!(
                c,
                Command::Move { entity_id, target_rx, target_ry }
                if *entity_id == tank && (*target_rx == 16 || *target_rx == 17) && *target_ry == 12
            )
        });
        assert!(
            crushed,
            "AP-cannon crusher tank must drive onto/through crushable infantry instead of plinking 25% shells: {cmds:?}"
        );
    }

    #[test]
    fn repaired_tank_returns_to_combat_after_service_depot() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[VehicleTypes]\n0=HTNK\n",
            "[HTNK]\nStrength=400\nSpeed=6\nCost=900\nPrimary=ApCannon\nOwner=Americans,Russians\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[ApCannon]\nDamage=90\nRange=5.75\nWarhead=AP\nProjectile=Invisible\n",
            "[AP]\nVerses=25%,25%,25%,75%,100%,100%,50%,50%,50%,100%,100%\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let tank = spawn(&mut sim, &rules, &registry, "HTNK", "Americans", 12, 12);
        let _tank2 = spawn(&mut sim, &rules, &registry, "HTNK", "Americans", 12, 13);
        let enemy_tank = spawn(&mut sim, &rules, &registry, "HTNK", "Russians", 16, 12);
        assert!(sim.set_player_rts_delegated(true));
        // Simulate stale RepairUnit order left over after the tank was fully repaired.
        sim.player_rts.as_mut().unwrap().ordered.insert(
            tank,
            IssuedOrder {
                task: IssuedTask::RepairUnit,
                objective: Some(999),
                post: None,
            },
        );

        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            cmds.iter().any(|c| matches!(c, Command::Attack { attacker_id, target_id } if *attacker_id == tank && *target_id == enemy_tank)),
            "repaired tank at full HP must be released from RepairUnit and return to combat: {cmds:?}"
        );
    }

    #[test]
    fn campaign_normal_and_fallback_never_launch_autonomous_hunt() {
        let (mut sim, rules, registry, _player, _enemy) = setup(SOLDIER_RULES);
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        let leader = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 12, 12);
        let _ally = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 13, 12);
        let enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 22, 22);
        sim.fog.reveal_all_for_owner(sim.interner.intern("Americans"));

        // Full Campaign delegation: Normal must NOT arm Hunt.
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Normal));
        assert_eq!(sim.player_rts.as_ref().unwrap().attack, None);
        assert!(sim.player_rts.as_ref().unwrap().defend);

        // Completing/invalidating PrecisionStrike must fall back to ActiveDefense, never Hunt.
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(RtsTarget::Entity(enemy))));
        Simulation::fallback_rts_to_safe(sim.player_rts.as_mut().unwrap(), true);
        let rts = sim.player_rts.as_ref().unwrap();
        assert_eq!(rts.attack, None);
        assert_eq!(rts.directive, Some(RtsDirective::ActiveDefense));
        assert_eq!(rts.reserve, Some(ReserveMode::ActiveDefense));
        assert!(rts.defend);

        // Tactical quick orders: invalidating RallyForce clears directive back to manual.
        assert!(sim.enable_campaign_quick_orders());
        assert!(sim.set_player_rts_directive(RtsDirective::RallyForce(Some(leader))));
        Simulation::fallback_rts_to_safe(sim.player_rts.as_mut().unwrap(), true);
        let rts = sim.player_rts.as_ref().unwrap();
        assert_eq!(rts.attack, None);
        assert_eq!(rts.directive, None);
        assert_eq!(rts.reserve, None);
        assert!(!rts.defend);
    }

    fn attach_campaign_loss_trigger(sim: &mut Simulation, id: u64) {
        // DIRECT_TRIG enables LOSE_TRIG (ACTION_ANNOUNCE_LOSE = 68).
        let map = crate::map::map_file::MapFile::from_bytes(
            b"[Map]\nTheater=TEMPERATE\nSize=0,0,2,1\nLocalSize=0,0,2,1\n\
              [IsoMapPack5]\n1=DwALABwBAAIA/////wAAABEAAA==\n\
              [Triggers]\n\
              DIRECT_TRIG=Russians,<none>,Direct,0,1,1,1,0\n\
              LOSE_TRIG=Russians,<none>,Lose,0,0,1,1,0\n\
              [Events]\nDIRECT_TRIG=1,7,0,0\nLOSE_TRIG=1,8,0,0\n\
              [Actions]\nDIRECT_TRIG=1,53,2,LOSE_TRIG,0,0,0,0,A\nLOSE_TRIG=1,68,0,0,0,0,0,0,A\n\
              [Tags]\nLAB_TAG=0,Lab,DIRECT_TRIG\n",
        )
        .expect("parse map");
        sim.initialize_trigger_definitions(&map, &Default::default(), None, None, None);
        sim.attach_object_trigger_tag(id, Some("LAB_TAG"));
    }

    #[test]
    fn campaign_skips_lose_trigger_protected_entities() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n",
            "[VehicleTypes]\n0=MTNK\n",
            "[BuildingTypes]\n0=LAB\n",
            "[MTNK]\nStrength=300\nSpeed=6\nCost=700\nPrimary=Rifle\nOwner=Americans,Russians\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            "[LAB]\nStrength=500\nFoundation=2x2\nOwner=Russians\nCanBeOccupied=yes\nMaxNumberOccupants=4\n",
            "[Rifle]\nDamage=25\nRange=5\nWarhead=SA\nProjectile=Invisible\n",
            "[SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses.register(HouseState::new(player, 0, Some(player), true, 0, 10));
        sim.houses.register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        sim.fog = crate::sim::vision::FogState::new(32, 32);
        sim.fog.ensure_viewer(player);
        sim.fog.reveal_all_for_owner(player);

        let _tank = spawn(&mut sim, &rules, &registry, "MTNK", "Americans", 12, 12);
        let protected_lab = spawn(&mut sim, &rules, &registry, "LAB", "Russians", 16, 12);
        let unprotected_tank = spawn(&mut sim, &rules, &registry, "MTNK", "Russians", 16, 16);

        attach_campaign_loss_trigger(&mut sim, protected_lab);

        assert!(sim.campaign_protected_entity(protected_lab));
        assert!(!sim.campaign_protected_entity(unprotected_tank));

        let units = sim.rts_combat_units(player, &rules);
        let refs: Vec<&UnitFacts> = units.iter().collect();
        let objectives = sim.rts_enemy_objectives(player, &rules, false, &refs);
        assert!(
            objectives.iter().all(|o| o.id != protected_lab),
            "lose-trigger entity must never be auto-selected as an objective: {objectives:?}"
        );
        assert!(
            objectives.iter().any(|o| o.id == unprotected_tank),
            "normal revealed enemy should still be targetable: {objectives:?}"
        );
    }

    #[test]
    fn campaign_respects_fog_of_war_in_objectives_and_threats() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((10, 14)));
        sim.fog = crate::sim::vision::FogState::new(32, 32);
        sim.fog.ensure_viewer(player);
        let ally = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 10, 10);
        let hidden_enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 16, 10);
        sim.fog.reset_explored_for_owner(player);
        sim.fog.mark_visible_for_owner(player, 10, 10);

        let units = sim.rts_combat_units(player, &rules);
        let refs: Vec<&UnitFacts> = units.iter().collect();
        let geom = sim.rts_squad_geometry(player, &rules, &units, None);

        assert!(sim.rts_enemy_objectives(player, &rules, false, &refs).is_empty());
        assert!(sim.rts_threats(player, &rules, &geom, None, DEFEND_RADIUS, AREA_DEFENSE_ENGAGE_RADIUS).is_empty());

        // Revealing the enemy's cell exposes it to both planners.
        sim.fog.mark_visible_for_owner(player, 16, 10);
        assert!(sim.rts_enemy_objectives(player, &rules, false, &refs).iter().any(|o| o.id == hidden_enemy));
        assert!(sim.rts_threats(player, &rules, &geom, None, DEFEND_RADIUS, AREA_DEFENSE_ENGAGE_RADIUS).iter().any(|t| t.id == hidden_enemy));

        // Unrevealed enemy actively attacking our unit is still defended against.
        sim.fog.reset_explored_for_owner(player);
        sim.substrate
            .entities
            .get_mut(hidden_enemy)
            .unwrap()
            .attack_target
            .set_for_test(Some(TargetKind::Entity(ally)));
        assert!(sim.rts_threats(player, &rules, &geom, None, DEFEND_RADIUS, AREA_DEFENSE_ENGAGE_RADIUS).iter().any(|t| t.id == hidden_enemy));
    }

    #[test]
    fn campaign_never_auto_sells_buildings_or_sends_engineers() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n1=Russians\n2=Neutral\n",
            "[Americans]\nSide=GDI\n[Russians]\nSide=Nod\n[Neutral]\nSide=Civilian\nMultiplayPassive=yes\n",
            "[BuildingTypes]\n0=GACNST\n1=GAREFN\n2=CAOILD\n",
            "[InfantryTypes]\n0=ENGINEER\n1=E1\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nFoundation=3x3\nOwner=Americans\n",
            "[GAREFN]\nStrength=1000\nCost=2000\nRefinery=yes\nFoundation=3x3\nOwner=Americans\n",
            "[CAOILD]\nStrength=1000\nCapturable=yes\nProduceCashAmount=20\nFoundation=2x2\nOwner=Neutral\n",
            "[ENGINEER]\nStrength=75\nCost=500\nEngineer=yes\nOwner=Americans\n",
            "[E1]\nStrength=125\nCost=200\nPrimary=Rifle\nOwner=Americans\n",
            "[Rifle]\nDamage=25\nRange=4\nWarhead=SA\nProjectile=Invisible\n",
            "[SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        let neutral = sim.interner.intern("Neutral");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((10, 10)));
        sim.houses.register(house);
        sim.houses.register(HouseState::new(enemy, 1, Some(enemy), false, 0, 10));
        let mut n_house = HouseState::new(neutral, 2, Some(neutral), false, 0, 10);
        n_house.set_multiplay_passive_for_test(true);
        sim.houses.register(n_house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        sim.fog = crate::sim::vision::FogState::new(32, 32);
        sim.fog.ensure_viewer(player);
        sim.fog.reveal_all_for_owner(player);

        let _yard = spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 10, 10);
        let _r1 = spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 14, 10);
        let _r2 = spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 18, 10);
        let _r3 = spawn(&mut sim, &rules, &registry, "GAREFN", "Americans", 22, 10);
        let _oil = spawn(&mut sim, &rules, &registry, "CAOILD", "Neutral", 20, 20);
        let eng = spawn(&mut sim, &rules, &registry, "ENGINEER", "Americans", 12, 14);
        let _e1 = spawn(&mut sim, &rules, &registry, "E1", "Americans", 12, 12);
        assert!(sim.set_player_rts_delegated(true));

        let mut effects = FrameEffects::default();
        let prod_cmds = sim.delegated_production_for_test(player, &rules, None, effects.reborrow());
        assert!(
            !prod_cmds.iter().any(|c| matches!(c, Command::SellBuilding { .. })),
            "Campaign AI must never auto-sell surplus refineries or mission buildings: {prod_cmds:?}"
        );
        let c_cmds = combat_pass(&mut sim, &rules);
        assert!(
            !c_cmds.iter().any(|c| matches!(c, Command::CaptureBuilding { engineer_id, .. } if *engineer_id == eng)),
            "Campaign AI must keep Engineers under player control: {c_cmds:?}"
        );
    }

    #[test]
    fn campaign_precision_strike_cell_stays_inside_strike_zone_and_holds() {
        let (mut sim, rules, registry, player, _enemy) = setup(SOLDIER_RULES);
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        sim.houses
            .get_mut(&player)
            .unwrap()
            .set_base_center_for_test(Some((10, 14)));
        sim.fog = crate::sim::vision::FogState::new(32, 32);
        sim.fog.ensure_viewer(player);
        sim.fog.reveal_all_for_owner(player);
        let _ally = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 10, 14);
        let _ally2 = spawn(&mut sim, &rules, &registry, "SOLDIER", "Americans", 11, 14);
        // Outside STRIKE_ZONE_RADIUS (12) from (10, 14), but inside PRECISION_CLEAR_RADIUS (20).
        let far_enemy = spawn(&mut sim, &rules, &registry, "SOLDIER", "Russians", 26, 14);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::PrecisionStrike(RtsTarget::Cell { rx: 10, ry: 14 })));

        let cmds = combat_pass(&mut sim, &rules);
        assert!(
            !cmds.iter().any(|c| matches!(
                c,
                Command::Attack { target_id, .. } if *target_id == far_enemy
            ) || matches!(
                c,
                Command::AttackMove { destination: Some(TargetKind::Cell(26, 14)), .. }
            )),
            "Campaign PrecisionStrike(Cell) must not chase enemies outside STRIKE_ZONE_RADIUS: {cmds:?}"
        );
        let rts = sim.player_rts.as_ref().unwrap();
        assert_eq!(rts.attack, None, "Campaign must hold defensively instead of launching Hunt after strike completes");
        assert_eq!(rts.directive, Some(RtsDirective::ActiveDefense));
    }

    #[test]
    fn campaign_delegation_keeps_expansion_mcv_under_player_control() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nFoundation=3x3\nOwner=Americans\n",
            "[AMCV]\nStrength=1000\nDeploysInto=GACNST\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(rules_text);
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((10, 10)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        let _yard = spawn(&mut sim, &rules, &registry, "GACNST", "Americans", 10, 10);
        let mcv2 = spawn(&mut sim, &rules, &registry, "AMCV", "Americans", 18, 18);
        assert!(sim.set_player_rts_delegated(true));

        let mut generated = Vec::new();
        let mut effects = FrameEffects::default();
        sim.update_player_rts(&rules, player, None, &mut effects, &mut generated);
        assert!(
            !generated.iter().any(|env| matches!(
                env.payload,
                Command::DeployMcv { entity_id } | Command::Move { entity_id, .. }
                if entity_id == mcv2
            )),
            "Campaign AI must not auto-trek or deploy an extra MCV across mission maps: {generated:?}"
        );
    }

    #[test]
    fn network_campaign_deploys_only_an_available_starting_mcv_in_place() {
        use crate::rules::rule_policy::BootstrapRuleProfile;
        use crate::sim::arena_fixture::{clear_ground_ini, rival_arena};
        use crate::skirmish_launch::AiDifficulty;

        let rules = RuleSet::from_ini_with_fixed_art_for_test(
            &clear_ground_ini(concat!(
                "[AI]\nBuildConst=GACNST\n[BuildingTypes]\n0=GACNST\n[VehicleTypes]\n0=AMCV\n",
                "[GACNST]\nStrength=1000\nConstructionYard=yes\n",
                "[AMCV]\nStrength=450\nSpeed=5\nROT=5\nDeploysInto=GACNST\n",
                "Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
            )),
            &crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n"),
        )
        .unwrap();
        let mut sim = rival_arena(&rules, 1);
        let owner = sim.interner.intern("Americans");
        let mode = ScenarioGameMode::Wol;
        let policy = mode.stock_rule_policy_for_bootstrap(BootstrapRuleProfile::Campaign, None);
        sim.session.install_admission(mode, None, policy);
        sim.install_campaign_crew(
            owner,
            &[true, true],
            Some(AiDifficulty::Hard),
            Default::default(),
        );
        let piloted = sim.spawn_object("AMCV", owner, 6, 12, 0, &rules).unwrap();
        let scripted = sim.spawn_object("AMCV", owner, 12, 12, 0, &rules).unwrap();
        let protected = sim.spawn_object("AMCV", owner, 18, 12, 0, &rules).unwrap();
        let free = sim.spawn_object("AMCV", owner, 24, 12, 0, &rules).unwrap();
        assert!(sim.apply_network_possession(0, owner, Some(piloted)));
        let script = sim.interner.intern("Reinforcement");
        sim.team_script_vm
            .create_team(owner, script, vec![scripted], 0);
        attach_campaign_loss_trigger(&mut sim, protected);
        assert!(sim.campaign_protected_entity(protected));

        let mut generated = Vec::new();
        let mut effects = FrameEffects::default();
        sim.update_player_rts(&rules, owner, None, &mut effects, &mut generated);
        assert!(generated.is_empty());
        assert_eq!(sim.crew.operators[&owner].attack, None);
        assert_eq!(sim.crew.orders.len(), 1);
        assert!(matches!(
            sim.crew.orders[0].payload,
            Command::DeployMcv { entity_id } if entity_id == free
        ));
    }

    #[test]
    fn campaign_occupy_moves_starting_mcv_to_target_zone_instead_of_deploying_at_spawn() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[AI]\nBuildConst=GACNST\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[AMCV]\nStrength=1000\nSpeed=4\nDeploysInto=GACNST\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((8, 8)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        let mcv = spawn(&mut sim, &rules, &registry, "AMCV", "Americans", 8, 8);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 20, ry: 20 })));

        let mut generated = Vec::new();
        let mut effects = FrameEffects::default();
        sim.update_player_rts(&rules, player, None, &mut effects, &mut generated);
        assert!(
            generated.iter().any(|env| matches!(
                env.payload,
                Command::Move { entity_id, target_rx: 20, target_ry: 20 }
                if entity_id == mcv
            )),
            "Campaign Occupy must send the starting MCV toward the target zone: {generated:?}"
        );
        assert!(
            !generated.iter().any(|env| matches!(env.payload, Command::DeployMcv { entity_id } if entity_id == mcv)),
            "starting MCV must NOT deploy at spawn when Occupy directs it elsewhere: {generated:?}"
        );
    }

    #[test]
    fn occupy_moves_idle_mcv_to_nearest_buildable_site_when_exact_cell_is_blocked() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[AI]\nBuildConst=GACNST\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[AMCV]\nStrength=1000\nSpeed=4\nDeploysInto=GACNST\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((6, 6)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Skirmish);
        let _yard = sim
            .spawn_object_with_overlay_registry("GACNST", "Americans", 10, 10, 0, &rules, &registry)
            .expect("spawn yard");
        let mcv2 = sim
            .spawn_object_with_overlay_registry("AMCV", "Americans", 10, 14, 0, &rules, &registry)
            .expect("spawn mcv2");
        let _blocker = sim
            .spawn_object_with_overlay_registry("GACNST", "Americans", 18, 18, 0, &rules, &registry)
            .expect("spawn blocker");
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 18, ry: 18 })));

        let mut generated = Vec::new();
        let mut effects = FrameEffects::default();
        sim.update_player_rts(&rules, player, None, &mut effects, &mut generated);
        let moved = generated.iter().find_map(|env| match env.payload {
            Command::Move { entity_id, target_rx, target_ry } if entity_id == mcv2 => {
                Some((target_rx, target_ry))
            }
            _ => None,
        });
        let (tx, ty) = moved.expect("Occupy must send idle 2nd MCV toward a nearby buildable site");
        assert_ne!((tx, ty), (18, 18), "MCV must dodge the blocking building at (18, 18)");
        let dist = squads::cell_distance((tx, ty), (18, 18));
        assert!(dist <= 6, "chosen MCV site ({tx},{ty}) should be near target zone (18,18), dist={dist}");
    }

    #[test]
    fn occupy_deploys_mcv_upon_arriving_at_target_zone() {
        let rules_text = concat!(
            "[Countries]\n0=Americans\n[Americans]\nSide=GDI\n",
            "[AI]\nBuildConst=GACNST\n",
            "[BuildingTypes]\n0=GACNST\n",
            "[VehicleTypes]\n0=AMCV\n",
            "[GACNST]\nStrength=1000\nConstructionYard=yes\nOwner=Americans\n",
            "[AMCV]\nStrength=1000\nSpeed=4\nDeploysInto=GACNST\nOwner=Americans\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let art = crate::rules::ini_parser::IniFile::from_str("[GACNST]\nFoundation=2x2\n");
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules_and_fixed_art(
                rules_text, &art,
            );
        let player = sim.interner.intern("Americans");
        let mut house = HouseState::new(player, 0, Some(player), true, 0, 10);
        house.set_base_center_for_test(Some((6, 6)));
        sim.houses.register(house);
        sim.session.set_current_house_for_test(Some(player));
        sim.session.set_game_mode(ScenarioGameMode::Campaign);
        let mcv = spawn(&mut sim, &rules, &registry, "AMCV", "Americans", 20, 20);
        assert!(sim.set_player_rts_delegated(true));
        assert!(sim.set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: 20, ry: 20 })));

        let mut generated = Vec::new();
        let mut effects = FrameEffects::default();
        sim.update_player_rts(&rules, player, None, &mut effects, &mut generated);
        assert!(
            generated.iter().any(|env| matches!(env.payload, Command::DeployMcv { entity_id } if entity_id == mcv)),
            "MCV standing on a valid cell in the Occupy target zone must deploy: {generated:?}"
        );
    }

    fn load_retail_campaign(map_name: &str) -> crate::headless_scenario::HeadlessScenario {
        use crate::map::resolved_terrain::{ResolvedTerrainGrid, SharedCellDummy};
        use crate::map::tile_variant_selector::TileVariantSelectorCache;
        use crate::rules::rule_policy::RulePolicy;
        use crate::sim::scenario_bootstrap::{
            FreshScenarioPrefix, NativeStartBounds, ScenarioBootstrapRng,
        };
        use crate::sim::scenario_session::ScenarioDescriptor;

        let (root, mut assets) = crate::rules::retail_ini_fixture::retail_assets()
            .expect("run with RA2_DIR and VERA20K_REQUIRE_RETAIL_ASSETS=1");
        let mut map =
            crate::map::source::load_map_by_name_or_path_with_assets(&root, map_name, &assets)
                .expect("physical campaign map")
                .map;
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
            crate::map::theater::load_theater(&mut assets, &map.header.theater).expect("theater");
        rules.install_art_data(crate::rules::art_data::ArtRegistry::from_ini(&art_ini));
        let roster =
            crate::map::houses::parse_house_roster(&map.ini, &rules.color_schemes, Some(&rules));
        let lighting = crate::map::lighting::parse_lighting_profiles(&map.ini);
        let bounds = NativeStartBounds::from_map_header(&map.header).expect("bounds");
        map.special_flags.resolve_campaign_defaults(None);
        let descriptor = ScenarioDescriptor {
            seed: 0x44A1_EF,
            map_name: map_name.into(),
            theater: map.header.theater.clone(),
            rule_policy: RulePolicy::stock_campaign(),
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
        let (mut sim, _projection) = ScenarioBootstrapRng::new(descriptor.seed)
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
            .expect("campaign bootstrap");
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
        roots.extend(crate::map::actions::trigger_anim_class_roots(&rules, &map.actions));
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
        sim.construct_native_map_tubes(&map.ini).expect("tubes");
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
            |_, _| {},
        )
        .expect("finalize campaign scenario");
        sim.intern_rule_type_ids(&rules);
        sim.resolve_type_handles(&rules);
        sim.install_team_ai_registry(&teams, &rules);
        crate::sim::runtime::finalize_constructed_scenario(
            &mut sim,
            &map,
            &rules,
            &roster,
            RulePolicy::stock_campaign(),
            None,
            None,
        )
        .expect("post finalize");
        sim.session.publish_started();
        crate::headless_scenario::HeadlessScenario {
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

    fn run_retail_campaign_assist_smoke(map_name: &str, max_frames: u32, occupy_offset: Option<(i16, i16)>) {
        let mut scenario = load_retail_campaign(map_name);
        let rules = scenario.runtime.resources.rules.clone();
        let owner = scenario
            .sim()
            .delegable_rts_owner()
            .expect("campaign delegable player house");
        let owner_name = scenario.sim().interner.resolve(owner).to_string();
        assert!(scenario.runtime.simulation.set_player_rts_delegated(true));

        let protected_ids: BTreeSet<u64> = scenario
            .sim()
            .substrate
            .entities
            .values()
            .filter(|e| scenario.sim().campaign_protected_entity(e.stable_id()))
            .map(|e| e.stable_id())
            .collect();
        let starting_mcv = scenario
            .sim()
            .substrate
            .entities
            .values()
            .find(|e| {
                e.owner() == owner
                    && scenario
                        .sim()
                        .entity_object_type(e, &rules)
                        .and_then(|ty| ty.deploys_into.as_deref())
                        .and_then(|n| rules.object(n))
                        .is_some_and(|d| d.build_const_eligible())
            })
            .map(|e| (e.stable_id(), e.position.rx(), e.position.ry()));
        if let (Some((dx, dy)), Some((_, mx, my))) = (occupy_offset, starting_mcv) {
            let tx = (mx as i16 + dx).max(1) as u16;
            let ty = (my as i16 + dy).max(1) as u16;
            let ok = scenario
                .runtime
                .simulation
                .set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: tx, ry: ty }));
            eprintln!("[{map_name}] Issued Occupy({tx},{ty}) for starting MCV@{mx},{my} -> ok={ok}");
        }
        eprintln!(
            "[{map_name}] owner={owner_name} mode={:?} protected_entities={} starting_mcv={starting_mcv:?}",
            scenario.sim().session.game_mode(),
            protected_ids.len()
        );

        let mut sells = 0usize;
        let mut eng_captures = 0usize;
        let mut protected_attacks = 0usize;
        let mut mcv_moved = false;
        let mut mcv_deployed = false;
        let mut tracked_mcv: Option<(u64, u16, u16)> = starting_mcv;
        let mut issued_occupy_for_mcv = starting_mcv.is_some() && occupy_offset.is_some();
        let initial_conyards = scenario.sim().houses[&owner].build_const_order().len();

        for frame in 1..=max_frames {
            scenario.tick();
            if frame % 8 == 0 {
                if tracked_mcv.is_none() {
                    let found = scenario
                        .sim()
                        .substrate
                        .entities
                        .values()
                        .find(|e| {
                            e.owner() == owner
                                && scenario
                                    .sim()
                                    .entity_object_type(e, &rules)
                                    .and_then(|ty| ty.deploys_into.as_deref())
                                    .and_then(|n| rules.object(n))
                                    .is_some_and(|d| d.build_const_eligible())
                        })
                        .map(|e| (e.stable_id(), e.position.rx(), e.position.ry()));
                    if let Some(found) = found {
                        tracked_mcv = Some(found);
                        if !issued_occupy_for_mcv && let Some((dx, dy)) = occupy_offset {
                            let tx = (found.1 as i16 + dx).max(1) as u16;
                            let ty = (found.2 as i16 + dy).max(1) as u16;
                            let ok = scenario
                                .runtime
                                .simulation
                                .set_player_rts_directive(RtsDirective::Occupy(RtsTarget::Cell { rx: tx, ry: ty }));
                            issued_occupy_for_mcv = true;
                            eprintln!("[{map_name} F{frame}] Reinforcement MCV {}@{},{} arrived -> Occupy({tx},{ty}) ok={ok}", found.0, found.1, found.2);
                        }
                    }
                }
                let sim = scenario.sim();
                for e in sim.substrate.entities.values() {
                    if e.owner() != owner || !sim.order_actor_admits(e.stable_id()) {
                        continue;
                    }
                    if e.category() == EntityCategory::Structure && e.building_down() {
                        sells += 1;
                    }
                    if let Some(TargetKind::Entity(tid)) = e.attack_target.target()
                        && protected_ids.contains(&tid)
                    {
                        protected_attacks += 1;
                    }
                    if e.category() == EntityCategory::Infantry
                        && e.mission.effective().known() == Some(MissionType::Capture)
                        && sim
                            .entity_object_type(e, &rules)
                            .is_some_and(|t| t.engineer)
                    {
                        eng_captures += 1;
                    }
                }
                if let Some((mid, mx, my)) = tracked_mcv {
                    match sim.substrate.entities.get(mid) {
                        Some(actor) => {
                            if actor.position.rx() != mx || actor.position.ry() != my {
                                mcv_moved = true;
                            }
                        }
                        None => {
                            if sim.houses[&owner].build_const_order().len() > initial_conyards {
                                mcv_deployed = true;
                            }
                        }
                    }
                }
            }

            if frame % 1500 == 0 || frame == max_frames {
                let sim = scenario.sim();
                let mut blds: BTreeMap<String, usize> = BTreeMap::new();
                let mut units: BTreeMap<String, usize> = BTreeMap::new();
                for e in sim.substrate.entities.values() {
                    if e.owner() == owner && sim.order_actor_admits(e.stable_id()) {
                        let name = sim.interner.resolve(e.type_ref()).to_string();
                        if e.category() == EntityCategory::Structure {
                            *blds.entry(name).or_default() += 1;
                        } else {
                            *units.entry(name).or_default() += 1;
                        }
                    }
                }
                let house = &sim.houses[&owner];
                let credits = production::credits_for_owner(sim, &owner_name);
                let (pout, pdrain) = sim
                    .power_states
                    .get(&owner)
                    .map_or((0, 0), |p| (p.total_output(), p.total_drain()));
                eprintln!(
                    "  [{map_name} F{frame}] $={credits} pwr={pout}/{pdrain} lost={} won={} blds={blds:?} units={units:?} {}",
                    house.has_lost(),
                    house.has_won(),
                    sim.player_rts_debug_summary(owner)
                );
                if house.has_lost() || house.has_won() {
                    break;
                }
            }
        }
        eprintln!(
            "[{map_name}] STATS mcv_id={:?} mcv_moved={mcv_moved} mcv_deployed={mcv_deployed} sells={sells} eng_cap={eng_captures} prot_atk={protected_attacks}",
            tracked_mcv.map(|(id, _, _)| id)
        );
        assert_eq!(sells, 0, "{map_name}: Campaign AI must never auto-sell buildings");
        assert_eq!(eng_captures, 0, "{map_name}: Campaign AI must never auto-dispatch Engineers");
        assert_eq!(protected_attacks, 0, "{map_name}: Campaign AI must never target lose-trigger entities");
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail ALL01UMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_all01() {
        run_retail_campaign_assist_smoke("ALL01UMD.MAP", 9000, Some((8, 0)));
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail ALL02UMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_all02() {
        run_retail_campaign_assist_smoke("ALL02UMD.MAP", 9000, Some((-12, -10)));
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail SOV01UMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_sov01() {
        run_retail_campaign_assist_smoke("SOV01UMD.MAP", 9000, Some((8, 0)));
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail ALL03UMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_all03() {
        run_retail_campaign_assist_smoke("ALL03UMD.MAP", 9000, Some((6, 0)));
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail ALL04DMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_all04() {
        run_retail_campaign_assist_smoke("ALL04DMD.MAP", 9000, Some((6, 0)));
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail SOV02SMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_sov02() {
        run_retail_campaign_assist_smoke("SOV02SMD.MAP", 9000, Some((6, 0)));
    }

    #[test]
    #[ignore = "requires RA2_DIR: retail SOV03UMD Campaign Assist AI smoke test"]
    fn retail_campaign_assist_sov03() {
        run_retail_campaign_assist_smoke("SOV03UMD.MAP", 9000, Some((6, 0)));
    }
}
