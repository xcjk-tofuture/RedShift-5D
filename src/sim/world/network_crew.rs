//! Network skirmish crews ride the existing ordered sender -> House mapping.
//! Only synchronized records change pilots. Viewers and camera state never
//! enter the roster, the cooldown clock, AI decisions or damage scaling.
use super::{FrameEffects, Simulation, player_rts::PlayerRts};
use crate::rules::{overlay_types::OverlayTypeRegistry, ruleset::RuleSet};
use crate::sim::{
    command::CommandEnvelope, intern::InternedId, scenario_bootstrap::NormalizedSkirmishSlot,
};
use crate::skirmish_launch::{CoopOptions, SkirmishLaunchSession};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

const FRAMES_PER_SECOND: u64 = 15;
pub const MAX_FPS_SEATS_PER_HOUSE: usize = 4;

/// Deterministic per-player FPS combat statistics synced across all lockstep peers.
/// - `kills`: enemy human-piloted unit kills ONLY (AI/unpiloted kills do not increment `K`).
/// - `deaths`: times this player's piloted unit died.
/// - `score`: FPS combat points earned while directly piloting units (hits + kills).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FpsPlayerStats {
    pub kills: u32,
    pub deaths: u32,
    pub score: i32,
}

/// One row of the FPS scoreboard (in-game Tab overlay and end-of-match settlement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpsScoreEntry {
    pub source: i8,
    pub owner: InternedId,
    pub role: LocalCrewRole,
    pub kills: u32,
    pub deaths: u32,
    pub score: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCrewRole {
    Rts,
    Fps,
    Standby,
}

/// Read-only snapshot of the local player's House crew for in-match UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrewHouseSummary {
    pub house_index: u8,
    pub owner: InternedId,
    pub local_source: i8,
    pub local_role: LocalCrewRole,
    pub rts_is_ai: bool,
    pub rts_source: Option<i8>,
    pub fps_count: usize,
    pub max_fps: usize,
    pub can_yield_rts: bool,
    pub can_claim_rts: bool,
    pub can_claim_fps: bool,
}

/// Read-only live crew summary for one non-observer human House, used to keep
/// the lobby's mid-join preview room synchronized with in-match role swaps.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LiveCrewHouseReport {
    pub house_index: u8,
    pub leader_source: Option<u8>,
    pub ai_rts: bool,
    pub ai_level: u8,
    pub rts_source: Option<i8>,
    pub fps_sources: Vec<i8>,
    pub standby_sources: Vec<i8>,
}

/// Synchronized edge emitted when one human-piloted FPS unit kills an enemy
/// human-piloted FPS unit (drives center-top broadcast & top-right kill feed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpsHumanKillNotice {
    pub victim_entity_id: u64,
    pub killer_source: i8,
    pub victim_source: i8,
    pub killer_unit_type: Option<InternedId>,
    pub victim_unit_type: Option<InternedId>,
    pub headshot: bool,
    pub killer_total_kills: u32,
}

#[derive(Clone, Hash, serde::Serialize, serde::Deserialize)]
struct Seat {
    owner: InternedId,
    pilot: bool,
    standby: bool,
    ready_at: u64,
    retired: bool,
}

/// Fixed-layout serde helper for `Option<CoopOptions>` because `CoopOptions`
/// carries JSON-only `skip_serializing_if` attributes that break non-self-describing
/// `save_codec` binary serialization.
mod coop_options_opt_serde {
    use super::CoopOptions;
    use crate::skirmish_launch::NETWORK_PLAYER_SLOT_COUNT;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Wire {
        crew_leaders: [u8; NETWORK_PLAYER_SLOT_COUNT],
        ai_levels: [u8; NETWORK_PLAYER_SLOT_COUNT],
        ai_rows: u32,
        operator_rows: u32,
        damage_percent: u16,
        armor_percent: u16,
        rof_percent: u16,
        range_percent: u16,
        switch_seconds: u16,
        death_seconds: u16,
        speed_percent: u16,
        headshot_percent: u16,
    }

