//! The admitted playing sources release each authored presentation boundary.
//! Media readiness is local. Simulation receives only ordered scenario
//! services at the completed tick, so playback needs neither peers nor media.

use std::collections::{BTreeMap, VecDeque};

use crate::app::frontend::fullscreen_movie::{FullscreenMovie, MovieReturn};
use crate::app::lan_service::CampaignControlSend;
use crate::app::{App, AppState, GameScreen};
use crate::net::global::GlobalBatch;
use crate::net::lan_messages::extended_setup::campaign::Signal;
use crate::net::live_commands::NarrativeHold;
use crate::sim::replay::ScenarioServiceInput;

use super::network_match;
use super::scenario_pause;

/// A disconnected or stuck clip cannot keep a match in this service forever.
const HOLD_TIMEOUT_MS: u64 = 180_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Point {
    boundary: u64,
    tick: u64,
}

struct Barrier {
    point: Point,
    playing_sources: Vec<usize>,
    deadline_ms: u64,
    movie_pause: bool,
    radar_only: bool,
    timed: bool,
    sent_ready: bool,
    release_batch: Option<GlobalBatch>,
}

enum HostRelease {
    Wait,
    Send,
    Complete,
}

#[derive(Clone, Copy)]
pub(super) enum Clip {
    Fullscreen(i32),
    Radar(i32),
}

#[derive(Default)]
pub(crate) struct NarrativeSync {
    clips: VecDeque<Clip>,
    radar_playing: bool,
    barrier: Option<Barrier>,
    completed: u64,
    ready: BTreeMap<usize, Point>,
    release: Option<Point>,
    aborted: Option<Point>,
    last_chrono_step: Option<u32>,
    opening_queued: bool,
    skip: SkipBallot,
}

impl NarrativeSync {
    fn owns_fullscreen(&self, movie: Option<&MovieReturn>) -> bool {
        self.barrier.is_some() && matches!(movie, Some(MovieReturn::RunningScenario))
    }

    fn record_ready(&mut self, source: usize, point: Point, playing_sources: &[usize]) {
        if point.boundary == self.completed.saturating_add(1) && playing_sources.contains(&source) {
            self.ready.insert(source, point);
        }
    }

    fn all_ready(&self, barrier: &Barrier) -> bool {
        barrier
            .playing_sources
            .iter()
            .all(|source| self.ready.get(source) == Some(&barrier.point))
    }

    fn host_release(&self, delivered: bool) -> HostRelease {
        let Some(barrier) = self.barrier.as_ref() else {
            return HostRelease::Wait;
        };
        if barrier.release_batch.is_some() {
            if delivered {
                HostRelease::Complete
            } else {
                HostRelease::Wait
            }
        } else if self.all_ready(barrier) {
            HostRelease::Send
        } else {
            HostRelease::Wait
        }
    }

    pub(crate) fn radar_waiting(&self) -> bool {
        self.radar_playing && self.barrier.is_some()
    }

    fn radar_vote(&self) -> bool {
        self.barrier.as_ref().is_some_and(|b| b.radar_only)
    }

    pub(crate) fn skip_radar(&self) -> bool {
        self.radar_vote() && self.skip.passed
    }

    fn accept_skip(&mut self, point: Point) -> bool {
        let Some(barrier) = &self.barrier else { return false };
        if barrier.point != point || !barrier.movie_pause || self.skip.passed
            || self.skip.votes(point) <= barrier.playing_sources.len() / 2
        {
            return false;
        }
        self.skip.passed = true;
        // Do not clear a queued radar message in a fullscreen vote.
        let radar = barrier.radar_only;
        self.clips.retain(|clip| matches!(clip, Clip::Radar(_)) != radar);
        true
    }

    pub(super) fn pending(&self) -> bool {
        self.barrier.is_some() || !self.clips.is_empty()
    }
}

pub(crate) fn owns_fullscreen(state: &AppState) -> bool {
    state
        .match_state
        .match_presentation
        .narrative_sync
        .owns_fullscreen(
            state
                .frontend
                .fullscreen_movie
                .as_ref()
                .map(FullscreenMovie::return_to),
        )
}

fn enabled(state: &AppState) -> bool {
    state.match_state.session.network_authored_start().is_some()
        && state.match_state.live_network.is_some()
        && !state.match_state.match_diagnostics.is_replay_playback()
}

pub(super) fn queue(state: &mut AppState, clip: Clip) -> bool {
    if !enabled(state) {
        return false;
    }
    state
        .match_state
        .match_presentation
        .narrative_sync
        .clips
        .push_back(clip);
    true
}

pub(crate) fn receive(state: &mut AppState, source: usize, signal: Signal) {
    if !enabled(state) {
        return;
    }
    let from_host = crate::app::lan_service::campaign_host_source(state) == Some(source);
    let session = &state.match_state.session;
    let playing = session.network_connected_source_indices();
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    match signal {
        Signal::NarrativeSkipVote { boundary, tick }
            if session.host() && boundary == sync.completed.saturating_add(1) =>
        {
            sync.skip.record(source, Point { boundary, tick }, playing);
        }
        Signal::NarrativeSkipTally {
            boundary,
            tick,
            votes,
        } if from_host && !session.host() && boundary == sync.completed.saturating_add(1) => {
            sync.skip
                .report(Point { boundary, tick }, usize::from(votes), playing.len());
        }
        Signal::NarrativeReady { boundary, tick } if session.host() => {
            sync.record_ready(source, Point { boundary, tick }, playing);
        }
        Signal::NarrativeRelease { boundary, tick }
            if !session.host() && from_host && boundary == sync.completed.saturating_add(1) =>
        {
            sync.release = Some(Point { boundary, tick });
        }
        Signal::NarrativeAbort { boundary, tick }
            if !session.host() && from_host && boundary == sync.completed.saturating_add(1) =>
        {
            sync.aborted = Some(Point { boundary, tick });
        }
        _ => {}
    }
}

/// Votes belong to exactly one presentation boundary. A second clip in the
/// same opening sequence uses the same ballot. Later triggers start fresh.
#[derive(Default)]
struct SkipBallot {
    voters: BTreeMap<usize, Point>,
    requested: bool,
    sent: bool,
    published: usize,
    delivery: Option<(GlobalBatch, u64)>,
    tally: Option<(Point, usize)>,
    passed: bool,
}

impl SkipBallot {
    fn record(&mut self, source: usize, point: Point, playing: &[usize]) {
        if playing.contains(&source) {
            self.voters.insert(source, point);
        }
    }

    fn count(&self, point: Point, playing: &[usize]) -> usize {
        playing
            .iter()
            .filter(|source| self.voters.get(source) == Some(&point))
            .count()
    }

    fn report(&mut self, point: Point, votes: usize, players: usize) {
        if votes > 0 && votes <= players && self.tally.is_none_or(|(p, n)| p != point || votes > n)
        {
            self.tally = Some((point, votes));
        }
    }

    fn votes(&self, point: Point) -> usize {
        self.tally
            .filter(|(p, _)| *p == point)
            .map_or(0, |(_, votes)| votes)
    }
}

fn skips_narrative_playback(state: &AppState) -> bool {
    state.match_state.session.local_connection_watches()
        || crate::app::lan_service::is_mid_join(state)
}

pub(crate) fn radar_vote_active(state: &AppState) -> bool {
    state.match_state.match_presentation.narrative_sync.radar_vote()
        && !skips_narrative_playback(state)
}

pub(crate) fn radar_notice(state: &AppState) -> Option<String> {
    if !radar_vote_active(state) {
        return None;
    }
    let sync = &state.match_state.match_presentation.narrative_sync;
    let b = sync.barrier.as_ref()?;
    let votes = sync.skip.votes(b.point);
    let needed = b.playing_sources.len() / 2 + 1;
    let phase = if sync.radar_playing { "雷达通讯" } else { "等待队友完成通讯" };
    Some(if sync.skip.passed {
        "跳过已通过，正在同步".to_owned()
    } else if sync.skip.requested {
        format!("{phase} · 已投跳过票 {votes}/{needed}")
    } else {
        format!("{phase} · Esc / 空格投票跳过 {votes}/{needed}")
    })
}

pub(crate) fn request_skip(state: &mut AppState) {
    if (!owns_fullscreen(state) && !radar_vote_active(state))
        || skips_narrative_playback(state)
    {
        return;
    }
    state
        .match_state
        .match_presentation
        .narrative_sync
        .skip
        .requested = true;
    state.platform.window.request_redraw();
}

/// The host is the only publisher. Each press is identified by the admitted
/// transport endpoint, never by a player id supplied in the vote.
pub(crate) fn skip_status(state: &AppState) -> Option<(usize, usize, bool)> {
    if !owns_fullscreen(state) || skips_narrative_playback(state) {
        return None;
    }
    let sync = &state.match_state.match_presentation.narrative_sync;
    let barrier = sync.barrier.as_ref()?;
    Some((
        sync.skip.votes(barrier.point),
        barrier.playing_sources.len() / 2 + 1,
        sync.skip.requested,
    ))
}