    pub(super) fn serialize<S: Serializer>(
        value: &Option<CoopOptions>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .map(|o| Wire {
                crew_leaders: o.crew_leaders,
                ai_levels: o.ai_levels,
                ai_rows: o.ai_rows,
                operator_rows: o.operator_rows,
                damage_percent: o.damage_percent,
                armor_percent: o.armor_percent,
                rof_percent: o.rof_percent,
                range_percent: o.range_percent,
                switch_seconds: o.switch_seconds,
                death_seconds: o.death_seconds,
                speed_percent: o.speed_percent,
                headshot_percent: o.headshot_percent,
            })
            .serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<CoopOptions>, D::Error> {
        Ok(Option::<Wire>::deserialize(d)?.map(|w| CoopOptions {
            crew_leaders: w.crew_leaders,
            ai_levels: w.ai_levels,
            ai_rows: w.ai_rows,
            operator_rows: w.operator_rows,
            damage_percent: w.damage_percent,
            armor_percent: w.armor_percent,
            rof_percent: w.rof_percent,
            range_percent: w.range_percent,
            switch_seconds: w.switch_seconds,
            death_seconds: w.death_seconds,
            speed_percent: w.speed_percent,
            headshot_percent: w.headshot_percent,
        }))
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct NetworkCrew {
    #[serde(with = "coop_options_opt_serde")]
    options: Option<CoopOptions>,
    cooldown_hz: u16,
    seats: BTreeMap<i8, Seat>,
    heroes: BTreeMap<u64, i8>,
    // An ordered cell move temporarily gives steering to the pathfinder.
    // Keep possession, combat bonuses and AI exclusion intact on every peer.
    pub(super) paths: BTreeMap<u64, [i32; 2]>,
    pub(super) operators: BTreeMap<InternedId, PlayerRts>,
    pub(super) orders: Vec<CommandEnvelope>,
    pub(super) planning_for: Option<InternedId>,
    /// Deterministic per-source FPS K/D & Score table, hashed into `crew_checksum`.
    pub(super) fps_stats: BTreeMap<i8, FpsPlayerStats>,
    /// Deduplication guards so a single lethal frame never double-counts K, D, or kill score.
    fps_death_counted: BTreeSet<u64>,
    fps_human_kill_counted: BTreeSet<u64>,
    fps_score_kill_counted: BTreeSet<u64>,
    /// Process-local UI edge set when this client's role changes at frame `F`
    /// (mid-join completion or role swap). Never hashed into deterministic state.
    local_role_changed: bool,
}

impl NetworkCrew {
    pub(super) fn clear_local_role_changed(&mut self) {
        self.local_role_changed = false;
    }

    pub(super) fn has_seat(&self, source: i8) -> bool {
        self.seats.contains_key(&source)
    }
}

impl Simulation {
    /// Map-authored missions bind all admitted participants to the existing
    /// Player House. Reuse the skirmish driver's synchronized crew state.
    pub(crate) fn install_campaign_crew(
        &mut self,
        owner: InternedId,
        pilots: &[bool],
        ai: Option<crate::skirmish_launch::AiDifficulty>,
        options: CoopOptions,
    ) {
        let mut crew = NetworkCrew {
            options: Some(options),
            ..Default::default()
        };
        for (source, &pilot) in pilots.iter().enumerate() {
            crew.seats.insert(
                source as i8,
                Seat { owner, pilot, standby: false, ready_at: 0, retired: false },
            );
        }
        if let Some(level) = ai {
            crew.operators.insert(owner, PlayerRts::network_operator(owner, level));
        }
        self.crew = crew;
    }

    pub(crate) fn install_network_crew(
        &mut self,
        launch: &SkirmishLaunchSession,
        slots: &[NormalizedSkirmishSlot],
    ) {
        let roles = match launch.network_crew() {
            Ok(roles) => roles,
            Err(reason) => {
                log::warn!("Invalid crew assignment: {reason}");
                return;
            }
        };
        let mut crew = NetworkCrew {
            options: Some(launch.options.host_rules.coop),
            ..Default::default()
        };
        for slot in slots.iter().filter(|s| s.is_human && !s.observer) {
            let Some(owner) = self.interner.get(&slot.owner_name) else {
                continue;
            };
            for controller in &slot.controllers {
                let (row, pilot, ai) = roles[controller.human_index];
                crew.seats.insert(
                    controller.source,
                    Seat {
                        owner,
                        pilot,
                        standby: false,
                        ready_at: 0,
                        retired: false,
                    },
                );
                if ai {
                    crew.operators
                        .entry(owner)
                        .or_insert_with(|| PlayerRts::network_operator(owner, launch.crew_difficulty(row)));
                }
            }
        }
        self.crew = crew;
    }

    pub fn network_crew_active(&self) -> bool {
        self.crew.options.is_some()
    }

    pub fn network_hero_settings(&self) -> Option<CoopOptions> {
        self.crew.options
    }

    pub fn network_ai_operator(&self, owner: InternedId) -> bool {
        self.crew.planning_for == Some(owner) || self.crew.operators.contains_key(&owner)
    }

    pub fn network_fps_source(&self, source: i8) -> bool {
        self.crew
            .seats
            .get(&source)
            .is_some_and(|s| s.pilot && !s.standby && !s.retired)
    }

    pub fn network_standby_source(&self, source: i8) -> bool {
        self.crew
            .seats
            .get(&source)
            .is_some_and(|s| s.standby && !s.retired)
    }

    pub fn network_local_fps_source(&self) -> Option<i8> {
        self.local_admitted_command_source()
            .filter(|&src| self.network_fps_source(src))
    }

    pub fn network_local_standby_source(&self) -> Option<i8> {
        self.local_admitted_command_source()
            .filter(|&src| self.network_standby_source(src))
    }

    /// Consume the local UI refresh flag set when a mid-join or role swap
    /// commits for this client at frame `F`.
    pub fn take_local_crew_role_changed(&mut self) -> bool {
        std::mem::take(&mut self.crew.local_role_changed)
    }

    /// Arm this client's local mid-join sender ID before headless journal catchup.
    /// Until its own `JOIN` frame `F` commits, local input stays disabled.
    pub fn set_pending_mid_join_source(&mut self, source: Option<i8>) {
        self.session.set_pending_mid_join_source(source);
    }

    /// Ensure `NetworkCrew` has options and baseline RTS seats for all active
    /// human sources so mid-join and RTS<->AI<->FPS swaps work even in matches
    /// that started with pure RTS seats (both Skirmish and Campaign).
    fn ensure_network_crew_initialized(&mut self) {
        if self.crew.options.is_none() {
            self.crew.options = Some(CoopOptions::default());
        }
        let sources: Vec<(i8, usize)> = self
            .session
            .network_sources(self.houses.order().len())
            .collect();
        for (source, house_index) in sources {
            if self.crew.seats.contains_key(&source) {
                continue;
            }
            let Some(&owner) = self.houses.order().get(house_index) else {
                continue;
            };
            let Some(house) = self.houses.get(&owner) else {
                continue;
            };
            if !house.is_human() || self.session.is_observer_house(owner) {
                continue;
            }
            let retired = house.left_game() || house.is_defeated() || house.has_lost();
            self.crew.seats.insert(
                source,
                Seat {
                    owner,
                    pilot: false,
                    standby: false,
                    ready_at: 0,
                    retired,
                },
            );
        }
    }

    fn active_fps_seat_count(&self, owner: InternedId) -> usize {
        self.crew
            .seats
            .values()
            .filter(|s| s.owner == owner && s.pilot && !s.standby && !s.retired)
            .count()
    }

    fn active_human_rts_source(&self, owner: InternedId) -> Option<i8> {
        self.crew.seats.iter().find_map(|(&src, s)| {
            (s.owner == owner && !s.pilot && !s.standby && !s.retired).then_some(src)
        })
    }

    /// Deterministic frame-`F` mid-match admission (`JOIN(source, house, UnitsOnly)`).
    /// Binds `source` to an existing House with `UnitsOnly` authority; never creates
    /// a House, never spawns starting units, and never grants `FullControl`.
    pub(crate) fn apply_mid_join(&mut self, source: i8, target_house: u8, role: u8) -> bool {
        use crate::sim::command::{MID_JOIN_HOUSE_BY_SOURCE_FLAG, MID_JOIN_ROLE_UNITS_ONLY};
        if !self.session.execution_topology().is_lockstep()
            || role != MID_JOIN_ROLE_UNITS_ONLY
            || source < 0
        {
            return false;
        }
        let resolved_house = if target_house & MID_JOIN_HOUSE_BY_SOURCE_FLAG != 0 {
            let leader_source = (target_house & !MID_JOIN_HOUSE_BY_SOURCE_FLAG) as i8;
            let Some(house_idx) = self.session.network_source_house(leader_source) else {
                return false;
            };
            let Ok(house_u8) = u8::try_from(house_idx) else {
                return false;
            };
            house_u8
        } else {
            target_house
        };
        let Some(&owner) = self.houses.order().get(usize::from(resolved_house)) else {
            return false;
        };
        if self.session.is_observer_house(owner) || !self.crew_alive(owner) {
            return false;
        }
        // Reject duplicate admission of an already-bound source.
        if self.session.dynamic_house_sources().contains_key(&source)
            || self.crew.seats.contains_key(&source)
            || self
                .session
                .network_source_house(source)
                .is_some_and(|idx| idx < self.houses.order().len())
        {
            return false;
        }
        self.ensure_network_crew_initialized();
        if self.active_fps_seat_count(owner) >= MAX_FPS_SEATS_PER_HOUSE {
            return false;
        }
        if self
            .session
            .admit_mid_join_source(&self.houses, source, resolved_house)
            .is_err()
        {
            return false;
        }
        self.crew.seats.insert(
            source,
            Seat {
                owner,
                pilot: true,
                standby: false,
                ready_at: 0,
                retired: false,
            },
        );
        if self.session.complete_local_mid_join(source, owner) {
            self.crew.local_role_changed = true;
        }
        self.pending_mid_join_notices.push(source);
        true
    }

    /// Deterministic frame-`F` in-match role swap (`YieldRtsToAi`, `ClaimAiRts`, `ClaimFps`).
    /// Runs before all other commands of frame `F`. Simultaneous requests are resolved
    /// strictly by ordered-stream arrival order: first wins, second fails the same gate.
    pub(crate) fn apply_crew_role_swap(
        &mut self,
        source: i8,
        target_house: u8,
        action: crate::sim::command::CrewRoleSwapAction,
    ) -> bool {
        use crate::sim::command::CrewRoleSwapAction;
        use crate::sim::control_authority::ControlScope;
        if !self.session.execution_topology().is_lockstep() || source < 0 {
            return false;
        }
        let Some(&owner) = self.houses.order().get(usize::from(target_house)) else {
            return false;
        };
        if self.session.is_observer_house(owner) || !self.crew_alive(owner) {
            return false;
        }
        if self.command_sender_owner(source) != Some(owner) {
            return false;
        }
        self.ensure_network_crew_initialized();
        let Some(seat) = self.crew.seats.get(&source).cloned() else {
            return false;
        };
        if seat.retired || seat.owner != owner {
            return false;
        }
        let applied = match action {
            CrewRoleSwapAction::YieldRtsToAi => {
                if seat.pilot || seat.standby {
                    return false;
                }
                let fps_open = self.active_fps_seat_count(owner) < MAX_FPS_SEATS_PER_HOUSE;
                self.crew.operators.entry(owner).or_insert_with(|| {
                    PlayerRts::network_operator(owner, crate::skirmish_launch::AiDifficulty::Hard)
                });
                let seat_mut = self.crew.seats.get_mut(&source).expect("checked seat");
                if fps_open {
                    seat_mut.pilot = true;
                    seat_mut.standby = false;
                    self.session
                        .set_source_primary_scope(source, Some(ControlScope::UnitsOnly));
                } else {
                    seat_mut.pilot = false;
                    seat_mut.standby = true;
                    self.session
                        .set_source_primary_scope(source, Some(ControlScope::None));
                }
                true
            }
            CrewRoleSwapAction::ClaimAiRts => {
                if !seat.pilot && !seat.standby {
                    return false;
                }
                if !self.crew.operators.contains_key(&owner)
                    || self.active_human_rts_source(owner).is_some()
                {
                    return false;
                }
                // Release any FPS hero cleanly without death cooldown.
                self.release_pilot(source, false);
                // AI stops issuing AND executing orders from frame F onward.
                self.crew.operators.remove(&owner);
                self.crew.orders.retain(|c| c.owner != owner);
                let seat_mut = self.crew.seats.get_mut(&source).expect("checked seat");
                seat_mut.pilot = false;
                seat_mut.standby = false;
                self.session.set_source_primary_scope(source, None);
                true
            }
            CrewRoleSwapAction::ClaimFps => {
                if !seat.standby || self.active_fps_seat_count(owner) >= MAX_FPS_SEATS_PER_HOUSE {
                    return false;
                }
                let seat_mut = self.crew.seats.get_mut(&source).expect("checked seat");
                seat_mut.pilot = true;
                seat_mut.standby = false;
                self.session
                    .set_source_primary_scope(source, Some(ControlScope::UnitsOnly));
                true
            }
        };
        if applied && self.local_admitted_command_source() == Some(source) {
            self.crew.local_role_changed = true;
        }
        applied
    }

    /// Live crew layout across every non-observer human House for lobby sync.
    pub fn live_crew_houses_report(&self) -> Vec<LiveCrewHouseReport> {
        if !self.session.execution_topology().is_lockstep() {
            return Vec::new();
        }
        let house_count = self.houses.order().len();
        let mut by_house: BTreeMap<usize, (InternedId, Option<u8>, Vec<i8>)> = BTreeMap::new();
        for (source, house_index) in self.session.network_sources(house_count) {
            let Some(&owner) = self.houses.order().get(house_index) else {
                continue;
            };
            if self.session.is_observer_house(owner) {
                continue;
            }
            let entry = by_house
                .entry(house_index)
                .or_insert_with(|| (owner, None, Vec::new()));
            if (0..30).contains(&source) {
                let s_u8 = source as u8;
                entry.1 = Some(entry.1.map_or(s_u8, |cur| cur.min(s_u8)));
            }
            entry.2.push(source);
        }
        let mut out = Vec::with_capacity(by_house.len());
        for (house_index, (owner, leader_source, mut sources)) in by_house {
            let Ok(house_u8) = u8::try_from(house_index) else {
                continue;
            };
            sources.sort_unstable();
            sources.dedup();
            let ai_rts = self.crew.operators.contains_key(&owner);
            let ai_level = self
                .crew
                .operators
                .get(&owner)
                .map_or(0, |op| op.difficulty().as_i32() as u8);
            let house_has_seats = self.crew.seats.values().any(|s| s.owner == owner);
            let (rts_source, fps_sources, standby_sources) = if house_has_seats {
                let mut fps = Vec::new();
                let mut standby = Vec::new();
                for (&src, seat) in &self.crew.seats {
                    if seat.owner != owner || seat.retired {
                        continue;
                    }
                    if seat.standby {
                        standby.push(src);
                    } else if seat.pilot {
                        fps.push(src);
                    }
                }
                fps.sort_unstable();
                standby.sort_unstable();
                (self.active_human_rts_source(owner), fps, standby)
            } else {
                let active_house = self
                    .houses
                    .get(&owner)
                    .is_some_and(|h| !h.left_game() && !h.is_defeated() && !h.has_lost());
                let rts = active_house
                    .then(|| sources.iter().copied().find(|&s| (0..30).contains(&s)))
                    .flatten();
                (rts, Vec::new(), Vec::new())
            };
            out.push(LiveCrewHouseReport {
                house_index: house_u8,
                leader_source,
                ai_rts,
                ai_level,
                rts_source,
                fps_sources,
                standby_sources,
            });
        }
        out
    }

    /// Read-only crew state for the local player's House (for in-match swap UI).
    pub fn local_crew_role_summary(&self) -> Option<CrewHouseSummary> {
        if !self.session.execution_topology().is_lockstep()
            || self.session.watcher()
            || self.session.pending_mid_join_source().is_some()
        {
            return None;
        }
        let local_source = self.local_admitted_command_source()?;
        let house_index = self.session.network_source_house(local_source)?;
        let owner = *self.houses.order().get(house_index)?;
        if self.session.is_observer_house(owner) || !self.crew_alive(owner) {
            return None;
        }
        let (local_role, rts_is_ai, rts_source, fps_count) =
            if let Some(seat) = self.crew.seats.get(&local_source) {
                if seat.retired {
                    return None;
                }
                let role = if seat.standby {
                    LocalCrewRole::Standby
                } else if seat.pilot {
                    LocalCrewRole::Fps
                } else {
                    LocalCrewRole::Rts
                };
                (
                    role,
                    self.crew.operators.contains_key(&owner),
                    self.active_human_rts_source(owner),
                    self.active_fps_seat_count(owner),
                )
            } else {
                // Pure RTS match before any swap/mid-join: local player is RTS.
                (LocalCrewRole::Rts, false, Some(local_source), 0)
            };
        let can_yield_rts = local_role == LocalCrewRole::Rts;
        let can_claim_rts = local_role != LocalCrewRole::Rts && rts_is_ai && rts_source.is_none();
        let can_claim_fps =
            local_role == LocalCrewRole::Standby && fps_count < MAX_FPS_SEATS_PER_HOUSE;
        Some(CrewHouseSummary {
            house_index: u8::try_from(house_index).ok()?,
            owner,
            local_source,
            local_role,
            rts_is_ai,
            rts_source,
            fps_count,
            max_fps: MAX_FPS_SEATS_PER_HOUSE,
            can_yield_rts,
            can_claim_rts,
            can_claim_fps,
        })
    }

    /// Encode a synchronized in-match role swap record for the local player.
    pub fn encode_crew_role_swap_record(
        &self,
        action: crate::sim::command::CrewRoleSwapAction,
    ) -> Option<crate::sim::command::CommandRecord> {
        let summary = self.local_crew_role_summary()?;
        let allowed = match action {
            crate::sim::command::CrewRoleSwapAction::YieldRtsToAi => summary.can_yield_rts,
            crate::sim::command::CrewRoleSwapAction::ClaimAiRts => summary.can_claim_rts,
            crate::sim::command::CrewRoleSwapAction::ClaimFps => summary.can_claim_fps,
        };
        if !allowed {
            return None;
        }
        crate::sim::command::CrewRoleSwapRecord {
            house_id: summary.local_source,
            frame: self.session.binary_frame() as i32,
            target_house: summary.house_index,
            action,
        }
        .encode()
        .ok()
    }

    pub fn network_pilot_actor(&self, source: i8) -> Option<u64> {
        self.fps_possessed_peers
            .get(&source)
            .copied()
            .filter(|id| self.crew.heroes.get(id) == Some(&source))
    }

    pub(super) fn crew_clock_hz(&self) -> u16 {
        self.session.network_command_timing().map(|t| t.frames_per_second())
            .filter(|&rate| rate > 0).unwrap_or(FRAMES_PER_SECOND as u16)
    }

    pub fn network_cooldown_seconds(&self, source: i8) -> u32 {
        self.network_pilot_cooldown(source).div_ceil(u32::from(self.crew_clock_hz()))
    }

    pub fn network_pilot_cooldown(&self, source: i8) -> u32 {
        self.crew.seats.get(&source).map_or(0, |seat| {
            seat.ready_at.saturating_sub(self.session.tick()) as u32
        })
    }

    pub fn network_tactical_move(&self, id: u64) -> bool {
        self.crew.paths.contains_key(&id)
    }

    /// Only direct input owns weapons in 3D. A retained F3 claim keeps
    /// its bonuses and AI exclusion while native missions steer and fire.
    #[inline]
    pub(crate) fn fps_owns_steering(&self, id: u64) -> bool {
        self.directly_piloted(id) && !self.network_tactical_move(id)
    }

    /// Scale only a positive maximum. Native minimum range, obstruction,
    /// projectile arc and special range sentinels still belong to InRange.
    pub(crate) fn pilot_tactical_range(&self, id: u64, base: i32) -> i32 {
        if base <= 0 || !self.network_tactical_move(id) { return base; }
        let percent = self.network_hero_settings().map_or(100, |opts| opts.range_percent);
        ((i64::from(base) * i64::from(percent) + 50) / 100).min(i64::from(i32::MAX)) as i32
    }

    pub(crate) fn pilot_tactical_rearm(&self, id: u64, frames: i32) -> i32 {
        if frames > 0 && self.network_tactical_move(id) {
            ((frames as f32 / self.fps_rof_mult()).round() as i32).max(1)
        } else {
            frames
        }
    }

    pub fn is_network_hero(&self, id: u64) -> bool {
        self.crew.heroes.contains_key(&id)
    }

    #[inline]
    pub(crate) fn directly_piloted(&self, id: u64) -> bool {
        self.fps_controlled_entity == Some(id) || self.is_network_hero(id)
    }

    fn crew_alive(&self, owner: InternedId) -> bool {
        self.houses
            .get(&owner)
            .is_some_and(|h| !h.is_defeated() && !h.has_lost() && !h.is_to_die())
    }

    fn release_pilot(&mut self, source: i8, died: bool) {
        let Some(old) = self.network_pilot_actor(source) else {
            return;
        };
        if died
            && self
                .substrate
                .entities
                .get(old)
                .is_none_or(|e| !e.is_live_on_map() || e.death.is_dying())
            && self.crew.fps_death_counted.insert(old)
        {
            let entry = self.crew.fps_stats.entry(source).or_default();
            entry.deaths = entry.deaths.saturating_add(1);
        }
        self.retire_network_driver(source);
        self.crew.heroes.remove(&old);
        self.record_fps_possess(source, None);
        let hz = u64::from(self.crew_clock_hz());
        if died && let Some(seat) = self.crew.seats.get_mut(&source) {
            let seconds = self.crew.options.unwrap_or_default().death_seconds;
            seat.ready_at = self
                .session
                .tick()
                .saturating_add(u64::from(seconds) * hz);
        }
    }

    /// Which human source currently pilots `entity_id` (network crew hero, peer
    /// possession, or offline direct control).
    pub(crate) fn fps_possessor_of(&self, entity_id: u64) -> Option<i8> {
        if let Some(&source) = self.crew.heroes.get(&entity_id) {
            return Some(source);
        }
        if let Some((&source, _)) = self
            .fps_possessed_peers
            .iter()
            .find(|&(_, &id)| id == entity_id)
        {
            return Some(source);
        }
        if !self.session.execution_topology().is_lockstep()
            && self.fps_controlled_entity == Some(entity_id)
        {
            return Some(0);
        }
        None
    }

    fn push_fps_human_kill_notice(
        &mut self,
        victim_entity_id: u64,
        killer_id: u64,
        killer_source: i8,
        victim_source: i8,
        headshot: bool,
        killer_total_kills: u32,
    ) {
        let killer_unit_type = self
            .substrate
            .entities
            .get(killer_id)
            .map(|e| e.type_ref());
        let victim_unit_type = self
            .substrate
            .entities
            .get(victim_entity_id)
            .map(|e| e.type_ref());
        self.pending_fps_human_kill_notices.push(FpsHumanKillNotice {
            victim_entity_id,
            killer_source,
            victim_source,
            killer_unit_type,
            victim_unit_type,
            headshot,
            killer_total_kills,
        });
    }

    /// Deterministic FPS kill/death/score bookkeeping on terminal entity death.
    /// - `D` increments whenever a human-piloted unit dies.
    /// - `K` increments ONLY when a human-piloted unit kills an enemy human-piloted unit.
    pub(crate) fn record_fps_terminal_kill(
        &mut self,
        victim_id: u64,
        source: crate::sim::combat::KillSource,
        victim_cost: i32,
    ) {
        let victim_source = self.fps_possessor_of(victim_id);
        if let Some(vs) = victim_source
            && self.crew.fps_death_counted.insert(victim_id)
        {
            let entry = self.crew.fps_stats.entry(vs).or_default();
            entry.deaths = entry.deaths.saturating_add(1);
        }
        let killer_id = match source {
            crate::sim::combat::KillSource::Techno(Some(id)) => id,
            _ => return,
        };
        let Some(ks) = self.fps_possessor_of(killer_id) else {
            return;
        };
        let killer_owner = self
            .command_sender_owner(ks)
            .or_else(|| self.substrate.entities.get(killer_id).map(|e| e.owner()));
        let victim_owner = self.substrate.entities.get(victim_id).map(|e| e.owner());
        let allied = killer_owner.zip(victim_owner).is_some_and(|(k, v)| {
            crate::sim::combat::combat_weapon::is_ally_by_object(
                Some(&self.house_alliances),
                &self.interner,
                k,
                v,
            )
        });
        if allied {
            return;
        }
        if let Some(vs) = victim_source
            && vs != ks
            && self.crew.fps_human_kill_counted.insert(victim_id)
        {
            let total_kills = {
                let entry = self.crew.fps_stats.entry(ks).or_default();
                entry.kills = entry.kills.saturating_add(1);
                entry.kills
            };
            self.push_fps_human_kill_notice(victim_id, killer_id, ks, vs, false, total_kills);
        }
        if self.crew.fps_score_kill_counted.insert(victim_id) {
            let pts = if victim_cost > 0 {
                (victim_cost / 10).max(1)
            } else {
                10
            };
            let entry = self.crew.fps_stats.entry(ks).or_default();
            entry.score = entry.score.saturating_add(pts);
        }
    }

    /// Tally deterministic per-source FPS hit/kill score and human-vs-human kills
    /// from newly emitted `FpsImpactEvent`s in the current simulation tick.
    pub(crate) fn tally_fps_impact_stats(&mut self, start_index: usize) {
        if start_index >= self.fps_impact_events.len() {
            return;
        }
        let events: Vec<_> = self.fps_impact_events[start_index..].to_vec();
        for ev in events {
            if !ev.hit_enemy {
                continue;
            }
            let Some(ks) = ev.shooter_id.and_then(|id| self.fps_possessor_of(id)) else {
                continue;
            };
            if ev.killed {
                let score_new = ev
                    .target_id
                    .is_none_or(|tid| self.crew.fps_score_kill_counted.insert(tid));
                if score_new {
                    let pts = if ev.target_value > 0 {
                        (ev.target_value / 10).max(1)
                    } else {
                        10
                    };
                    let entry = self.crew.fps_stats.entry(ks).or_default();
                    entry.score = entry.score.saturating_add(pts);
                }
                if let Some(tid) = ev.target_id
                    && let Some(vs) = self.fps_possessor_of(tid)
                    && vs != ks
                {
                    if self.crew.fps_human_kill_counted.insert(tid) {
                        let total_kills = {
                            let entry = self.crew.fps_stats.entry(ks).or_default();
                            entry.kills = entry.kills.saturating_add(1);
                            entry.kills
                        };
                        self.push_fps_human_kill_notice(
                            tid,
                            ev.shooter_id.unwrap_or(0),
                            ks,
                            vs,
                            ev.headshot_kill,
                            total_kills,
                        );
                    } else if ev.headshot_kill
                        && let Some(notice) = self
                            .pending_fps_human_kill_notices
                            .iter_mut()
                            .find(|n| n.victim_entity_id == tid)
                    {
                        notice.headshot = true;
                    }
                }
            } else if ev.damage_dealt > 0 {
                let hit_pts = ((ev.damage_dealt + 24) / 25).clamp(1, 10);
                let entry = self.crew.fps_stats.entry(ks).or_default();
                entry.score = entry.score.saturating_add(hit_pts);
            }
        }
    }

    /// Deterministic FPS scoreboard rows sorted by FPS score DESC, human kills DESC,
    /// deaths ASC, then source index ASC.
    pub fn fps_scoreboard_entries(&self) -> Vec<FpsScoreEntry> {
        let mut by_source: BTreeMap<i8, (InternedId, LocalCrewRole)> = BTreeMap::new();
        for (&source, seat) in &self.crew.seats {
            if self.session.is_observer_house(seat.owner) {
                continue;
            }
            let role = if seat.standby {
                LocalCrewRole::Standby
            } else if seat.pilot {
                LocalCrewRole::Fps
            } else {
                LocalCrewRole::Rts
            };
            by_source.insert(source, (seat.owner, role));
        }
        if self.session.execution_topology().is_lockstep() {
            for (source, _) in self.session.network_sources(self.houses.order().len()) {
                if by_source.contains_key(&source) {
                    continue;
                }
                let Some(owner) = self.command_sender_owner(source) else {
                    continue;
                };
                if self.session.is_observer_house(owner) {
                    continue;
                }
                by_source.insert(source, (owner, LocalCrewRole::Rts));
            }
        } else if let Some(owner) = self.session.current_house()
            && !self.session.is_observer_house(owner)
        {
            by_source.entry(0).or_insert((owner, LocalCrewRole::Rts));
        }
        for &source in self.crew.fps_stats.keys() {
            if by_source.contains_key(&source) {
                continue;
            }
            if let Some(owner) = self.command_sender_owner(source).or_else(|| self.session.current_house())
                && !self.session.is_observer_house(owner)
            {
                by_source.insert(source, (owner, LocalCrewRole::Fps));
            }
        }
        let mut out: Vec<FpsScoreEntry> = by_source
            .into_iter()
            .map(|(source, (owner, role))| {
                let st = self.crew.fps_stats.get(&source).copied().unwrap_or_default();
                FpsScoreEntry {
                    source,
                    owner,
                    role,
                    kills: st.kills,
                    deaths: st.deaths,
                    score: st.score,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.kills.cmp(&a.kills))
                .then_with(|| a.deaths.cmp(&b.deaths))
                .then_with(|| a.source.cmp(&b.source))
        });
        out
    }

    /// Deterministic FPS stats for the local player (0 in offline, local command source online).
    pub fn local_fps_stats(&self) -> FpsPlayerStats {
        let source = if self.session.execution_topology().is_lockstep() {
            self.local_admitted_command_source().unwrap_or(0)
        } else {
            0
        };
        self.crew.fps_stats.get(&source).copied().unwrap_or_default()
    }

    /// A conversion is not a kill. A yard goes back to RTS; a Slave Miner
    /// and its refinery remain the same pilot's unit through both conversions.
    /// Only the successful placement owner knows the exact successor id.
    pub(super) fn handoff_deployed_actor(&mut self, old: u64, new: u64, rules: &RuleSet) {
        if !self.directly_piloted(old) {
            return;
        }
        let retained = self.substrate.entities.get(old).zip(self.substrate.entities.get(new))
            .is_some_and(|(source, destination)| {
                source.owner() == destination.owner() && destination.is_live_on_map()
                    && [source, destination].iter().any(|e| {
                        self.object_type(e.type_ref(), rules).is_some_and(|ty|
                            super::fps_specials_a::fps_is_deployed_miner_building(ty, rules))
                    })
            });
        if let Some(&source) = self.crew.heroes.get(&old) {
            self.retire_network_driver(source);
            self.crew.heroes.remove(&old);
            if retained {
                self.crew.heroes.insert(new, source);
            }
            self.record_fps_possess(source, retained.then_some(new));
        } else if self.fps_controlled_entity == Some(old) {
            self.set_fps_controlled_entity(retained.then_some(new));
        }
    }

    pub(super) fn retire_crew_source(&mut self, source: i8) {
        self.release_pilot(source, false);
        let Some(seat) = self.crew.seats.get_mut(&source) else {
            return;
        };
        seat.retired = true;
        let owner = seat.owner;
        // A surviving squad must still have exactly one operator after its
        // commander disconnects. The last departure follows normal defeat.
        if !self
            .crew
            .seats
            .values()
            .any(|s| s.owner == owner && !s.retired)
        {
            self.crew.operators.remove(&owner);
            self.crew.orders.retain(|c| c.owner != owner);
        } else if !self
            .crew
            .seats
            .values()
            .any(|s| s.owner == owner && !s.pilot && !s.standby && !s.retired)
        {
            self.crew
                .operators
                .entry(owner)
                .or_insert_with(|| PlayerRts::network_operator(owner, crate::skirmish_launch::AiDifficulty::Hard));
        }
    }

    pub(super) fn prune_network_possessions(&mut self) {
        // Rebase only on shared timing transitions, never on local render FPS.
        let hz = self.crew_clock_hz();
        let old = self.crew.cooldown_hz;
        if old != hz {
            let now = self.session.tick();
            if old != 0 {
                for seat in self.crew.seats.values_mut().filter(|s| s.ready_at > now) {
                    let ticks = (seat.ready_at - now).saturating_mul(u64::from(hz));
                    seat.ready_at = now.saturating_add(ticks.div_ceil(u64::from(old)));
                }
            }
            self.crew.cooldown_hz = hz;
        }
        // Defer removal until after the ordered iteration. Death or capture
        // in the same frame as a release must not bypass the penalty.
        let mut expired = Vec::new();
        for (&id, &source) in &self.crew.heroes {
            let owner = self.crew.seats[&source].owner;
            if !self.crew_alive(owner)
                || !self.substrate.entities.get(id).is_some_and(|e| {
                    e.owner() == owner && e.is_live_on_map() && !e.death.is_dying()
                })
            {
                expired.push(source);
            }
        }
        for source in expired {
            self.release_pilot(source, true);
        }
    }

    /// Shared by the ghost preview and the authoritative claim. A cooldown
    /// delays the claim, but a pilot can still inspect a potential next unit.
    pub fn network_pilot_candidate(&self, source: i8, id: u64) -> bool {
        self.network_pilot_candidate_with_rules(source, id, None)
    }

    pub fn network_pilot_candidate_with_rules(
        &self,
        source: i8,
        id: u64,
        rules: Option<&RuleSet>,
    ) -> bool {
        let Some(seat) = self.crew.seats.get(&source) else { return false };
        seat.pilot && !seat.retired && !self.is_network_hero(id)
            && self.substrate.entities.get(id).is_some_and(|unit| {
                let category_ok = if unit.category() == crate::map::entities::EntityCategory::Structure {
                    !unit.in_construction_bstate()
                        && rules.is_some_and(|r| {
                            self.object_type(unit.type_ref(), r)
                                .is_some_and(|o| super::fps_specials_a::fps_is_defense_structure(o, r))
                        })
                } else {
                    true
                };
                unit.owner() == seat.owner
                    && category_ok
                    && unit.is_live_on_map()
                    && !unit.death.is_dying()
                    && unit.seldom.spawn_owner_id.owner().is_none()
                    && !unit.lift.swap_active()
            })
    }

    pub(super) fn apply_network_possession(
        &mut self,
        source: i8,
        owner: InternedId,
        entity_id: Option<u64>,
    ) -> bool {
        self.apply_network_possession_with_rules(source, owner, entity_id, None)
    }

    pub(super) fn apply_network_possession_with_rules(
        &mut self,
        source: i8,
        owner: InternedId,
        entity_id: Option<u64>,
        rules: Option<&RuleSet>,
    ) -> bool {
        self.prune_network_possessions();
        if !self
            .crew
            .seats
            .get(&source)
            .is_some_and(|s| s.pilot && !s.retired && s.owner == owner)
            || !self.crew_alive(owner)
        {
            return false;
        }
        let current = self.network_pilot_actor(source);
        if current == entity_id {
            return true;
        }
        let Some(id) = entity_id else {
            // A release is always allowed. It never shortens an outstanding timer.
            self.release_pilot(source, false);
            return true;
        };
        if self.network_pilot_cooldown(source) > 0
            || !self.network_pilot_candidate_with_rules(source, id, rules)
        {
            return false;
        }
        if let Some(previous) = current {
            self.retire_network_driver(source);
            self.crew.heroes.remove(&previous);
        }
        self.crew.heroes.insert(id, source);
        self.record_fps_possess(source, Some(id));
        let cd = self.crew.options.unwrap_or_default().switch_seconds;
        let hz = u64::from(self.crew_clock_hz());
        if let Some(seat) = self.crew.seats.get_mut(&source) {
            seat.ready_at = self
                .session
                .tick()
                .saturating_add(u64::from(cd) * hz);
        }
        true
    }

    /// Apply damage modifiers once at the receiver, including a pilot's
    /// spawned projectiles. Room options always win over personal preferences.
    pub(crate) fn pilot_damage(&self, attacker: u64, target: u64, damage: i32) -> i32 {
        let (power, reduction) = if let Some(opts) = self.crew.options {
            if self.crew.heroes.is_empty() {
                return damage;
            }
            (opts.damage_percent, opts.armor_percent)
        } else {
            let opts = self.pilot_drive_options();
            (opts.damage_percent, opts.reduction_percent)
        };
        if damage <= 0 || (power == 100 && reduction == 0) {
            return damage;
        }
        let controlled = |id| {
            if self.network_crew_active() {
                self.is_network_hero(id)
            } else {
                self.fps_controlled_entity == Some(id)
            }
        };
        let heroic_source = controlled(attacker)
            || self
                .substrate
                .entities
                .get(attacker)
                .and_then(|e| e.seldom.spawn_owner_id.owner())
                .is_some_and(controlled);
        let offense = if heroic_source { i64::from(power) } else { 100 };
        let remaining = if controlled(target) { 100 - i64::from(reduction) } else { 100 };
        ((i64::from(damage) * offense * remaining + 5000) / 10000).clamp(1, i64::from(i32::MAX))
            as i32
    }

    // Deterministic AI runs on all peers. Its orders must never be copied to
    // the local player's outbound network queue or attributed to a pilot.
    pub(super) fn execute_crew_orders(
        &mut self,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        let mut orders = std::mem::take(&mut self.crew.orders);
        for cmd in orders.drain(..) {
            use crate::sim::command::Command;
            let actor = match cmd.payload {
                Command::Stop { entity_id } | Command::DeployMcv { entity_id } => Some(entity_id),
                _ => cmd.payload.megamission_actor(),
            };
            if !self.crew_alive(cmd.owner)
                || !self.network_ai_operator(cmd.owner)
                || actor.is_some_and(|id| self.is_network_hero(id)
                        || self.crew.operators.get(&cmd.owner).is_some_and(|ai| ai.walking_for_player(id)))
            {
                continue;
            }
            let name = self.interner.resolve(cmd.owner).to_owned();
            self.apply_command_with_overlays(None, &name, &cmd.payload, rules, registry, effects);
        }
        self.crew.orders = orders;
    }

    pub(crate) fn crew_checksum(&self) -> Option<u64> {
        let active = self.crew.seats.values().any(|s| s.pilot || s.standby)
            || !self.crew.operators.is_empty()
            || self.session.has_dynamic_house_sources()
            || self.session.control_authority().has_primary_scope_overrides();
        if !active {
            return None;
        }
        let mut h = crate::util::state_hasher::StateHasher::new();
        self.hash_network_crew(&mut h);
        Some(h.finish())
    }

    pub(super) fn hash_network_crew(&self, h: &mut impl Hasher) {
        let Some(opts) = self.crew.options else {
            return;
        };
        // Hash resolved ownership, dynamic seat table and control authority
        // rather than local-first lobby vector indices.
        opts.damage_percent.hash(h);
        opts.armor_percent.hash(h);
        opts.rof_percent.hash(h);
        opts.range_percent.hash(h);
        opts.switch_seconds.hash(h);
        opts.death_seconds.hash(h);
        opts.speed_percent.hash(h);
        opts.headshot_percent.hash(h);
        self.crew.cooldown_hz.hash(h);
        self.crew.seats.hash(h);
        self.crew.heroes.hash(h);
        self.crew.paths.hash(h);
        self.crew.fps_stats.hash(h);
        self.session.dynamic_house_sources().hash(h);
        self.session.control_authority().hash_authority(h);
        for (owner, driver) in &self.crew.operators {
            owner.hash(h);
            driver.hash_network_operator(h);
        }
        if !self.crew.orders.is_empty() {
            if let Ok(bytes) = crate::util::save_codec::serialize(&self.crew.orders) {
                bytes.hash(h);
            }
        }
        self.network_inputs_hash().hash(h);
    }
}

#[cfg(all(test, tests_sim_world_c_o))]
mod tests {
    use super::*;
    use crate::sim::house_state::HouseState;

    #[test]
    fn network_fixed_gun_aligns_before_a_shot_without_firing_or_moving() {
        use crate::sim::command::FpsInput;
        let (mut world,rules,registry)=crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[VehicleTypes]\n0=TNKD\n[TNKD]\nStrength=300\nSpeed=5\nROT=6\nTurret=no\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n");
        let owner=world.interner.intern("Americans");
        world.houses.register(HouseState::new(owner,0,None,true,0,10));
        world.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
        world.crew.options=Some(CoopOptions::default());
        world.crew.seats.insert(0,Seat{owner,pilot:true,standby:false,ready_at:0,retired:false});
        let actor=world.spawn_object("TNKD",owner,15,15,0,&rules).unwrap();
        assert!(world.apply_network_possession(0,owner,Some(actor)));
        world.substrate.entities.get_mut(actor).unwrap().body_facing.snap(0,0);
        let heading=|sim:&Simulation|sim.entities().get(actor).unwrap().body_facing.current(sim.session.binary_frame());
        let mut other=world.clone();
        for sim in [&mut world,&mut other] {
            let aim=FpsInput::AimMove{x:0.,z:0.,facing:0x8000};
            let record=aim.encode(0,10,actor).unwrap();
            let (_,input)=FpsInput::decode(&record).unwrap();
            assert!(sim.apply_network_input(0,actor,input,&rules,Some(&registry),&mut FrameEffects::empty()));
            for _ in 0..32 {sim.step_network_drivers(&rules,Some(&registry),&mut FrameEffects::empty());}
            assert_eq!(heading(sim),0x8000);
            assert!(sim.fps_bullets.is_empty());
            assert_eq!(sim.entities().get(actor).unwrap().position.rx(),15);
            let look=FpsInput::Move{x:0.,z:0.,facing:0x4000};
            assert!(sim.apply_network_input(0,actor,look,&rules,Some(&registry),&mut FrameEffects::empty()));
            sim.step_network_drivers(&rules,Some(&registry),&mut FrameEffects::empty());
            assert_eq!(heading(sim),0x8000);
            // W updates the simulated heading through ordinary Move on each
            // peer, even without a trigger or a second input record.
            let forward = FpsInput::Move { x: 1., z: 0., facing: 0x4000 };
            assert!(sim.apply_network_input(0, actor, forward, &rules, Some(&registry), &mut FrameEffects::empty()));
            sim.step_network_drivers(&rules, Some(&registry), &mut FrameEffects::empty());
            assert!((0x4000..0x8000).contains(&heading(sim)));
            for _ in 0..24 {
                sim.step_network_drivers(&rules, Some(&registry), &mut FrameEffects::empty());
            }
            assert_eq!(heading(sim), 0x4000);
            assert!(sim.fps_bullets.is_empty());
        }
        assert_eq!(world.state_hash(),other.state_hash());
    }

    #[test]
    fn network_pilots_strafe_in_the_view_frame_regardless_of_local_steering() {
        use crate::sim::command::FpsInput;
        let (mut host, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=300\nSpeed=5\nROT=6\nTurret=yes\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n");
        let owner = host.interner.intern("Americans");
        host.houses.register(HouseState::new(owner, 0, None, true, 0, 10));
        host.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
        host.install_campaign_crew(owner, &[true], None, CoopOptions::default());
        let tank = host.spawn_object("MTNK", owner, 15, 15, 0, &rules).unwrap();
        assert!(host.apply_network_possession(0, owner, Some(tank)));
        host.substrate.entities.get_mut(tank).unwrap().body_facing.snap(0, 0);
        let xy = |s: &Simulation| crate::sim::movement::ground_pose::position_world_xy(
            &s.entities().get(tank).unwrap().position);
        let start = xy(&host);
        let mut peer = host.clone();
        peer.set_fps_drive_options(500, 300, 90, 400, 1);
        for s in [&mut host, &mut peer] {
            let input = FpsInput::Move { x: 1., z: 0., facing: 0 };
            assert!(s.apply_network_input(0, tank, input, &rules, Some(&registry), &mut FrameEffects::empty()));
            s.step_network_drivers(&rules, Some(&registry), &mut FrameEffects::empty());
            assert!(xy(s)[0] > start[0] && xy(s)[1] == start[1]);
        }
        assert_eq!(xy(&host), xy(&peer));
        assert_eq!(host.state_hash(), peer.state_hash());
    }

    #[test]
    fn remote_engineer_uses_pilot_grant_not_the_local_rts_house() {
        use crate::sim::command::FpsInput;
        let (mut world, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[BuildingTypes]\n1=NACNST\n[NACNST]\nStrength=1000\nRepairable=yes\n",
        );
        let owner = world.interner.intern("Americans");
        let local = world.interner.intern("Russians");
        world.houses.register(HouseState::new(owner, 0, None, false, 0, 10));
        world.houses.register(HouseState::new(local, 1, None, true, 0, 20));
        world.session.set_current_house_for_test(Some(local));
        world.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
        // Both campaign seats address House 0, even on the remote peer.
        world.session.install_shared_house_sources(vec![0, 0], Some(0));
        world.install_campaign_crew(owner, &[false, true], None, CoopOptions::default());
        assert_eq!(world.command_sender_owner(1), Some(owner));
        let actor = world.spawn_object("ENGINEER", owner, 15, 15, 0, &rules).unwrap();
        let yard = world.spawn_object("NACNST", owner, 16, 15, 0, &rules).unwrap();
        world.substrate.entities.get_mut(yard).unwrap().health.set_for_test(250);
        assert!(world.engineer_building_action(actor, yard, &rules).is_none());
        assert!(world.apply_network_possession(1, owner, Some(actor)));
        let input = FpsInput::Interact { target: Some(yard), cell: None, force: false };
        assert!(world.apply_network_input(
            1, actor, input, &rules, Some(&registry), &mut FrameEffects::empty()
        ));
        assert_eq!(world.entities().get(yard).unwrap().health.current(), 1000);
    }

    #[test]
    fn chrono_commando_pilot_plants_from_the_perimeter_without_firing_a_round() {
        use crate::sim::command::FpsInput;
        let (mut world, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[InfantryTypes]\n0=CCOMAND\n[BuildingTypes]\n0=LAB\n\
             [CCOMAND]\nStrength=100\nSpeed=5\nTeleporter=yes\nPrimary=ChronoMP5\nSecondary=FakeC4\n\
             [ChronoMP5]\nDamage=20\nROF=20\n[FakeC4]\nDamage=5000\nROF=10\nRange=1.5\n\
             [LAB]\nStrength=1000\nCanC4=yes\n",
        );
        let owner = world.interner.intern("Americans");
        let other = world.interner.intern("Russians");
        world.houses.register(HouseState::new(owner, 0, None, true, 0, 10));
        world.houses.register(HouseState::new(other, 1, None, true, 0, 20));
        world.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
        world.session.game_options_mut_for_test().shroud = false;
        world.session.game_options_mut_for_test().fog_of_war = false;
        world.crew.options = Some(CoopOptions::default());
        world.crew.seats.insert(0, Seat { owner, pilot: true, standby: false, ready_at: 0, retired: false });
        let actor = world.spawn_object("CCOMAND", owner, 15, 15, 0, &rules).unwrap();
        let lab = world.spawn_object("LAB", other, 16, 15, 0, &rules).unwrap();
        assert!(world.apply_network_possession(0, owner, Some(actor)));
        let shot = FpsInput::HoldFire { target: Some(lab), point: [16.5, 0.1, 15.5], force: false };
        assert!(world.apply_network_input(
            0, actor, shot, &rules, Some(&registry), &mut FrameEffects::empty()
        ));
        let charge = world.entities().get(lab).unwrap().building.pending_c4_detonation.pending().unwrap();
        assert_eq!(charge.source_entity_id(), Some(actor));
        assert_eq!(world.entities().get(actor).unwrap().position.rx(), 15);
        assert!(world.fps_bullets.is_empty());
    }

    #[test]
    fn pilot_deploys_into_building_without_death_or_cross_seat_claim() {
        use crate::rules::ini_parser::IniFile;
        use crate::sim::command::FpsInput;
        // Use the deployment fixture's clear, buildable foundation, not a
        // cell-entry map with a synthetic bridge catalogue and overlay grid.
        let rules = RuleSet::from_ini_with_fixed_art_for_test(
                &crate::sim::arena_fixture::clear_ground_ini(
                "[General]\nBaseUnit=AMCV\n\
                 [VehicleTypes]\n0=AMCV\n1=SMIN\n[BuildingTypes]\n0=GACNST\n1=YAREFN\n\
                 [AMCV]\nStrength=450\nSpeed=5\nROT=5\nDeploysInto=GACNST\n\
                 Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
                 [SMIN]\nStrength=2000\nSpeed=3\nROT=5\nDeploysInto=YAREFN\nResourceGatherer=yes\n\
                 Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
                 [GACNST]\nConstructionYard=yes\nStrength=1000\n\
                 [YAREFN]\nStrength=2000\nUndeploysInto=SMIN\nDeployFacing=0\n"),
                &IniFile::from_str("[GACNST]\nFoundation=4x3\n[YAREFN]\nFoundation=2x2\n"),
            ).unwrap();
        let mut world = Simulation::new();
        crate::sim::arena_fixture::flat_arena(&mut world, &rules);
        let owner = world.interner.intern("Americans");
        world.houses.register(HouseState::new(owner, 0, None, true, 0, 10));
        world.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
        world.session.install_network_timing(10);
        // The AMCV must count as a base before the first yard is complete.
        // Otherwise the first House update defeats its crew during the turn.
        world.session.game_options_mut_for_test().short_game = true;
        world.crew.options = Some(CoopOptions { switch_seconds: 0, ..CoopOptions::default() });
        world.crew.seats.insert(0, Seat { owner, pilot: true, standby: false, ready_at: 0, retired: false });
        for (name, destination, x, heading) in [("AMCV", "GACNST", 15, 0), ("SMIN", "YAREFN", 20, 128)] {
            let actor = world.spawn_object(name, owner, x, 15, heading, &rules).unwrap();
            assert!(world.apply_network_possession(0, owner, Some(actor)));
            assert!(world.apply_network_input(
                0, actor, FpsInput::Deploy, &rules, None, &mut FrameEffects::default()
            ));
            assert!(crate::sim::mcv_deploy::deploying(&world, actor, &rules));
            for _ in 0..180 {
                world.advance_tick(&[], Some(&rules), None, None, 15);
                assert!(world.crew_alive(owner), "{name}: house defeated during conversion");
                if world.substrate.entities.get(actor).is_none() { break; }
            }
            let successor = world.substrate.entities.iter_sorted().find(|(_, e)| {
                e.owner() == owner && world.interner.resolve(e.type_ref()).eq_ignore_ascii_case(destination)
            }).map(|(id, _)| id).unwrap_or_else(|| panic!(
                "{name} failed to deploy at frame {}: {:?}",
                world.session.binary_frame(),
                world.entities().get(actor).map(|e| (
                    e.mission.current().known(), e.mission.handler_state(),
                    e.body_facing_dir(world.session.binary_frame()), e.seldom.mcv_deploy_pending.is_pending(),
                ))
            ));
            assert!(!world.is_network_hero(actor));
            assert_eq!(world.network_pilot_actor(0), (name == "SMIN").then_some(successor));
            assert_eq!(world.network_pilot_cooldown(0), 0);
        }
    }

    #[test]
    fn first_claim_wins_and_release_cannot_skip_either_timer() {
        let (mut world, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[InfantryTypes]\n0=SOLDIER\n[SOLDIER]\nStrength=100\nSpeed=5\n",
        );
        let owner = world.interner.intern("Americans");
        let other = world.interner.intern("Russians");
        world
            .houses
            .register(HouseState::new(owner, 0, None, true, 0, 10));
        world
            .houses
            .register(HouseState::new(other, 1, None, true, 0, 20));
        world
            .session
            .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
        world.crew.options = Some(CoopOptions::default());
        for source in 0..3 {
            world.crew.seats.insert(
                source,
                Seat {
                    owner,
                    pilot: source != 0,
                    standby: false,
                    ready_at: 0,
                    retired: false,
                },
            );
        }
        let a = world
            .spawn_object("SOLDIER", owner, 15, 15, 0, &rules)
            .unwrap();
        let b = world
            .spawn_object("SOLDIER", owner, 16, 15, 0, &rules)
            .unwrap();
        let enemy = world
            .spawn_object("SOLDIER", other, 17, 15, 0, &rules)
            .unwrap();
        assert!(!world.network_pilot_candidate(0, a));
        assert!(!world.network_pilot_candidate(1, enemy));
        assert!(world.network_pilot_candidate(1, a));
        assert!(!world.apply_network_possession(0, owner, Some(a)));
        assert!(!world.apply_network_possession(1, owner, Some(enemy)));
        assert!(world.apply_network_possession(1, owner, Some(a)));
        assert!(!world.network_pilot_candidate(2, a));
        assert!(world.network_pilot_candidate(1, b));
        assert!(!world.apply_network_possession(2, owner, Some(a)));
        world.set_fps_drive_options(500, 300, 90, 400, 2);
        assert_eq!(world.pilot_damage(a, enemy, 100), 125);
        assert_eq!(world.pilot_damage(enemy, a, 100), 80);
        assert_eq!(world.pilot_damage(enemy, b, 100), 100);
        assert_eq!(world.fps_rof_mult(), 1.5);
        assert_eq!(world.fps_range_mult(), 2.0);
        assert!(!world.apply_network_possession(1, owner, Some(b)));
        assert!(world.apply_network_possession(1, owner, None));
        assert!(!world.apply_network_possession(1, owner, Some(b)));
        world.session.set_tick_for_test(75);
        assert!(world.apply_network_possession(1, owner, Some(b)));
        world
            .substrate
            .entities
            .get_mut(b)
            .unwrap()
            .health
            .set_for_test(0);
        world.prune_network_possessions();
        assert_eq!(world.network_pilot_actor(1), None);
        assert_eq!(world.network_pilot_cooldown(1), 150);
        world.session.set_tick_for_test(224);
        assert!(!world.apply_network_possession(1, owner, Some(a)));
        world.session.set_tick_for_test(225);
        assert!(world.apply_network_possession(1, owner, Some(a)));
        world.retire_crew_source(0);
        assert!(world.network_ai_operator(owner));
        world.retire_crew_source(1);
        assert!(!world.is_network_hero(a));
        assert!(!world.apply_network_possession(1, owner, Some(a)));
        world.retire_crew_source(2);
        assert!(!world.network_ai_operator(owner));
    }

    #[test]
    fn mid_join_and_in_match_role_swap_are_deterministic_and_checksummed() {
        use crate::sim::command::{
            CommandEnvelope, CrewRoleSwapAction, CrewRoleSwapRecord, MID_JOIN_ROLE_UNITS_ONLY,
            MidJoinRecord,
        };
        use crate::sim::control_authority::{ControlGrantError, ControlScope};

        let (mut peer_a, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[InfantryTypes]\n0=SOLDIER\n[SOLDIER]\nStrength=100\nSpeed=5\n",
        );
        let owner = peer_a.interner.intern("Americans");
        let enemy = peer_a.interner.intern("Russians");
        peer_a
            .houses
            .register(HouseState::new(owner, 0, None, true, 0, 10));
        peer_a
            .houses
            .register(HouseState::new(enemy, 1, None, true, 0, 20));
        peer_a
            .session
            .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Wol);
        peer_a.session.game_options_mut_for_test().short_game = false;
        peer_a.session.set_current_house_for_test(Some(owner));
        peer_a.session.install_network_timing(15);
        peer_a.session.install_network_command_timing(
            0,
            std::num::NonZeroU8::new(1).unwrap(),
            [0, 1],
        );
        peer_a.session.set_tick_for_test(1);
        let soldier = peer_a
            .spawn_object("SOLDIER", owner, 15, 15, 0, &rules)
            .unwrap();
        let _enemy_soldier = peer_a
            .spawn_object("SOLDIER", enemy, 25, 25, 0, &rules)
            .unwrap();

        // Direct install_control_grants still refuses after start.
        assert_eq!(
            peer_a.install_control_grants(vec![crate::sim::control_authority::ControlGrant {
                source: 0,
                house: 0,
                level: crate::sim::control_authority::ControlGrantLevel::UnitsOnly,
            }]),
            Err(ControlGrantError::ScenarioAlreadyStarted)
        );

        let mut peer_b = peer_a.clone();
        let mid_source = MidJoinRecord::sim_sender_for_relay_source(1).unwrap();
        let mid_source_2 = MidJoinRecord::sim_sender_for_relay_source(2).unwrap();
        peer_b.session.set_pending_mid_join_source(Some(mid_source));

        // 1) Mid-join with non-UnitsOnly role is refused; UnitsOnly succeeds on both peers.
        let bad_join = MidJoinRecord {
            source: mid_source,
            frame: 0,
            target_house: 0,
            role: 0,
        }
        .encode()
        .unwrap();
        let join_1 = MidJoinRecord {
            source: mid_source,
            frame: 0,
            target_house: 0,
            role: MID_JOIN_ROLE_UNITS_ONLY,
        }
        .encode()
        .unwrap();
        let join_2 = MidJoinRecord {
            source: mid_source_2,
            frame: 0,
            target_house: 0,
            role: MID_JOIN_ROLE_UNITS_ONLY,
        }
        .encode()
        .unwrap();

        for sim in [&mut peer_a, &mut peer_b] {
            sim.admit_native_command_record(bad_join.clone());
            sim.admit_native_command_record(join_1.clone());
            sim.admit_native_command_record(join_2.clone());
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }

        // Neither join created a new House; both mid-joiners got UnitsOnly on House 0.
        assert_eq!(peer_a.houses.len(), 2);
        assert_eq!(
            peer_a.control_scope_for_source(mid_source, owner),
            ControlScope::UnitsOnly
        );
        assert_eq!(
            peer_a.control_scope_for_source(mid_source_2, owner),
            ControlScope::UnitsOnly
        );
        assert!(peer_a.network_fps_source(mid_source));
        assert!(peer_b.take_local_crew_role_changed());
        assert_eq!(peer_b.network_local_fps_source(), Some(mid_source));
        assert_eq!(peer_a.crew_checksum(), peer_b.crew_checksum());
        assert!(peer_a.crew_checksum().is_some());

        // 2) RTS (source 0) yields to AI, then mid_source and mid_source_2 race to claim RTS
        // in the exact same frame: first in ordered stream (mid_source) wins, second fails.
        let frame = peer_a.session.binary_frame() as i32;
        let possess = crate::sim::command::FpsPossessRecord {
            house_id: mid_source,
            frame,
            entity_id: soldier,
        }
        .encode()
        .unwrap();
        let yield_rts = CrewRoleSwapRecord {
            house_id: 0,
            frame,
            target_house: 0,
            action: CrewRoleSwapAction::YieldRtsToAi,
        }
        .encode()
        .unwrap();
        for sim in [&mut peer_a, &mut peer_b] {
            sim.admit_native_command_record(possess.clone());
            sim.admit_native_command_record(yield_rts.clone());
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        assert!(peer_a.network_ai_operator(owner));
        assert!(peer_a.network_fps_source(0));
        assert_eq!(
            peer_a.control_scope_for_source(0, owner),
            ControlScope::UnitsOnly
        );
        assert_eq!(peer_a.network_pilot_actor(mid_source), Some(soldier));
        let checksum_after_yield = peer_a.crew_checksum();
        assert_eq!(checksum_after_yield, peer_b.crew_checksum());

        // Simultaneous ClaimAiRts race in the same frame F:
        let frame2 = peer_a.session.binary_frame() as i32;
        let claim_first = CrewRoleSwapRecord {
            house_id: mid_source,
            frame: frame2,
            target_house: 0,
            action: CrewRoleSwapAction::ClaimAiRts,
        }
        .encode()
        .unwrap();
        let claim_second = CrewRoleSwapRecord {
            house_id: mid_source_2,
            frame: frame2,
            target_house: 0,
            action: CrewRoleSwapAction::ClaimAiRts,
        }
        .encode()
        .unwrap();
        for sim in [&mut peer_a, &mut peer_b] {
            // Seed a dummy AI order to verify AI orders are purged immediately at frame F.
            sim.crew.orders.push(CommandEnvelope::new(
                owner,
                sim.session.tick() + 1,
                crate::sim::command::Command::Stop { entity_id: soldier },
            ));
            sim.admit_native_command_record(claim_first.clone());
            sim.admit_native_command_record(claim_second.clone());
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        // mid_source won RTS; mid_source_2 stayed FPS; AI stopped immediately & orders purged!
        assert!(!peer_a.network_ai_operator(owner));
        assert!(peer_a.crew.orders.is_empty());
        assert!(!peer_a.network_fps_source(mid_source));
        assert!(peer_a.network_fps_source(mid_source_2));
        assert_eq!(peer_a.network_pilot_actor(mid_source), None);
        assert_eq!(
            peer_a.control_scope_for_source(mid_source, owner),
            ControlScope::OwnFull
        );
        assert_eq!(
            peer_a.control_scope_for_source(mid_source_2, owner),
            ControlScope::UnitsOnly
        );
        assert_ne!(peer_a.crew_checksum(), checksum_after_yield);
        assert_eq!(peer_a.crew_checksum(), peer_b.crew_checksum());
        assert_eq!(peer_a.state_hash(), peer_b.state_hash());
    }

    #[test]
    fn f3_restricts_pilot_to_own_unit_and_fps_kd_counts_only_human_kills() {
        use crate::sim::command::{Command, CrewRoleSwapAction, CrewRoleSwapRecord};
        let (mut sim, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[InfantryTypes]\n0=E1\n[E1]\nStrength=100\nCost=200\nSpeed=4\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let ally = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(ally, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, None, true, 0, 10));
        sim.session.set_current_house_for_test(Some(ally));
        sim.session
            .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Wol);
        sim.session.install_network_timing(15);
        sim.network_command_queues()
            .install_timing(0, std::num::NonZeroU8::MIN, [0, 1]);
        sim.crew.options = Some(CoopOptions::default());
        sim.crew.seats.insert(
            0,
            Seat {
                owner: ally,
                pilot: true,
                standby: false,
                ready_at: 0,
                retired: false,
            },
        );
        sim.crew.seats.insert(
            1,
            Seat {
                owner: enemy,
                pilot: true,
                standby: false,
                ready_at: 0,
                retired: false,
            },
        );
        let my_unit = sim.spawn_object("E1", ally, 12, 12, 0, &rules).unwrap();
        let rts_other_unit = sim.spawn_object("E1", ally, 13, 12, 0, &rules).unwrap();
        let enemy_ai_unit = sim.spawn_object("E1", enemy, 18, 12, 0, &rules).unwrap();
        let enemy_human_unit = sim.spawn_object("E1", enemy, 19, 12, 0, &rules).unwrap();
        assert!(sim.apply_network_possession(0, ally, Some(my_unit)));
        assert!(sim.apply_network_possession(1, enemy, Some(enemy_human_unit)));

        // F3 tactical order: ONLY my_unit is allowed; rts_other_unit MUST be rejected!
        let own_move = Command::Move {
            entity_id: my_unit,
            target_rx: 14,
            target_ry: 12,
        };
        let other_move = Command::Move {
            entity_id: rts_other_unit,
            target_rx: 14,
            target_ry: 12,
        };
        assert!(sim.can_issue_local_command(&own_move, &rules));
        assert!(
            !sim.can_issue_local_command(&other_move, &rules),
            "FPS pilot in F3 must never command another RTS unit"
        );

        // Role-swap command MUST enqueue cleanly even while pilot has UnitsOnly override.
        sim.session
            .set_source_primary_scope(0, Some(crate::sim::control_authority::ControlScope::UnitsOnly));
        let swap_rec = CrewRoleSwapRecord {
            house_id: 0,
            frame: sim.session.binary_frame() as i32,
            target_house: 0,
            action: CrewRoleSwapAction::ClaimAiRts,
        }
        .encode()
        .unwrap();
        let swap_cmd = Command::SynchronizedRecord {
            record: swap_rec.clone(),
        };
        assert!(sim.can_issue_local_command(&swap_cmd, &rules));
        assert!(sim.issue_local_command(CommandEnvelope::synchronized(swap_rec, sim.session.tick())));

        // Killing an unpiloted AI enemy adds FPS score (200/10=20), NOT K (human kills stays 0).
        sim.record_fps_terminal_kill(
            enemy_ai_unit,
            crate::sim::combat::KillSource::Techno(Some(my_unit)),
            200,
        );
        assert_eq!(
            sim.local_fps_stats(),
            FpsPlayerStats {
                kills: 0,
                deaths: 0,
                score: 20,
            }
        );

        // Killing a human-piloted enemy increments killer K=1, victim D=1, and adds score!
        sim.record_fps_terminal_kill(
            enemy_human_unit,
            crate::sim::combat::KillSource::Techno(Some(my_unit)),
            200,
        );
        let board = sim.fps_scoreboard_entries();
        let p0 = board.iter().find(|r| r.source == 0).unwrap();
        let p1 = board.iter().find(|r| r.source == 1).unwrap();
        assert_eq!((p0.kills, p0.deaths, p0.score), (1, 0, 40));
        assert_eq!((p1.kills, p1.deaths, p1.score), (0, 1, 0));
    }

    #[test]
    fn network_pilot_can_possess_and_aim_armed_defense_building_but_not_unarmed_structure() {
        let (mut sim, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[Warheads]\n0=AP\n[AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [Weapons]\n0=CampaignCannon\n[CampaignCannon]\nDamage=50\nROF=30\nRange=8\nWarhead=AP\n\
             [BuildingTypes]\n0=NACNST\n1=CGCAMP\n\
             [NACNST]\nStrength=1000\n\
             [CGCAMP]\nStrength=600\nPrimary=CampaignCannon\n",
        );
        let ally = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(ally, 0, None, true, 0, 10));
        sim.session.set_current_house_for_test(Some(ally));
        sim.session
            .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Wol);
        sim.session.install_network_timing(15);
        sim.network_command_queues()
            .install_timing(0, std::num::NonZeroU8::MIN, [0]);
        sim.crew.options = Some(CoopOptions::default());
        sim.crew.seats.insert(
            0,
            Seat {
                owner: ally,
                pilot: true,
                standby: false,
                ready_at: 0,
                retired: false,
            },
        );
        let unarmed = sim.spawn_object("NACNST", ally, 10, 10, 0, &rules).unwrap();
        let armed = sim.spawn_object("CGCAMP", ally, 14, 14, 0, &rules).unwrap();

        assert!(!sim.network_pilot_candidate_with_rules(0, unarmed, Some(&rules)));
        assert!(!sim.apply_network_possession_with_rules(0, ally, Some(unarmed), Some(&rules)));

        assert!(sim.network_pilot_candidate_with_rules(0, armed, Some(&rules)));
        assert!(sim.apply_network_possession_with_rules(0, ally, Some(armed), Some(&rules)));

        let mut effects = FrameEffects::default();
        assert!(sim.apply_network_input(
            0,
            armed,
            crate::sim::command::FpsInput::Move {
                x: 0.0,
                z: 0.0,
                facing: 0x4000,
            },
            &rules,
            None,
            &mut effects,
        ));
        assert!(!sim.apply_network_input(
            0,
            armed,
            crate::sim::command::FpsInput::Deploy,
            &rules,
            None,
            &mut effects,
        ));
    }

    #[test]
    fn fps_yaggun_builds_gattling_charge_without_idle_or_guard_drain() {
        let (mut sim, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[General]\nGuardAreaTargetingDelay=0\n\
             [Warheads]\n0=AP\n[AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [Weapons]\n0=GatWpn\n[GatWpn]\nDamage=10\nROF=10\nRange=6\nWarhead=AP\n\
             [BuildingTypes]\n0=YAGGUN\n\
             [YAGGUN]\nStrength=600\nIsBaseDefense=yes\nIsGattling=yes\nTurretCount=1\nTurretAnimIsVoxel=yes\n\
             WeaponStages=3\nStage1=5\nStage2=10\nStage3=15\nRateUp=1\nRateDown=1\n\
             WeaponCount=6\nWeapon1=GatWpn\nWeapon2=GatWpn\nWeapon3=GatWpn\nWeapon4=GatWpn\nWeapon5=GatWpn\nWeapon6=GatWpn\n",
        );
        let ally = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(ally, 0, None, true, 0, 10));
        sim.session.set_current_house_for_test(Some(ally));
        let yaggun = sim.spawn_object("YAGGUN", ally, 12, 12, 0, &rules).unwrap();
        sim.set_fps_controlled_entity(Some(yaggun));
        sim.set_fps_firing_held(true);

        for _ in 0..12 {
            sim.advance_app_frame(
                &[],
                &rules,
                33,
                crate::sim::world::TickLane::Ordinary,
                &mut FrameEffects::empty(),
            )
            .unwrap();
        }
        let gatt = sim.substrate.entities.get(yaggun).unwrap().gattling;
        assert!(
            gatt.value() >= 10 && gatt.stage() >= 2,
            "expected YAGGUN gattling charge >= 10 and stage >= 2, got value={} stage={}",
            gatt.value(),
            gatt.stage()
        );

        let peak = gatt.value();
        sim.set_fps_firing_held(false);
        for _ in 0..2 {
            sim.advance_app_frame(
                &[],
                &rules,
                33,
                crate::sim::world::TickLane::Ordinary,
                &mut FrameEffects::empty(),
            )
            .unwrap();
        }
        let cooled = sim.substrate.entities.get(yaggun).unwrap().gattling.value();
        assert!(
            cooled < peak,
            "expected YAGGUN gattling charge to cool down after release: peak={peak} cooled={cooled}"
        );
    }

    #[test]
    fn fps_magnetron_wave_clear_keeps_multiplayer_checksum_clean() {
        let (mut sim, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[Warheads]\n0=MagneWH\n[MagneWH]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [Weapons]\n0=MagneticBeam\n[MagneticBeam]\nDamage=1\nROF=30\nRange=10\nWarhead=MagneWH\n\
             [VehicleTypes]\n0=TELE\n1=MTNK\n\
             [TELE]\nStrength=300\nSpeed=6\nPrimary=MagneticBeam\n\
             [MTNK]\nStrength=300\nSpeed=6\n",
        );
        let ally = sim.interner.intern("Americans");
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(ally, 0, None, true, 0, 10));
        sim.houses
            .register(HouseState::new(enemy, 1, None, true, 0, 10));
        sim.session.set_current_house_for_test(Some(ally));
        let tele = sim.spawn_object("TELE", ally, 12, 12, 0, &rules).unwrap();
        let mtnk = sim.spawn_object("MTNK", enemy, 15, 12, 0, &rules).unwrap();
        sim.set_fps_controlled_entity(Some(tele));
        let _ = sim.set_fps_magnet_beam(Some((tele, Some(mtnk), [15.5, 0.0, 12.5])));
        let mut effects = FrameEffects::default();
        sim.step_fps_driver(&rules, None, &mut effects, true, None);
        assert!(
            sim.active_wave_links.contains_key(&tele),
            "magnetron should admit an active magnetic wave"
        );
        sim.compute_multiplayer_frame_checksum()
            .expect("checksum must succeed while magnetron wave is active");

        let _ = sim.set_fps_magnet_beam(None);
        assert!(
            !sim.active_wave_links.contains_key(&tele),
            "clearing magnetron beam must remove wave link"
        );
        sim.compute_multiplayer_frame_checksum()
            .expect("checksum must succeed after magnetron wave is cleared (no display leak)");
    }

    #[test]
    fn three_peer_campaign_mid_join_with_custom_grants_possesses_and_syncs() {
        use crate::sim::command::{FpsInput, MID_JOIN_ROLE_UNITS_ONLY, MidJoinRecord};
        use crate::sim::control_authority::{ControlGrant, ControlGrantLevel};

        let (mut host, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[VehicleTypes]\n0=MTNK\n1=FV\n\
             [MTNK]\nStrength=300\nSpeed=5\nROT=6\nTurret=yes\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
             [FV]\nStrength=200\nSpeed=8\nROT=6\nTurret=yes\nSpeedType=Wheel\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
        );
        let owner = host.interner.intern("Americans");
        let ally = host.interner.intern("Russians");
        host.houses
            .register(HouseState::new(owner, 0, None, true, 0, 10));
        host.houses
            .register(HouseState::new(ally, 1, None, false, 0, 10));
        host.session
            .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Wol);
        host.session.game_options_mut_for_test().short_game = false;
        host.session.install_current_house(Some(owner));
        host.session.install_shared_house_sources(vec![0], Some(0));
        host.session.install_network_timing(10);
        host.session
            .install_network_command_timing(0, std::num::NonZeroU8::new(1).unwrap(), [0]);
        // Install custom control grants (as campaign rooms do!).
        host.install_control_grants(vec![ControlGrant {
            source: 0,
            house: 1,
            level: ControlGrantLevel::UnitsOnly,
        }])
        .expect("campaign-style grants install");
        assert!(host.session.has_custom_control_grants());
        host.install_campaign_crew(owner, &[false], None, CoopOptions::default());

        let tank_a = host.spawn_object("MTNK", owner, 12, 12, 0, &rules).unwrap();
        let tank_b = host.spawn_object("FV", owner, 16, 12, 0, &rules).unwrap();
        let _ally_tank = host.spawn_object("MTNK", ally, 24, 24, 0, &rules).unwrap();

        let s1 = MidJoinRecord::sim_sender_for_relay_source(1).unwrap();
        let s2 = MidJoinRecord::sim_sender_for_relay_source(2).unwrap();

        let mut p2 = host.clone();
        p2.set_pending_mid_join_source(Some(s1));
        let mut p3 = host.clone();
        p3.set_pending_mid_join_source(Some(s2));

        let join1 = MidJoinRecord {
            source: s1,
            frame: 0,
            target_house: 0x80,
            role: MID_JOIN_ROLE_UNITS_ONLY,
        }
        .encode()
        .unwrap();
        let join2 = MidJoinRecord {
            source: s2,
            frame: 0,
            target_house: 0x80,
            role: MID_JOIN_ROLE_UNITS_ONLY,
        }
        .encode()
        .unwrap();

        for sim in [&mut host, &mut p2, &mut p3] {
            sim.admit_native_command_record(join1.clone());
            sim.admit_native_command_record(join2.clone());
            sim.advance_tick(&[], Some(&rules), None, Some(&registry), 15);
        }

        // Verify mid-joiners with UnitsOnly + custom grants resolve their command house
        // and encode/admit FpsPossessRecord cleanly!
        assert_eq!(p2.network_local_fps_source(), Some(s1));
        assert_eq!(p3.network_local_fps_source(), Some(s2));
        assert_eq!(p2.control_projection().local_command_house(), Some(owner));
        assert_eq!(p3.control_projection().local_command_house(), Some(owner));

        let possess_p2 = p2
            .encode_fps_possess_record(owner, Some(tank_a))
            .expect("mid-joiner 1 must encode FpsPossessRecord under custom grants");
        assert_eq!(possess_p2.house_id(), s1);
        assert!(p2.can_issue_local_command(
            &crate::sim::command::Command::SynchronizedRecord {
                record: possess_p2.clone(),
            },
            &rules
        ));
        assert!(p2.clone().issue_local_command(
            crate::sim::command::CommandEnvelope::synchronized(
                possess_p2.clone(),
                p2.session.tick(),
            )
        ));
        let possess_p3_conflict = p3
            .encode_fps_possess_record(owner, Some(tank_a))
            .expect("mid-joiner 2 encodes conflicting claim");
        assert_eq!(possess_p3_conflict.house_id(), s2);
        let possess_p3 = p3
            .encode_fps_possess_record(owner, Some(tank_b))
            .expect("mid-joiner 2 must encode FpsPossessRecord under custom grants");
        assert_eq!(possess_p3.house_id(), s2);

        for sim in [&mut host, &mut p2, &mut p3] {
            sim.admit_native_command_record(possess_p2.clone());
            sim.admit_native_command_record(possess_p3_conflict.clone());
            sim.admit_native_command_record(possess_p3.clone());
            sim.advance_tick(&[], Some(&rules), None, Some(&registry), 15);
        }

        // p2 wins tank_a; p3's conflict on tank_a is refused; p3 wins tank_b!
        assert_eq!(host.network_pilot_actor(s1), Some(tank_a));
        assert_eq!(host.network_pilot_actor(s2), Some(tank_b));
        assert_eq!(p2.network_pilot_actor(s1), Some(tank_a));
        assert_eq!(p3.network_pilot_actor(s2), Some(tank_b));

        // Both mid-joiners encode & apply live FpsInput under custom grants!
        let move_p2 = p2
            .encode_fps_input_record(owner, tank_a, FpsInput::Move { x: 1.0, z: 0.0, facing: 0 })
            .expect("mid-joiner 1 must encode FpsInput under custom grants");
        let move_p3 = p3
            .encode_fps_input_record(owner, tank_b, FpsInput::Move { x: 0.0, z: 1.0, facing: 0x4000 })
            .expect("mid-joiner 2 must encode FpsInput under custom grants");
        for sim in [&mut host, &mut p2, &mut p3] {
            sim.admit_native_command_record(move_p2.clone());
            sim.admit_native_command_record(move_p3.clone());
            sim.advance_tick(&[], Some(&rules), None, Some(&registry), 15);
            sim.step_network_drivers(&rules, Some(&registry), &mut FrameEffects::empty());
        }

        // All 3 peers agree 100% on state hash, crew checksum, and multiplayer checksum!
        assert_eq!(host.crew_checksum(), p2.crew_checksum());
        assert_eq!(host.crew_checksum(), p3.crew_checksum());
        assert_eq!(host.state_hash(), p2.state_hash());
        assert_eq!(host.state_hash(), p3.state_hash());
        let c_host = host.compute_multiplayer_frame_checksum().unwrap();
        let c_p2 = p2.compute_multiplayer_frame_checksum().unwrap();
        let c_p3 = p3.compute_multiplayer_frame_checksum().unwrap();
        assert_eq!(c_host, c_p2);
        assert_eq!(c_host, c_p3);
        // Host (RTS) sees BOTH mid-joiners in network_sources & network_pilot_actor!
        let sources: Vec<i8> = host
            .session
            .network_sources(host.houses.len())
            .map(|(s, _)| s)
            .collect();
        assert!(sources.contains(&s1) && sources.contains(&s2));
    }
}