fn poll_skip(state: &mut AppState, now: u64) {
    let session = &state.match_state.session;
    let Some(local) = network_match::local_source(session) else {
        return;
    };
    let host = session.host();
    let Some(host_source) = crate::app::lan_service::campaign_host_source(state) else {
        return;
    };
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    let Some(b) = sync.barrier.as_ref() else {
        return;
    };
    if !b.movie_pause || !b.playing_sources.contains(&local) {
        return;
    }
    let point = b.point;
    let Point { boundary, tick } = point;
    // Retain only the latest vote/tally. A reliable packet can expire
    // during a long outage, even while the movie barrier remains active.
    if let Some((batch, deadline)) = sync.skip.delivery {
        if state
            .match_state
            .live_network
            .as_ref()
            .is_some_and(|live| live.global().batch_delivered(batch))
        {
            sync.skip.delivery = None;
        } else if now >= deadline {
            sync.skip.delivery = None;
            if host {
                sync.skip.published = 0;
            } else {
                sync.skip.sent = false;
            }
        }
    }
    let send_vote = sync.skip.requested && !sync.skip.sent && !sync.skip.passed;
    if host {
        if send_vote {
            sync.skip.record(local, point, &b.playing_sources);
            sync.skip.sent = true;
        }
        let count = sync.skip.count(point, &b.playing_sources);
        if count > sync.skip.published {
            let peers = b
                .playing_sources
                .iter()
                .copied()
                .filter(|&id| id != local)
                .collect::<Vec<_>>();
            let signal = Signal::NarrativeSkipTally {
                boundary,
                tick,
                votes: count as u8,
            };
            let delivery = if peers.is_empty() {
                None
            } else {
                let Some(CampaignControlSend::Queued(batch)) =
                    crate::app::lan_service::send_campaign_control(state, &peers, signal)
                else {
                    return;
                };
                Some((batch, now.saturating_add(12_000)))
            };
            let threshold = (peers.len() + 1) / 2 + 1;
            let skip = &mut state.match_state.match_presentation.narrative_sync.skip;
            skip.delivery = delivery;
            skip.report(point, count, peers.len() + 1);
            skip.published = count;
            log::info!("Campaign movie vote {boundary}: {count}/{threshold}");
        }
    } else if send_vote {
        if let Some(CampaignControlSend::Queued(batch)) =
            crate::app::lan_service::send_campaign_control(
                state,
                &[host_source],
                Signal::NarrativeSkipVote { boundary, tick },
            )
        {
            let skip = &mut state.match_state.match_presentation.narrative_sync.skip;
            skip.sent = true;
            skip.delivery = Some((batch, now.saturating_add(12_000)));
        }
    }
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    if sync.accept_skip(point) {
        if owns_fullscreen(state) {
            App::finish_fullscreen_movie(state);
        }
        log::info!("Campaign movie skip accepted at {boundary}/{tick}");
        // finish_or_wait still collects real Ready from each player. Nobody
        // advances the simulation merely because the tally passed.
    }
}

fn queue_opening_clips(state: &mut AppState) {
    let mid_join = crate::app::lan_service::is_mid_join(state);
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    if std::mem::replace(&mut sync.opening_queued, true) {
        return;
    }
    if mid_join {
        return;
    }
    // StartScenario683AB0 falls back to Brief if Intro is unresolved.
    // Basic.Action follows the scenario read (683D9C).
    let basic = &state.match_state.map_basic;
    if let Some(rules) = state.process_assets.native_rules() {
        let index = |name: Option<&str>| name.map_or(-1, |name| rules.movies().find_index(name));
        let intro = index(basic.intro.as_deref());
        let first = if intro < 0 {
            index(basic.briefing.as_deref())
        } else {
            intro
        };
        for index in [first, index(basic.action.as_deref())] {
            if index >= 0 {
                sync.clips.push_back(Clip::Fullscreen(index));
            }
        }
    }
}

/// Run while the game, a fullscreen clip, or a local modal owns the window.
/// No world frame is admitted between acquiring and releasing this hold.
pub(crate) fn service(state: &mut AppState, wall_ms: u64) {
    if !enabled(state)
        || state.match_state.scenario_exit.is_some()
        || (state.frontend.screen != GameScreen::InGame && !owns_fullscreen(state))
    {
        return;
    }
    let Some(runtime) = state.match_state.sim_runtime.runtime() else {
        return;
    };
    let sim = &runtime.simulation;
    if sim.pending_network_wait() || sim.pending_outcome_wait().is_some() {
        return;
    }
    let tick = sim.session().tick();
    let timed = sim.session().scenario_pause_timed();
    let chrono = sim.session().scenario_paused() && sim.session().chrono_screen_active();
    if state.frontend.screen == GameScreen::InGame {
        queue_opening_clips(state);
    }
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    if sync.barrier.is_none() && (timed || chrono || !sync.clips.is_empty()) {
        let movie_pause = !sync.clips.is_empty();
        let radar_only = movie_pause && sync.clips.iter().all(|c| matches!(c, Clip::Radar(_)));
        log::info!("Campaign hold {} at tick {tick}: radar_only={radar_only} timed={timed} chrono={chrono}",
            sync.completed.saturating_add(1));
        let session = &state.match_state.session;
        sync.barrier = Some(Barrier {
            point: Point {
                boundary: sync.completed.saturating_add(1),
                tick,
            },
            playing_sources: session.network_connected_source_indices().to_vec(),
            deadline_ms: wall_ms.saturating_add(HOLD_TIMEOUT_MS),
            movie_pause,
            radar_only,
            timed,
            sent_ready: false,
            release_batch: None,
        });
        if !skips_narrative_playback(state)
            && let Some(live) = state.match_state.live_network.as_mut()
        {
            live.set_narrative_hold(Some(if session.host() {
                NarrativeHold::Host
            } else {
                NarrativeHold::Player
            }));
        }
        state.match_state.scenario_elapsed_clock.pause(wall_ms);
        super::sim_tick::prepare_replay_recording(state);
        if movie_pause {
            scenario_pause::apply_service(state, ScenarioServiceInput::Pause);
        }
    }
    if !state
        .match_state
        .match_presentation
        .narrative_sync
        .pending()
    {
        return;
    }
    if chrono {
        let bucket = super::frame_pacer::frame_bucket(wall_ms);
        let sync = &mut state.match_state.match_presentation.narrative_sync;
        if sync.last_chrono_step.replace(bucket) != Some(bucket) {
            scenario_pause::apply_service(state, ScenarioServiceInput::StepChronoScreen);
        }
    }
    if skips_narrative_playback(state) {
        // A viewer or mid-joiner projects the same services at this boundary,
        // without blocking on stale intro/cutscene playback or skip votes.
        if !chrono {
            release(state, wall_ms);
        }
        return;
    }
    poll_skip(state, wall_ms);
    play_next_clip(state);
    finish_or_wait(state, chrono, wall_ms);
}

fn play_next_clip(state: &mut AppState) {
    if state.frontend.fullscreen_movie.is_some() {
        return;
    }
    let radar_pending = crate::app::radar_movie::shared_pending(state);
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    if sync.radar_playing && radar_pending {
        return;
    }
    sync.radar_playing = false;
    match sync.clips.pop_front() {
        Some(Clip::Fullscreen(index)) => {
            let name = state
                .process_assets
                .native_rules()
                .and_then(|rules| rules.movies().name(index))
                .map(str::to_owned);
            if let Some(name) = name {
                App::start_fullscreen_movie(
                    state,
                    &name,
                    crate::app::frontend::fullscreen_movie::MovieReturn::RunningScenario,
                );
            }
        }
        Some(Clip::Radar(index)) => {
            // The FIFO presents the clip; its usual local pause credit is
            // supplied by the synchronized scenario services instead.
            let admitted = crate::app::radar_movie::enqueue_shared(state, index);
            state.match_state.match_presentation.narrative_sync.radar_playing = admitted;
        }
        None => {}
    }
}

fn finish_or_wait(state: &mut AppState, chrono: bool, wall_ms: u64) {
    let host_source = crate::app::lan_service::campaign_host_source(state);
    let session = &state.match_state.session;
    let Some(local) = network_match::local_source(session) else {
        return;
    };
    let playing = session.network_connected_source_indices();
    let presentation = &mut state.match_state.match_presentation;
    let sync = &mut presentation.narrative_sync;
    let Some(barrier) = sync.barrier.as_ref() else {
        return;
    };
    let point = barrier.point;
    let host = session.host();
    let peers: Vec<_> = playing
        .iter()
        .copied()
        .filter(|&source| source != local)
        .collect();
    if sync.aborted == Some(point)
        || wall_ms >= barrier.deadline_ms
        || playing != barrier.playing_sources
    {
        log::warn!("Campaign hold {}/{} failed: radar={} ready={}/{} deadline={} aborted={}",
            point.boundary, point.tick, sync.radar_playing, sync.ready.len(),
            barrier.playing_sources.len(), wall_ms >= barrier.deadline_ms, sync.aborted == Some(point));
        if host {
            let _ = crate::app::lan_service::send_campaign_control(
                state,
                &peers,
                Signal::NarrativeAbort {
                    boundary: point.boundary,
                    tick: point.tick,
                },
            );
        }
        App::finish_fullscreen_movie(state);
        App::return_disconnected_to_main_menu(state);
        App::open_shell_notice(state, crate::i18n::tr("VERA:CampaignNarrativeTimeout"));
        return;
    }
    let ready = state.frontend.fullscreen_movie.is_none()
        && sync.clips.is_empty()
        && !sync.radar_playing
        && !chrono
        && (!barrier.timed || presentation.scenario_pause.elapsed(wall_ms));
    if ready && !barrier.sent_ready {
        let sent = if host {
            sync.record_ready(local, point, playing);
            true
        } else if let Some(host_source) = host_source {
            crate::app::lan_service::send_campaign_control(
                state,
                &[host_source],
                Signal::NarrativeReady {
                    boundary: point.boundary,
                    tick: point.tick,
                },
            )
            .is_some()
        } else {
            false
        };
        if let Some(barrier) = state
            .match_state
            .match_presentation
            .narrative_sync
            .barrier
            .as_mut()
        {
            barrier.sent_ready = sent;
        }
    }
    let sync = &state.match_state.match_presentation.narrative_sync;
    if host {
        let live = state.match_state.live_network.as_ref();
        let ordered = live.is_some_and(|live| live.uses_sequenced_lockstep());
        let delivered = sync
            .barrier
            .as_ref()
            .and_then(|barrier| barrier.release_batch)
            .is_some_and(|batch| live.is_some_and(|live| live.global().batch_delivered(batch)));
        match sync.host_release(delivered) {
            HostRelease::Wait => {}
            HostRelease::Complete => release(state, wall_ms),
            HostRelease::Send => {
                if let Some(CampaignControlSend::Queued(batch)) =
                    crate::app::lan_service::send_campaign_control(
                        state,
                        &peers,
                        Signal::NarrativeRelease {
                            boundary: point.boundary,
                            tick: point.tick,
                        },
                    )
                {
                    // The reliable Release must reach every playing peer
                    // before the ordered relay starts sealing again.
                    if ordered && !peers.is_empty() {
                        if let Some(barrier) = state
                            .match_state
                            .match_presentation
                            .narrative_sync
                            .barrier
                            .as_mut()
                        {
                            barrier.release_batch = Some(batch);
                        }
                    } else {
                        release(state, wall_ms);
                    }
                }
            }
        }
    } else if ready && sync.release == Some(point) {
        release(state, wall_ms);
    }
}

fn release(state: &mut AppState, wall_ms: u64) {
    let sync = &mut state.match_state.match_presentation.narrative_sync;
    let Some(barrier) = sync.barrier.take() else {
        return;
    };
    log::info!("Campaign hold {} released at tick {}", barrier.point.boundary, barrier.point.tick);
    sync.radar_playing = false;
    sync.completed = barrier.point.boundary;
    sync.skip = SkipBallot::default();
    sync.ready.clear();
    sync.release = None;
    sync.aborted = None;
    sync.clips.clear();
    sync.last_chrono_step = None;
    if barrier.movie_pause {
        scenario_pause::apply_service(state, ScenarioServiceInput::Resume);
    }
    if barrier.timed {
        scenario_pause::apply_service(state, ScenarioServiceInput::ExpireTimedPause);
    }
    if let Some(live) = state.match_state.live_network.as_mut() {
        live.set_narrative_hold(None);
    }
    scenario_pause::resume(state, wall_ms);
    state.platform.frame_pacer.reanchor(wall_ms);
    state.platform.window.request_redraw();
}

#[cfg(all(test, tests_app_match))]
mod tests {
    use super::*;

    #[test]
    fn skip_ballot_counts_only_current_players_once_and_never_a_tie() {
        let p = Point {
            boundary: 1,
            tick: 0,
        };
        for n in 1..=5 {
            let players = (0..n).collect::<Vec<_>>();
            let mut ballot = SkipBallot::default();
            ballot.record(12, p, &players);
            ballot.record(
                0,
                Point {
                    boundary: 1,
                    tick: 99,
                },
                &players,
            );
            assert_eq!(ballot.count(p, &players), 0);
            for id in 0..n {
                ballot.record(id, p, &players);
                ballot.record(id, p, &players);
                let count = ballot.count(p, &players);
                assert_eq!(count, id + 1);
                ballot.report(p, count, n);
                ballot.report(p, 1, n);
                ballot.report(p, n + 1, n);
                assert_eq!(ballot.votes(p), count);
                assert_eq!(ballot.votes(p) >= n / 2 + 1, 2 * count > n);
                assert_eq!(
                    ballot.votes(Point {
                        boundary: 2,
                        tick: 0
                    }),
                    0
                );
            }
        }
    }

    #[test]
    fn a_running_scenario_movie_preserves_only_its_active_narrative_service() {
        let mut sync = NarrativeSync::default();
        sync.clips.push_back(Clip::Fullscreen(0));
        assert!(
            sync.pending(),
            "routing the stage result must wait for a queued clip"
        );
        assert!(!sync.owns_fullscreen(Some(&MovieReturn::RunningScenario)));
        sync.barrier = Some(Barrier {
            point: Point {
                boundary: 1,
                tick: 2,
            },
            playing_sources: vec![0],
            deadline_ms: HOLD_TIMEOUT_MS,
            movie_pause: true,
            radar_only: false,
            timed: false,
            sent_ready: false,
            release_batch: None,
        });
        assert!(sync.owns_fullscreen(Some(&MovieReturn::RunningScenario)));
        assert!(!sync.owns_fullscreen(Some(&MovieReturn::StartupIntro)));
    }

    #[test]
    fn all01_radar_vote_cannot_bypass_ready_or_consume_other_media() {
        let point = Point { boundary: 2, tick: 28_322 };
        let mut sync = NarrativeSync {
            completed: 1,
            radar_playing: true,
            barrier: Some(Barrier {
                point,
                playing_sources: vec![0, 1],
                deadline_ms: HOLD_TIMEOUT_MS,
                movie_pause: true,
                radar_only: true,
                timed: false,
                sent_ready: false,
                release_batch: None,
            }),
            ..Default::default()
        };
        sync.clips.push_back(Clip::Radar(3));
        sync.clips.push_back(Clip::Fullscreen(4));
        sync.skip.report(point, 1, 2);
        assert!(!sync.accept_skip(point));
        assert!(!sync.skip_radar());
        sync.skip.report(point, 2, 2);
        assert!(sync.accept_skip(point));
        assert!(sync.skip_radar());
        assert!(!sync.accept_skip(point));
        assert!(matches!(sync.clips.front(), Some(Clip::Fullscreen(4))));
        sync.record_ready(0, point, &[0, 1]);
        assert!(matches!(sync.host_release(false), HostRelease::Wait));
        sync.record_ready(1, point, &[0, 1]);
        assert!(matches!(sync.host_release(false), HostRelease::Send));
        assert!(sync.pending());
    }

    #[test]
    fn a_watcher_and_a_receipt_from_the_wrong_tick_cannot_release_the_players() {
        let point = Point {
            boundary: 1,
            tick: 31,
        };
        let barrier = Barrier {
            point,
            playing_sources: vec![0, 1],
            deadline_ms: HOLD_TIMEOUT_MS,
            movie_pause: true,
            radar_only: false,
            timed: false,
            sent_ready: false,
            release_batch: None,
        };
        let mut sync = NarrativeSync::default();
        sync.record_ready(0, point, &barrier.playing_sources);
        sync.record_ready(1, Point { tick: 32, ..point }, &barrier.playing_sources);
        sync.record_ready(2, point, &barrier.playing_sources);
        assert!(!sync.ready.contains_key(&2));
        assert!(!sync.all_ready(&barrier));
        sync.record_ready(1, point, &barrier.playing_sources);
        assert!(sync.all_ready(&barrier));
        sync.barrier = Some(barrier);
        assert!(matches!(sync.host_release(true), HostRelease::Send));
        let release = crate::net::global::GlobalChannel::new(
            Default::default(),
            crate::net::reliable::RetryTiming::LAN_GUEST_COMPLETED_GLOBAL,
        )
        .send_reliable_batch(b"", &[])
        .unwrap();
        sync.barrier.as_mut().unwrap().release_batch = Some(release);
        assert!(matches!(sync.host_release(false), HostRelease::Wait));
        assert!(matches!(sync.host_release(true), HostRelease::Complete));
    }
}
