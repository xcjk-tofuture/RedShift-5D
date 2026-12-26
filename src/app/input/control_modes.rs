//! Offline control presets and the UI's one-shot AI order targeting.

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::{camera, camera_3d, entity_pick, messages};
use crate::app::AppState;
use crate::app::match_runtime::sim_host::SimWrite;
use crate::app::match_runtime::sim_tick::screen_point_to_world_cell;
use crate::sim::command::Command;
use crate::sim::world::{RtsAiTier, RtsDirective, RtsTarget};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PlayMode {
    #[default]
    Manual,
    Cooperative,
    Observer,
}

impl PlayMode {
    pub(crate) fn controls_unit(self) -> bool {
        self != Self::Observer
    }
}

/// The six AI directives, in Alt+1..6 order. `RallyForce` is a cooperative
/// order only: Observer mode hides it and refuses its shortcut.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AiOrder {
    Normal,
    ActiveDefense,
    PlannedAttack,
    PrecisionStrike,
    Occupy,
    RallyForce,
}

impl AiOrder {
    pub(crate) const ALL: [Self; 6] = [
        Self::Normal,
        Self::ActiveDefense,
        Self::PlannedAttack,
        Self::PrecisionStrike,
        Self::Occupy,
        Self::RallyForce,
    ];

    pub(crate) const fn shortcut_label(self) -> &'static str {
        match self {
            Self::Normal => "ALT+1",
            Self::ActiveDefense => "ALT+2",
            Self::PlannedAttack => "ALT+3",
            Self::PrecisionStrike => "ALT+4",
            Self::Occupy => "ALT+5",
            Self::RallyForce => "ALT+6",
        }
    }
}

/// The Alt+1..6 chord for an AI tactical order. Bare digits and Ctrl/Shift
/// chords remain with control groups and stock hotkeys.
pub(super) fn ai_order_shortcut(
    key: KeyCode,
    alt: bool,
    ctrl: bool,
    shift: bool,
) -> Option<AiOrder> {
    if !alt || ctrl || shift {
        return None;
    }
    match key {
        KeyCode::Digit1 => Some(AiOrder::Normal),
        KeyCode::Digit2 => Some(AiOrder::ActiveDefense),
        KeyCode::Digit3 => Some(AiOrder::PlannedAttack),
        KeyCode::Digit4 => Some(AiOrder::PrecisionStrike),
        KeyCode::Digit5 => Some(AiOrder::Occupy),
        KeyCode::Digit6 => Some(AiOrder::RallyForce),
        _ => None,
    }
}

/// Whether an order exists in the current play mode. Observer commands no
/// unit and therefore has no "rally the troops" option.
fn order_allowed_in_mode(order: AiOrder, controls_unit: bool) -> bool {
    controls_unit || order != AiOrder::RallyForce
}

pub(super) fn handle_order_shortcut(state: &mut AppState, key: KeyCode) -> bool {
    let modifiers = state.match_state.input.hotkey_modifiers;
    let Some(order) = ai_order_shortcut(
        key,
        modifiers.alt_key(),
        modifiers.control_key(),
        modifiers.shift_key(),
    ) else {
        return false;
    };
    if state.match_state.paused() {
        return false;
    }
    if !order_allowed_in_mode(order, play_mode(state).controls_unit()) {
        return false;
    }
    issue_ai_order(state, order)
}

#[derive(Clone, Copy)]
struct PendingOrder {
    order: AiOrder,
    previous_mouselook: bool,
    left_pressed_in_battlefield: bool,
}

impl PendingOrder {
    /// Take the pointer for beacon placement. Whatever pointer lock the mode
    /// was in (FPS mouselook, its OS counterpart, or a free RTS cursor) is
    /// remembered and restored by [`Self::restore_pointer`]. `rts_view_locked`
    /// is a camera-only lock and is deliberately left alone.
    fn capture(order: AiOrder, cam: &mut camera_3d::Camera3DState) -> Self {
        let previous_mouselook = cam.fps_free_cursor_look;
        cam.fps_free_cursor_look = false;
        cam.clear_drag();
        Self {
            order,
            previous_mouselook,
            left_pressed_in_battlefield: false,
        }
    }

    fn restore_pointer(self, cam: &mut camera_3d::Camera3DState) {
        cam.fps_free_cursor_look = self.previous_mouselook;
    }
}

#[derive(Default)]
pub(crate) struct ControlModeState {
    mode: PlayMode,
    // An FPS pilot can retire their controls without surrendering the
    // operator's house. Cleared with all other inputs on world replacement.
    pilot_observing: bool,
    pending: Option<PendingOrder>,
    pressed_order: Option<AiOrder>,
    /// A left press swallowed by the FPS PiP HUD, so only its own release is
    /// swallowed with it and a battlefield drag's release still reaches the
    /// tactical handler.
    pressed_hud: bool,
    pressed_crew_swap: bool,
}

/// How an AI order button reads: a pending pick beats the issued directive,
/// which beats hover, which beats idle. Rendering only maps this to colours
/// and borders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AiOrderVisual {
    Pending,
    Active,
    Hovered,
    Idle,
}

pub(crate) fn order_visual(
    order: AiOrder,
    pending: Option<AiOrder>,
    active: Option<AiOrder>,
    hovered: Option<AiOrder>,
) -> AiOrderVisual {
    if pending == Some(order) {
        AiOrderVisual::Pending
    } else if active == Some(order) {
        AiOrderVisual::Active
    } else if hovered == Some(order) {
        AiOrderVisual::Hovered
    } else {
        AiOrderVisual::Idle
    }
}

pub(crate) fn network_crew(state: &AppState) -> bool {
    state.match_state.session_mode().is_network()
        && state.match_state.sim_runtime.presentation()
            .is_some_and(|rt| rt.simulation.network_crew_active())
}

pub(crate) fn pilot_observing(state: &AppState) -> bool {
    state.match_state.input.control_mode.pilot_observing
}

// The pilot map borrows the commander's HUD, never their production privileges.
// Keep the local guard while the simulation snapshot is between frames.
pub(crate) fn production_read_only(state: &AppState) -> bool {
    state.match_state.input.camera_3d.pilot_map
        || pilot_observing(state)
        || pilot_source(state).is_some()
        || standby_source(state).is_some()
}

pub(crate) fn standby_source(state: &AppState) -> Option<i8> {
    if !state.match_state.session_mode().is_network()
        || state.match_state.match_diagnostics.is_replay_playback()
    {
        return None;
    }
    state
        .match_state
        .sim_runtime
        .presentation()?
        .simulation
        .network_local_standby_source()
}

/// Top-center online crew role-swap HUD pill geometry, summary, clickable action, and label.
pub(crate) fn crew_swap_button(
    state: &AppState,
) -> Option<(
    [f32; 4],
    crate::sim::world::CrewHouseSummary,
    Option<crate::sim::command::CrewRoleSwapAction>,
    String,
)> {
    use crate::sim::command::CrewRoleSwapAction;
    use crate::sim::world::LocalCrewRole;
    if !state.match_state.session_mode().is_network()
        || state.match_state.match_presentation.in_game_menu.is_open()
        || state.match_state.match_diagnostics.is_replay_playback()
    {
        return None;
    }
    let summary = state
        .match_state
        .sim_runtime
        .presentation()?
        .simulation
        .local_crew_role_summary()?;
    let (action, label) = match summary.local_role {
        LocalCrewRole::Rts => (
            summary.can_yield_rts.then_some(CrewRoleSwapAction::YieldRtsToAi),
            format!(
                "RTS指挥 | FPS {}/{} | [F11 让出RTS(AI代理)]",
                summary.fps_count, summary.max_fps
            ),
        ),
        LocalCrewRole::Fps if summary.can_claim_rts => (
            Some(CrewRoleSwapAction::ClaimAiRts),
            format!(
                "FPS直控 | RTS:AI代理 | FPS {}/{} | [F11 接管RTS]",
                summary.fps_count, summary.max_fps
            ),
        ),
        LocalCrewRole::Fps => (
            None,
            format!(
                "FPS直控 | RTS:玩家 | FPS {}/{}",
                summary.fps_count, summary.max_fps
            ),
        ),
        LocalCrewRole::Standby if summary.can_claim_rts => (
            Some(CrewRoleSwapAction::ClaimAiRts),
            format!(
                "候补 | RTS:AI代理 | FPS {}/{} | [F11 接管RTS]",
                summary.fps_count, summary.max_fps
            ),
        ),
        LocalCrewRole::Standby if summary.can_claim_fps => (
            Some(CrewRoleSwapAction::ClaimFps),
            format!(
                "候补 | FPS有空位 | FPS {}/{} | [F11 进入FPS]",
                summary.fps_count, summary.max_fps
            ),
        ),
        LocalCrewRole::Standby => (
            None,
            format!(
                "候补 | RTS:玩家 | FPS {}/{}",
                summary.fps_count, summary.max_fps
            ),
        ),
    };
    let (vx, vy, vw, vh) = camera::tactical_viewport_px(state);
    if vw < 260 || vh < 80 {
        return None;
    }
    let width = (vw as f32 * 0.42).clamp(240.0, 390.0);
    let height = 26.0;
    let left = vx as f32 + (vw as f32 - width) * 0.5;
    let top = vy as f32 + 10.0;
    Some(([left, top, left + width, top + height], summary, action, label))
}

pub(crate) fn crew_swap_hovered(state: &AppState) -> bool {
    if state.match_state.input.camera_3d.fps_pointer_captured() {
        return false;
    }
    crew_swap_button(state)
        .is_some_and(|(bounds, _, action, _)| action.is_some() && contains(bounds, state.cursor_position()))
}

/// Queue an ordered in-match role swap (`F11` or HUD button click).
pub(crate) fn request_crew_role_swap(state: &mut AppState) -> bool {
    use crate::sim::command::CrewRoleSwapAction;
    if !state.match_state.session_mode().is_network()
        || state.match_state.paused()
        || state.match_state.match_diagnostics.is_replay_playback()
    {
        return false;
    }
    let Some((_, _, action, _)) = crew_swap_button(state) else {
        return false;
    };
    let Some(action) = action else {
        crate::app::input::messages::post_relay_notice(
            state,
            "当前 RTS 席位由玩家控制，需对方按 F11 让出（转为 AI 代理）后方可接管",
        );
        return true;
    };
    if super::commands::schedule_crew_role_swap(state, action).is_none() {
        crate::app::input::messages::post_relay_notice(state, "换位请求暂未入队，请稍后重试");
        return false;
    }
    let notice = match action {
        CrewRoleSwapAction::YieldRtsToAi => "已提交换位请求：让出 RTS（AI 代理接管）...",
        CrewRoleSwapAction::ClaimAiRts => "已提交换位请求：接管 RTS（替换 AI）...",
        CrewRoleSwapAction::ClaimFps => "已提交换位请求：进入 FPS 直控位...",
    };
    crate::app::input::messages::post_relay_notice(state, notice);
    true
}

pub(crate) fn pilot_sidebar_action(action: &crate::ui::sidebar::SidebarAction) -> bool {
    use crate::ui::sidebar::SidebarAction;
    matches!(action, SidebarAction::None | SidebarAction::OpenPauseMenu
        | SidebarAction::OpenDiplomacy | SidebarAction::Deploy)
}

pub(crate) fn observe_as_pilot(state: &mut AppState) -> bool {
    if pilot_source(state).is_none() {
        return false;
    }
    // Always submit the release, including when a pending possession has
    // not reached this client yet. Keep control if the queue refuses it.
    let Some(owner) = super::commands::preferred_command_owner(state) else {
        return false;
    };
    if super::commands::schedule_fps_possess(state, &owner, None).is_none() {
        return false;
    }
    cancel_pending_order(state);
    let input = &mut state.match_state.input;
    input.control_mode.pilot_observing = true;
    input.keys_held.clear();
    input.planning.reset();
    input.formation_line.clear_key();
    input.tactical_mouse.cancel_mouse_drag();
    input.tactical_mouse.release();
    input.follow_target = None;
    input.cancel_building_placement();
    super::dispatch::queue_selection_snapshot_command(state, Vec::new(), false);
    camera_3d::reset_pilot_for_observation(state);
    true
}

pub(crate) fn pilot_source(state: &AppState) -> Option<i8> {
    if pilot_observing(state) || !state.match_state.session_mode().is_network()
        || state.match_state.match_diagnostics.is_replay_playback()
    {
        return None;
    }
    state.match_state.sim_runtime.presentation()?.simulation.network_local_fps_source()
}

pub(crate) fn play_mode(state: &AppState) -> PlayMode {
    if pilot_observing(state) {
        PlayMode::Observer
    } else if network_crew(state) {
        PlayMode::Cooperative
    } else {
        state.match_state.input.control_mode.mode
    }
}

pub(crate) fn modes_available(state: &AppState) -> bool {
    state.match_state.live_network.is_none()
        && !state.match_state.match_diagnostics.is_replay_playback()
        && state
            .match_state
            .sim_runtime
            .presentation()
            .is_some_and(|runtime| runtime.simulation.player_rts_delegation_available())
}

pub(crate) fn rts_delegated(state: &AppState) -> bool {
    state
        .match_state
        .sim_runtime
        .presentation()
        .is_some_and(|runtime| runtime.simulation.player_rts_delegated())
}

/// A campaign can accept squad orders while the player runs the base.
/// Use the same gate for the HUD, Alt shortcuts and target confirmation.
fn orders_available(state: &AppState) -> bool {
    state.match_state.live_network.is_none()
        && !state.match_state.match_diagnostics.is_replay_playback()
        && !super::campaign_input::is_locked(state)
        && state
            .match_state
            .sim_runtime
            .presentation()
            .is_some_and(|runtime| runtime.simulation.player_rts_orders_available())
}

/// Orders drawn and clickable in the current play mode: all six while a unit
/// is controlled, the first five in Observer (no `RallyForce`).
fn visible_orders_for(controls_unit: bool) -> &'static [AiOrder] {
    if controls_unit {
        &AiOrder::ALL
    } else {
        &AiOrder::ALL[..5]
    }
}

pub(crate) fn visible_orders(state: &AppState) -> &'static [AiOrder] {
    visible_orders_for(play_mode(state).controls_unit())
}

fn order_for_directive(directive: RtsDirective) -> AiOrder {
    match directive {
        RtsDirective::Normal => AiOrder::Normal,
        RtsDirective::ActiveDefense => AiOrder::ActiveDefense,
        RtsDirective::PlannedAttack => AiOrder::PlannedAttack,
        RtsDirective::PrecisionStrike(_) => AiOrder::PrecisionStrike,
        RtsDirective::Occupy(_) => AiOrder::Occupy,
        RtsDirective::RallyForce(_) => AiOrder::RallyForce,
    }
}

pub(crate) fn active_ai_order(state: &AppState) -> Option<AiOrder> {
    let (directive, _, _) = state
        .match_state
        .sim_runtime
        .frame()?
        .player_rts_effective_target()?;
    Some(order_for_directive(directive))
}

pub(crate) fn pending_ai_order(state: &AppState) -> Option<AiOrder> {
    state
        .match_state
        .input
        .control_mode
        .pending
        .map(|order| order.order)
}

/// FPS PiP buttons: two columns, at most three rows, filled with exactly the
/// orders visible in the current mode (five in Observer, so no sixth button is
/// drawn there).
pub(crate) fn fps_order_buttons(
    radar: camera_3d::FpsPipHudLayout,
    orders: &[AiOrder],
) -> Vec<(AiOrder, [f32; 4])> {
    let gap = (4.0 * radar.scale).round().max(2.0);
    let height = ((radar.rad_h - 2.0 * gap) / 3.0).floor();
    let width = (76.0 * radar.scale).round();
    let base_x = radar.rad_x1 + gap * 2.0;
    orders
        .iter()
        .enumerate()
        .map(|(index, &order)| {
            let row = (index / 2) as f32;
            let col = (index % 2) as f32;
            let x0 = base_x + col * (width + gap);
            let y0 = radar.rad_y0 + row * (height + gap);
            (order, [x0, y0, x0 + width, y0 + height])
        })
        .collect()
}

/// Shared layout for the 2D/3D bottom strip and the FPS PiP grid, with the
/// number of cells following the orders actually visible.
fn order_button_layout(
    orders: &[AiOrder],
    viewport: (u32, u32, u32, u32),
    fps_active: bool,
) -> Option<Vec<(AiOrder, [f32; 4])>> {
    if orders.is_empty() {
        return None;
    }
    let (x, y, w, h) = viewport;
    if fps_active {
        let radar = camera_3d::fps_pip_hud_layout([x, y, w, h]);
        let buttons = fps_order_buttons(radar, orders);
        let fits = buttons.iter().all(|(_, [_x0, y0, x1, y1])| {
            *x1 <= (x + w) as f32 && *y0 >= y as f32 && *y1 <= (y + h) as f32
        });
        return fits.then_some(buttons);
    }
    let count = orders.len() as f32;
    let gap = 4.0;
    let left = x as f32 + 8.0;
    let bottom = (y + h) as f32 - 8.0;
    let width = ((w as f32 - 16.0 - (count - 1.0) * gap) / count).min(64.0);
    if width < 30.0 || h < 60 {
        return None;
    }
    Some(
        orders
            .iter()
            .enumerate()
            .map(|(i, &order)| {
                let x = left + i as f32 * (width + gap);
                (order, [x, bottom - 46.0, x + width, bottom])
            })
            .collect(),
    )
}

pub(crate) fn order_buttons(state: &AppState) -> Option<Vec<(AiOrder, [f32; 4])>> {
    if state.match_state.match_presentation.in_game_menu.is_open() || !orders_available(state) {
        return None;
    }
    let camera = &state.match_state.input.camera_3d;
    order_button_layout(
        visible_orders(state),
        camera::tactical_viewport_px(state),
        camera.enabled && camera.fps_active,
    )
}

fn contains([x0, y0, x1, y1]: [f32; 4], (x, y): (f32, f32)) -> bool {
    x >= x0 && y >= y0 && x < x1 && y < y1
}

fn order_button_at(buttons: &[(AiOrder, [f32; 4])], point: (f32, f32)) -> Option<AiOrder> {
    buttons
        .iter()
        .find_map(|&(order, bounds)| contains(bounds, point).then_some(order))
}

pub(crate) fn pointed_order(state: &AppState) -> Option<AiOrder> {
    if state.match_state.input.camera_3d.fps_pointer_captured() {
        return None;
    }
    order_button_at(&order_buttons(state)?, state.cursor_position())
}

/// Whether the pointer is over an FPS PiP HUD element that owns its clicks:
/// the minimap aperture, the unit info card above it, or the compact
/// `[M] RADAR` hint that replaces them while the radar is hidden. It returns
/// false while FPS mouselook owns the pointer (the cursor is then the
/// crosshair, not a free pointer).
fn fps_hud_blocks_pointer(state: &AppState) -> bool {
    let cam = &state.match_state.input.camera_3d;
    if !(cam.enabled && cam.fps_active) || cam.fps_pointer_captured() {
        return false;
    }
    let (x, y, w, h) = camera::tactical_viewport_px(state);
    let point = state.cursor_position();
    if cam.fps_hud_radar_visible {
        let radar = camera_3d::fps_pip_hud_layout([x, y, w, h]);
        contains(
            [radar.rad_x0, radar.card_y0, radar.rad_x1, radar.rad_y1],
            point,
        )
    } else {
        // `view_3d_hud`'s compact `[M] RADAR` hint at the bottom-left.
        let px0 = x as f32 + 14.0;
        let py1 = (y + h) as f32 - 12.0;
        contains([px0, py1 - 20.0, px0 + 82.0, py1], point)
    }
}

/// The one gate a beacon target click passes: a pending pick, a free pointer
/// (FPS mouselook unlocked), the battlefield (never the sidebar or minimap)
/// and no HUD element under the pointer. Anything else is a refusal, not a
/// world pick.
fn pending_targeting_ready(
    pending: bool,
    pointer_captured: bool,
    over_battlefield: bool,
    over_hud: bool,
) -> bool {
    pending && !pointer_captured && over_battlefield && !over_hud
}

pub(super) fn targeting_battlefield(state: &AppState) -> bool {
    if state.match_state.match_presentation.in_game_menu.is_open() || state.match_state.paused() {
        return false;
    }
    let cam = &state.match_state.input.camera_3d;
    pending_targeting_ready(
        pending_ai_order(state).is_some(),
        cam.fps_pointer_captured(),
        camera::cursor_over_battlefield(state),
        pointed_order(state).is_some() || fps_hud_blocks_pointer(state),
    )
}

pub(super) fn hud_mouse(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    let pointed = pointed_order(state);
    let over_fps_hud = fps_hud_blocks_pointer(state);
    if button == MouseButton::Right {
        // Right-click on an order button or the PiP HUD is the cancel gesture
        // while picking, and never reaches the battlefield as a world order.
        if pointed.is_some() || over_fps_hud {
            if !pressed {
                cancel_pending_order(state);
            }
            return true;
        }
        return false;
    }
    if button != MouseButton::Left {
        return false;
    }
    let over_crew_swap = crew_swap_hovered(state);
    let control = &mut state.match_state.input.control_mode;
    if pressed {
        control.pressed_crew_swap = over_crew_swap;
        control.pressed_order = pointed;
        control.pressed_hud = pointed.is_none() && !over_crew_swap && over_fps_hud;
        if pointed.is_some()
            && let Some(pending) = &mut control.pending
        {
            pending.left_pressed_in_battlefield = false;
        }
        return over_crew_swap || pointed.is_some() || control.pressed_hud;
    }
    if std::mem::take(&mut control.pressed_crew_swap) {
        if over_crew_swap {
            request_crew_role_swap(state);
        }
        return true;
    }
    if let Some(previous) = control.pressed_order.take() {
        if pointed == Some(previous) {
            if resolve_hud_button_click(pending_ai_order(state), previous)
                == HudClickAction::CancelPending
            {
                cancel_pending_order(state);
            } else {
                issue_ai_order(state, previous);
            }
        }
        return true;
    }
    // Only the release that pairs with a HUD press is swallowed; a battlefield
    // drag that ends over the HUD still finishes in the tactical handler.
    std::mem::take(&mut control.pressed_hud)
}

pub(crate) fn set_play_mode(state: &mut AppState, mode: PlayMode) -> bool {
    let previous = play_mode(state);
    if !modes_available(state) {
        return false;
    }
    if previous == mode {
        return true;
    }
    let delegate_base = mode == PlayMode::Observer
        || (mode == PlayMode::Cooperative && !is_campaign_scenario(state));
    if !set_rts_delegated(state, mode, delegate_base) {
        return false;
    }
    state.match_state.input.control_mode.mode = mode;
    if !mode.controls_unit() {
        // Observer has no RallyForce button or shortcut. `set_rts_delegated`
        // already clears the directive, but also drop a stale rally pick and
        // any surviving rally directive so it cannot resume invisibly.
        if pending_ai_order(state) == Some(AiOrder::RallyForce) {
            cancel_pending_order(state);
        }
        if active_ai_order(state) == Some(AiOrder::RallyForce)
            && let Some(runtime) = state
                .match_state
                .sim_runtime
                .write_sim(SimWrite::Command)
        {
            runtime
                .simulation
                .set_player_rts_directive(RtsDirective::Normal);
        }
    }
    camera_3d::apply_play_mode(state, previous);
    let msg = match mode {
        PlayMode::Manual => "已切换为手动 RTS 模式",
        PlayMode::Cooperative if !delegate_base => {
            "战役协作模式下按 Alt+1～6 指挥部队。基地由你管理，按 ESC 可开启 AI 托管。"
        }
        PlayMode::Cooperative => "已切换为协作模式 (AI 代理管理 RTS，ESC 可自由开关与调等级)",
        PlayMode::Observer => "已切换为自动模式 (AI 全面托管，按 V/E 可附身单位实时观战，F5/右键切视角)",
    };
    crate::app::input::messages::post_selection_navigation_text(state, msg);
    true
}

/// Default campaign scenarios to Cooperative mode with manual RTS (AI delegation off).
/// The player can freely toggle AI RTS delegation and AI skill tier in the ESC menu.
pub(crate) fn apply_campaign_default_mode(state: &mut AppState) {
    if state.match_state.match_diagnostics.is_replay_playback() || !modes_available(state) {
        return;
    }
    if !is_campaign_scenario(state) {
        return;
    }
    let previous = play_mode(state);
    if !set_rts_delegated(state, PlayMode::Cooperative, false) {
        return;
    }
    state.match_state.input.control_mode.mode = PlayMode::Cooperative;
    camera_3d::apply_play_mode(state, previous);
    crate::app::input::messages::post_selection_navigation_text(
        state,
        "战役协作模式下按 Alt+1～6 指挥部队。基地由你管理，按 ESC 可开启 AI 托管。",
    );
}

pub(crate) fn rts_ai_tier(state: &AppState) -> RtsAiTier {
    state
        .match_state
        .sim_runtime
        .presentation()
        .map_or(RtsAiTier::Pro, |runtime| {
            runtime.simulation.player_rts_ai_tier()
        })
}

pub(crate) fn cycle_rts_ai_tier(state: &mut AppState) -> bool {
    if !modes_available(state)
        || !matches!(play_mode(state), PlayMode::Cooperative | PlayMode::Observer)
    {
        return false;
    }
    let updated = state
        .match_state
        .sim_runtime
        .write_sim(SimWrite::Command)
        .and_then(|runtime| runtime.simulation.cycle_player_rts_ai_tier());
    if let Some(tier) = updated {
        let msg = match tier {
            RtsAiTier::Novice => "AI 等级已切换：新手（基础自动推进）",
            RtsAiTier::Standard => "AI 等级已切换：普通（阵型集火 + 碉堡/驻扎/超武）",
            RtsAiTier::Pro => "AI 等级已切换：专业（全微操：残血拉扯 + 反心控 + 磁电摔砸）",
        };
        crate::app::input::messages::post_selection_navigation_text(state, msg);
        state.platform.window.request_redraw();
        true
    } else {
        false
    }
}

pub(crate) fn toggle_rts_control(state: &mut AppState) -> bool {
    if !(modes_available(state) && play_mode(state) == PlayMode::Cooperative) {
        return false;
    }
    let next_delegated = !rts_delegated(state);
    if set_rts_delegated(state, PlayMode::Cooperative, next_delegated) {
        let msg = if next_delegated {
            if is_campaign_scenario(state) {
                "已开启战役辅助 AI（自动发展与防守，不擅自进攻/卖建筑/放超武，Alt+1～6 指挥）"
            } else {
                "已开启 AI 代理管理 RTS"
            }
        } else if is_campaign_scenario(state) {
            "已关闭战役基地托管（切回手动基地 + Alt+1～6 快捷指挥）"
        } else {
            "已关闭 AI 代理，切回手动 RTS"
        };
        crate::app::input::messages::post_selection_navigation_text(state, msg);
        true
    } else {
        false
    }
}

fn set_rts_delegated(state: &mut AppState, mode: PlayMode, delegated: bool) -> bool {
    let quick_orders = !delegated && mode == PlayMode::Cooperative && is_campaign_scenario(state);
    let accepted = state
        .match_state
        .sim_runtime
        .write_sim(SimWrite::Command)
        .is_some_and(|runtime| {
            let installed = if quick_orders {
                runtime.simulation.enable_campaign_quick_orders()
            } else {
                runtime.simulation.set_player_rts_delegated(delegated)
            };
            if installed {
                runtime.simulation.clear_player_rts_directive();
                true
            } else {
                false
            }
        });
    if accepted {
        cancel_pending_order(state);
        state.match_state.input.control_mode.pressed_order = None;
        state.match_state.input.control_mode.pressed_hud = false;
        if delegated {
            state.match_state.input.cancel_building_placement();
            exclude_rts_orders_from_replay(state);
        }
        state.platform.window.request_redraw();
    }
    accepted
}

fn exclude_rts_orders_from_replay(state: &mut AppState) {
    if !state.match_state.match_diagnostics.replay_excluded_by_rts_delegation {
        crate::app::match_runtime::sim_tick::close_replay_segment_for_new_timeline(state);
        state.match_state.match_diagnostics.replay_excluded_by_rts_delegation = true;
    }
}

fn admits_delegated_command(
    payload: &Command,
    controls_unit: bool,
    fps_unit_id: Option<u64>,
) -> bool {
    matches!(
        payload,
        Command::Select { .. }
            | Command::AssignControlGroup { .. }
            | Command::ExitMatch
            | Command::OpenOptions
            | Command::SetGameSpeed { .. }
            | Command::LiveGameSpeed { .. }
            | Command::Destruct
            | Command::CancelPaidSuperWeapon { .. }
            | Command::PlaceProducedMobile { .. }
    ) || matches!(
        payload,
        Command::SynchronizedRecord { record }
            if record.opcode() == crate::sim::command::VERA_FPS_POSSESS_OPCODE
    ) || matches!(payload, Command::Stop { entity_id }
        if controls_unit && fps_unit_id == Some(*entity_id))
}

pub(crate) fn is_campaign_scenario(state: &AppState) -> bool {
    state
        .match_state
        .sim_runtime
        .presentation()
        .is_some_and(|runtime| {
            runtime.simulation.session().game_mode()
                == crate::sim::scenario_session::ScenarioGameMode::Campaign
        })
}

/// Whether the delegated AI currently locks out the player's own RTS commands.
/// In Campaign Cooperative mode, the player can still issue RTS commands directly
/// without losing AI assistance.
pub(crate) fn rts_blocks_player_commands(state: &AppState) -> bool {
    pilot_observing(state) || pilot_source(state).is_some() || standby_source(state).is_some()
        || (rts_delegated(state) && (!is_campaign_scenario(state) || !play_mode(state).controls_unit()))
}

fn observer_command(payload: &Command) -> bool {
    match payload {
        Command::ExitMatch | Command::OpenOptions | Command::Select { .. } => true,
        Command::SynchronizedRecord { record } => {
            record.opcode() == crate::sim::command::VERA_CREW_ROLE_SWAP_OPCODE
        }
        _ => false,
    }
}

fn pilot_command(payload: &Command) -> bool {
    use crate::sim::command::{
        VERA_CREW_ROLE_SWAP_OPCODE, VERA_FPS_INPUT_OPCODE, VERA_FPS_POSSESS_OPCODE,
    };
    match payload {
        Command::ExitMatch | Command::OpenOptions => true,
        Command::SynchronizedRecord { record } => matches!(
            record.opcode(),
            VERA_FPS_POSSESS_OPCODE | VERA_FPS_INPUT_OPCODE | VERA_CREW_ROLE_SWAP_OPCODE
        ),
        _ => false,
    }
}

/// Keep player RTS commands on the existing issue path. Local selection and
/// match controls stay usable while the AI is managing the house.
pub(super) fn admits_player_command(state: &AppState, payload: &Command) -> bool {
    if matches!(
        payload,
        Command::SynchronizedRecord { record }
            if record.opcode() == crate::sim::command::VERA_CREW_ROLE_SWAP_OPCODE
    ) {
        return true;
    }
    if pilot_observing(state) {
        return observer_command(payload);
    }
    if let Some(source) = pilot_source(state) {
        // In F3 tactical map, a network FPS player may ONLY issue tactical orders
        // to the single unit they currently possess — never other RTS units.
        let own_actor_order = payload.pilot_tactical_actor().is_some_and(|actor| {
            state
                .match_state
                .sim_runtime
                .presentation()
                .and_then(|rt| rt.simulation.network_pilot_actor(source))
                == Some(actor)
        });
        return pilot_command(payload)
            || (state.match_state.input.camera_3d.pilot_map
                && (matches!(payload, Command::Select { .. } | Command::MoveFlash { .. })
                    || own_actor_order));
    }
    if !rts_blocks_player_commands(state) {
        return true;
    }
    admits_delegated_command(
        payload,
        play_mode(state).controls_unit(),
        state.match_state.input.camera_3d.fps_unit_id,
    )
}

fn uses_fps_crosshair_targeting(
    mode: PlayMode,
    camera_3d_enabled: bool,
    fps_active: bool,
) -> bool {
    mode == PlayMode::Cooperative && camera_3d_enabled && fps_active
}

fn is_cooperative_fps(state: &AppState) -> bool {
    uses_fps_crosshair_targeting(
        play_mode(state),
        state.match_state.input.camera_3d.enabled,
        state.match_state.input.camera_3d.fps_active,
    )
}

pub(crate) fn issue_ai_order(state: &mut AppState, order: AiOrder) -> bool {
    if !orders_available(state) {
        return false;
    }
    if !order_allowed_in_mode(order, play_mode(state).controls_unit()) {
        return false;
    }
    cancel_pending_order(state);
    match order {
        AiOrder::Normal => apply_directive_with_msg(
            state,
            RtsDirective::Normal,
            "已切换：正常（自主作战）。",
        ),
        AiOrder::ActiveDefense => apply_directive_with_msg(
            state,
            RtsDirective::ActiveDefense,
            "已切换：积极防御（扩大周边防线与主动迎击）。",
        ),
        AiOrder::PlannedAttack => apply_directive_with_msg(
            state,
            RtsDirective::PlannedAttack,
            "已切换：计划攻击（集结战力后推进）。",
        ),
        AiOrder::RallyForce => {
            let rally_msg = if is_campaign_scenario(state) {
                "已下达：集结部队（全军向目标集结协同）。"
            } else {
                "已切换：集结部队（抽调就近小队协同）。"
            };
            // Cooperative FPS possessor first, then selected friendly unit, then crosshair friendly unit.
            if directive_admitted(state, RtsDirective::RallyForce(None)) {
                return apply_directive_with_msg(state, RtsDirective::RallyForce(None), rally_msg);
            }
            if let Some(unit_id) = selected_rally_unit(state) {
                return apply_directive_with_msg(
                    state,
                    RtsDirective::RallyForce(Some(unit_id)),
                    rally_msg,
                );
            }
            if is_cooperative_fps(state) {
                let (entity, _) = camera_3d::pick_fps_crosshair_target(state);
                if let Some(unit_id) = entity
                    && directive_admitted(state, RtsDirective::RallyForce(Some(unit_id)))
                {
                    return apply_directive_with_msg(
                        state,
                        RtsDirective::RallyForce(Some(unit_id)),
                        rally_msg,
                    );
                }
                messages::post_selection_navigation_text(
                    state,
                    "当前未附身或选中/瞄准己方单位，无法集结部队。",
                );
                return false;
            }
            begin_pending_order(state, order)
        }
        // Targeted modes: Cooperative FPS aims along the crosshair without
        // unlocking mouselook; 2D, 3D tactical, and Observer use cursor picking.
        AiOrder::PrecisionStrike | AiOrder::Occupy if is_cooperative_fps(state) => {
            let (entity, cell) = camera_3d::pick_fps_crosshair_target(state);
            let Some(directive) = resolve_pointed_directive(state, order, entity, cell) else {
                messages::post_selection_navigation_text(state, "准星未指向有效目标或区域。");
                return false;
            };
            apply_directive(state, directive)
        }
        AiOrder::PrecisionStrike | AiOrder::Occupy => begin_pending_order(state, order),
    }
}

fn begin_pending_order(state: &mut AppState, order: AiOrder) -> bool {
    // A band, minimap press or formation line already down when the pick
    // starts must not outlive it: the beacon click then owns the button, and
    // its release is consumed by `target_mouse`.
    state.match_state.input.cancel_tactical_drag();
    let pending = PendingOrder::capture(order, &mut state.match_state.input.camera_3d);
    let control = &mut state.match_state.input.control_mode;
    control.pending = Some(pending);
    control.pressed_hud = false;
    let prompt = match order {
        AiOrder::PrecisionStrike => "左键点选敌方单位或区域发起指定攻击，右键取消。",
        AiOrder::Occupy => "左键点选需要占领并固守防线的区域或要地，右键取消。",
        AiOrder::RallyForce => "左键点选集结跟随的己方单位，右键取消。",
        _ => "左键点选目标位置，右键取消。",
    };
    messages::post_selection_navigation_text(state, prompt);
    state.platform.window.request_redraw();
    true
}

fn apply_directive_with_msg(state: &mut AppState, directive: RtsDirective, text: &str) -> bool {
    if !orders_available(state) {
        return false;
    }
    let accepted = state
        .match_state
        .sim_runtime
        .write_sim(SimWrite::Command)
        .is_some_and(|runtime| runtime.simulation.set_player_rts_directive(directive));
    if accepted {
        exclude_rts_orders_from_replay(state);
        messages::post_selection_navigation_text(state, text);
        state.platform.window.request_redraw();
    }
    accepted
}

fn apply_directive(state: &mut AppState, directive: RtsDirective) -> bool {
    let text = match directive {
        RtsDirective::Normal => "已切换：正常（自主作战）。",
        RtsDirective::ActiveDefense => "已切换：积极防御（扩大周边防线与主动迎击）。",
        RtsDirective::PlannedAttack => "已切换：计划攻击（集结战力后推进）。",
        RtsDirective::PrecisionStrike(_) => "已下达：指定攻击。",
        RtsDirective::Occupy(_) => "已下达：区域驻守。",
        RtsDirective::RallyForce(_) => "已切换：集结部队（抽调就近小队协同）。",
    };
    apply_directive_with_msg(state, directive, text)
}

pub(super) fn cancel_pending_order(state: &mut AppState) -> bool {
    let Some(pending) = state.match_state.input.control_mode.pending.take() else {
        return false;
    };
    pending.restore_pointer(&mut state.match_state.input.camera_3d);
    state.platform.window.request_redraw();
    true
}

/// Whether a map cell lies inside a `width` x `height` cell grid. The 2D
/// screen inverse clamps only its low edge, so an off-map click can still
/// name a cell past the right or bottom edge; the beacon pick refuses it.
fn cell_in_bounds(cell: (u16, u16), (width, height): (u16, u16)) -> bool {
    cell.0 < width && cell.1 < height
}

/// The map cell under a screen point when the terrain has it: the gate a 2D
/// rally pick passes before it becomes a directive.
fn terrain_cell(state: &AppState, cell: (u16, u16)) -> Option<(u16, u16)> {
    let terrain = state
        .match_state
        .sim_runtime
        .presentation()?
        .simulation
        .resolved_terrain()?;
    cell_in_bounds(cell, (terrain.width(), terrain.height()))
        .then(|| terrain.cell(cell.0, cell.1).map(|_| cell))
        .flatten()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HudClickAction {
    CancelPending,
    IssueOrder(AiOrder),
}

fn resolve_hud_button_click(pending: Option<AiOrder>, clicked: AiOrder) -> HudClickAction {
    if pending == Some(clicked) {
        HudClickAction::CancelPending
    } else {
        HudClickAction::IssueOrder(clicked)
    }
}

fn selected_rally_unit(state: &AppState) -> Option<u64> {
    let frame = state.match_state.sim_runtime.frame()?;
    frame
        .objects()
        .filter(|actor| actor.selection.is_selected())
        .map(|actor| actor.stable_id())
        .filter(|&id| directive_admitted(state, RtsDirective::RallyForce(Some(id))))
        .min()
}

fn directive_admitted(state: &AppState, directive: RtsDirective) -> bool {
    let Some(runtime) = state.match_state.sim_runtime.presentation() else {
        return false;
    };
    let sim = &runtime.simulation;
    let Some(owner) = sim.player_rts_order_owner_for_preview() else {
        return false;
    };
    let Some(frame) = state.match_state.sim_runtime.frame() else {
        return false;
    };
    let live_object = |id: u64| {
        frame
            .object(id)
            .filter(|obj| obj.is_object_alive() && !obj.in_limbo())
    };
    match directive {
        RtsDirective::Normal | RtsDirective::ActiveDefense | RtsDirective::PlannedAttack => true,
        RtsDirective::PrecisionStrike(RtsTarget::Entity(id)) => {
            live_object(id).is_some_and(|actor| {
                !sim.house_alliances()
                    .is_allied(sim.interner(), owner, actor.owner())
                    && sim
                        .houses()
                        .get(&actor.owner())
                        .is_none_or(|house| !house.multiplay_passive())
            })
        }
        RtsDirective::PrecisionStrike(RtsTarget::Cell { .. })
        | RtsDirective::Occupy(RtsTarget::Cell { .. }) => true,
        RtsDirective::Occupy(RtsTarget::Entity(id)) => live_object(id).is_some(),
        RtsDirective::RallyForce(unit) => unit
            .or_else(|| sim.fps_controlled_entity())
            .is_some_and(|id| live_object(id).is_some()),
    }
}

fn resolve_pointed_directive(
    state: &AppState,
    order: AiOrder,
    entity: Option<u64>,
    cell: Option<(u16, u16)>,
) -> Option<RtsDirective> {
    match order {
        AiOrder::PrecisionStrike => {
            if let Some(id) = entity {
                let directive = RtsDirective::PrecisionStrike(RtsTarget::Entity(id));
                if directive_admitted(state, directive) {
                    return Some(directive);
                }
            }
            cell.and_then(|c| terrain_cell(state, c))
                .map(|(rx, ry)| RtsDirective::PrecisionStrike(RtsTarget::Cell { rx, ry }))
        }
        AiOrder::Occupy => {
            if let Some((rx, ry)) = cell.and_then(|c| terrain_cell(state, c)) {
                return Some(RtsDirective::Occupy(RtsTarget::Cell { rx, ry }));
            }
            entity.and_then(|id| {
                let directive = RtsDirective::Occupy(RtsTarget::Entity(id));
                directive_admitted(state, directive).then_some(directive)
            })
        }
        AiOrder::RallyForce => entity.and_then(|id| {
            let directive = RtsDirective::RallyForce(Some(id));
            directive_admitted(state, directive).then_some(directive)
        }),
        AiOrder::Normal | AiOrder::ActiveDefense | AiOrder::PlannedAttack => None,
    }
}

pub(super) fn target_mouse(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    let Some(pending) = state.match_state.input.control_mode.pending else {
        return false;
    };
    if button == MouseButton::Right {
        if !pressed {
            cancel_pending_order(state);
        }
        return true;
    }
    if button != MouseButton::Left {
        return false;
    }
    let over_battlefield = targeting_battlefield(state);
    if let Some(armed) = state.match_state.input.control_mode.pending.as_mut() {
        armed.left_pressed_in_battlefield = pressed && over_battlefield;
    }
    if pressed || !over_battlefield || !pending.left_pressed_in_battlefield {
        return true;
    }
    let (x, y) = state.cursor_position();
    let entity = if state.match_state.input.camera_3d.enabled {
        camera_3d::pick_entity_id_under_ray(
            state,
            x,
            y,
            (!state.match_state.input.camera_3d.fps_third_person)
                .then_some(state.match_state.input.camera_3d.fps_unit_id)
                .flatten(),
        )
    } else {
        entity_pick::cursor_hover_object(state)
            .and_then(|hover| hover.techno())
            .map(|target| target.stable_id)
    };
    let cell = if state.match_state.input.camera_3d.enabled {
        camera_3d::pick_ground_cell(state, x, y)
    } else {
        Some(screen_point_to_world_cell(state, x, y))
    };
    let directive = resolve_pointed_directive(state, pending.order, entity, cell);
    if directive.is_some_and(|directive| apply_directive(state, directive)) {
        cancel_pending_order(state);
    } else {
        messages::post_selection_navigation_text(state, "目标无效，请重新选择。");
    }
    true
}

#[cfg(all(test, tests_app_input_a_c))]
mod tests {
    use super::*;

    #[test]
    fn order_buttons_fit_to_the_right_of_a_small_minimap() {
        let viewport = [12u32, 32, 480, 420];
        let radar = camera_3d::fps_pip_hud_layout(viewport);
        let buttons = fps_order_buttons(radar, &AiOrder::ALL);
        assert_eq!(
            buttons.iter().map(|(order, _)| *order).collect::<Vec<_>>(),
            AiOrder::ALL.to_vec()
        );
        for (i, (_, [x0, y0, x1, y1])) in buttons.iter().enumerate() {
            assert!(*x0 > radar.rad_x1 && *x1 < (viewport[0] + viewport[2]) as f32);
            assert!(*y0 >= radar.rad_y0 && *y1 <= radar.rad_y1);
            for (j, (_, [ox0, oy0, ox1, oy1])) in buttons.iter().enumerate() {
                if i != j {
                    let disjoint = *x1 <= *ox0 || *ox1 <= *x0 || *y1 <= *oy0 || *oy1 <= *y0;
                    assert!(disjoint, "button {i} overlaps button {j}");
                }
            }
        }
    }

    /// Observer draws only the first five orders; the sixth cell (rally) is
    /// absent from both the FPS grid and the 2D strip, so it cannot be clicked.
    #[test]
    fn observer_layout_has_no_rally_button() {
        let orders = visible_orders_for(false);
        assert_eq!(orders.len(), 5);
        assert_eq!(orders, &AiOrder::ALL[..5]);
        assert!(!orders.contains(&AiOrder::RallyForce));

        let viewport = (0u32, 0, 1024, 768);
        let strip = order_button_layout(orders, viewport, false).expect("2D strip fits");
        assert_eq!(strip.len(), 5);
        assert!(strip.iter().all(|(order, _)| *order != AiOrder::RallyForce));
        for (i, (_, [x0, _, x1, _])) in strip.iter().enumerate() {
            for (j, (_, [ox0, _, ox1, _])) in strip.iter().enumerate() {
                if i != j {
                    assert!(*x1 <= *ox0 || *ox1 <= *x0, "button {i} overlaps {j}");
                }
            }
        }

        let radar = camera_3d::fps_pip_hud_layout([12, 32, 480, 420]);
        let pip = fps_order_buttons(radar, orders);
        assert_eq!(pip.len(), 5);
        assert!(pip.iter().all(|(order, _)| *order != AiOrder::RallyForce));

        let full = order_button_layout(visible_orders_for(true), viewport, false).expect("fits");
        assert_eq!(full.len(), 6);
        assert!(full.iter().any(|(order, _)| *order == AiOrder::RallyForce));
    }

    /// A delegated match takes Alt+1..6 before the retail table, while a bare
    /// digit (control groups) and any Ctrl/Shift chord stay with the stock
    /// hotkeys.
    #[test]
    fn alt_digits_order_without_stealing_control_groups() {
        for (key, order) in [
            (KeyCode::Digit1, AiOrder::Normal),
            (KeyCode::Digit2, AiOrder::ActiveDefense),
            (KeyCode::Digit3, AiOrder::PlannedAttack),
            (KeyCode::Digit4, AiOrder::PrecisionStrike),
            (KeyCode::Digit5, AiOrder::Occupy),
            (KeyCode::Digit6, AiOrder::RallyForce),
        ] {
            assert_eq!(ai_order_shortcut(key, true, false, false), Some(order));
            assert_eq!(ai_order_shortcut(key, false, false, false), None);
            assert_eq!(ai_order_shortcut(key, true, true, false), None);
            assert_eq!(ai_order_shortcut(key, true, false, true), None);
        }
        assert_eq!(ai_order_shortcut(KeyCode::Digit7, true, false, false), None);
        assert_eq!(ai_order_shortcut(KeyCode::KeyQ, true, false, false), None);
    }

    /// Alt+6 resolves to RallyForce everywhere, but the shortcut is refused
    /// when the mode controls no unit (Observer). The ghost-roaming FPS path
    /// also reports no unit to rally instead of opening a pick.
    #[test]
    fn observer_refuses_the_rally_shortcut() {
        let rally = ai_order_shortcut(KeyCode::Digit6, true, false, false);
        assert_eq!(rally, Some(AiOrder::RallyForce));
        assert!(!order_allowed_in_mode(AiOrder::RallyForce, false));
        assert!(order_allowed_in_mode(AiOrder::RallyForce, true));
        for order in AiOrder::ALL {
            assert!(order_allowed_in_mode(order, true));
        }
        for order in visible_orders_for(false) {
            assert!(order_allowed_in_mode(*order, false));
        }
    }

    /// Every directive maps to exactly its own button.
    #[test]
    fn directives_map_to_their_button() {
        assert_eq!(order_for_directive(RtsDirective::Normal), AiOrder::Normal);
        assert_eq!(
            order_for_directive(RtsDirective::ActiveDefense),
            AiOrder::ActiveDefense
        );
        assert_eq!(
            order_for_directive(RtsDirective::PlannedAttack),
            AiOrder::PlannedAttack
        );
        assert_eq!(
            order_for_directive(RtsDirective::PrecisionStrike(RtsTarget::Cell {
                rx: 1,
                ry: 2
            })),
            AiOrder::PrecisionStrike
        );
        assert_eq!(
            order_for_directive(RtsDirective::Occupy(RtsTarget::Entity(7))),
            AiOrder::Occupy
        );
        assert_eq!(
            order_for_directive(RtsDirective::RallyForce(Some(9))),
            AiOrder::RallyForce
        );
    }

    /// A beacon click needs every condition; the minimap, sidebar and FPS PiP
    /// HUD are closed to it even while a pick is waiting.
    #[test]
    fn a_pending_pick_only_targets_the_open_battlefield() {
        assert!(pending_targeting_ready(true, false, true, false));
        assert!(!pending_targeting_ready(false, false, true, false));
        assert!(!pending_targeting_ready(true, true, true, false));
        assert!(!pending_targeting_ready(true, false, false, false));
        assert!(!pending_targeting_ready(true, false, true, true));
    }

    /// The 2D screen inverse clamps only the low edge, so the pick rejects a
    /// cell past the grid's right or bottom edge instead of ordering there.
    #[test]
    fn out_of_bounds_cells_are_refused() {
        assert!(cell_in_bounds((0, 0), (64, 48)));
        assert!(cell_in_bounds((63, 47), (64, 48)));
        assert!(!cell_in_bounds((64, 0), (64, 48)));
        assert!(!cell_in_bounds((0, 48), (64, 48)));
        assert!(!cell_in_bounds((0, 0), (0, 0)));
    }

    /// Hit-testing follows the drawn rectangles: the top/left edges belong to
    /// the button and the bottom/right edges do not, so a click beside the
    /// strip (sidebar, minimap) picks no order.
    #[test]
    fn only_the_drawn_button_rectangles_take_the_click() {
        let buttons: Vec<_> = AiOrder::ALL
            .iter()
            .enumerate()
            .map(|(i, &order)| {
                let x = 10.0 + i as f32 * 70.0;
                (order, [x, 100.0, x + 64.0, 146.0])
            })
            .collect();
        assert_eq!(
            order_button_at(&buttons, (10.0, 100.0)),
            Some(AiOrder::Normal)
        );
        assert_eq!(
            order_button_at(&buttons, (73.9, 145.9)),
            Some(AiOrder::Normal)
        );
        assert_eq!(
            order_button_at(&buttons, (80.0, 120.0)),
            Some(AiOrder::ActiveDefense)
        );
        assert_eq!(
            order_button_at(&buttons, (150.0, 120.0)),
            Some(AiOrder::PlannedAttack)
        );
        assert_eq!(
            order_button_at(&buttons, (360.0, 120.0)),
            Some(AiOrder::RallyForce)
        );
        assert_eq!(order_button_at(&buttons, (74.0, 120.0)), None);
        assert_eq!(order_button_at(&buttons, (500.0, 200.0)), None);
    }

    /// Pending is the pick waiting for its click; active is the directive the
    /// AI is already running. The pick must read first, then the directive.
    #[test]
    fn pending_outranks_active_which_outranks_hover() {
        use AiOrder::{Normal, PrecisionStrike};
        assert_eq!(
            order_visual(
                PrecisionStrike,
                Some(PrecisionStrike),
                Some(PrecisionStrike),
                Some(PrecisionStrike)
            ),
            AiOrderVisual::Pending
        );
        assert_eq!(
            order_visual(PrecisionStrike, None, Some(PrecisionStrike), Some(PrecisionStrike)),
            AiOrderVisual::Active
        );
        assert_eq!(
            order_visual(PrecisionStrike, None, None, Some(PrecisionStrike)),
            AiOrderVisual::Hovered
        );
        assert_eq!(
            order_visual(Normal, Some(Normal), Some(Normal), Some(Normal)),
            AiOrderVisual::Pending
        );
        assert_eq!(
            order_visual(
                PrecisionStrike,
                Some(Normal),
                Some(Normal),
                Some(Normal)
            ),
            AiOrderVisual::Idle
        );
    }

    /// Entering a pick releases FPS mouselook; cancelling puts the previous
    /// lock back, whichever it was, and leaves the camera-only RTS lock alone.
    #[test]
    fn leaving_a_pick_restores_the_previous_pointer_lock() {
        for captured in [true, false] {
            let mut cam = camera_3d::Camera3DState::default();
            cam.enabled = true;
            cam.fps_active = true;
            cam.rts_view_locked = true;
            cam.fps_free_cursor_look = captured;
            let pending = PendingOrder::capture(AiOrder::Occupy, &mut cam);
            assert!(!cam.fps_free_cursor_look, "picking frees the pointer");
            assert!(cam.rts_view_locked, "camera lock is not a pointer lock");
            pending.restore_pointer(&mut cam);
            assert_eq!(cam.fps_free_cursor_look, captured);
            assert!(cam.rts_view_locked);
        }
    }

    #[test]
    fn cooperative_fps_routes_attack_and_rally_to_crosshair_unlike_2d_or_3d_or_observer() {
        assert!(uses_fps_crosshair_targeting(PlayMode::Cooperative, true, true));
        assert!(!uses_fps_crosshair_targeting(PlayMode::Cooperative, true, false));
        assert!(!uses_fps_crosshair_targeting(PlayMode::Cooperative, false, false));
        assert!(!uses_fps_crosshair_targeting(PlayMode::Observer, true, true));
        assert!(!uses_fps_crosshair_targeting(PlayMode::Observer, true, false));
        assert!(!uses_fps_crosshair_targeting(PlayMode::Manual, true, true));
    }

    #[test]
    fn reclicking_pending_order_button_cancels_instead_of_relocking() {
        assert_eq!(
            resolve_hud_button_click(Some(AiOrder::RallyForce), AiOrder::RallyForce),
            HudClickAction::CancelPending
        );
        assert_eq!(
            resolve_hud_button_click(Some(AiOrder::RallyForce), AiOrder::Occupy),
            HudClickAction::IssueOrder(AiOrder::Occupy)
        );
        assert_eq!(
            resolve_hud_button_click(None, AiOrder::RallyForce),
            HudClickAction::IssueOrder(AiOrder::RallyForce)
        );
    }

    #[test]
    fn pilot_map_keeps_deployment_and_menu_but_blocks_base_actions() {
        use crate::ui::sidebar::{SidebarAction, SidebarTab};
        for action in [
            SidebarAction::SelectTab(SidebarTab::all()[0]),
            SidebarAction::CameoPress {
                type_id: "E1".into(), right: false, shift: false, at_build_limit: false,
            },
            SidebarAction::ToggleRepairMode,
            SidebarAction::ToggleSellMode,
            SidebarAction::SuperWeaponPress { section: "Nuke".into(), right: false },
        ] {
            assert!(!pilot_sidebar_action(&action));
        }
        assert!(pilot_sidebar_action(&SidebarAction::Deploy));
        assert!(pilot_sidebar_action(&SidebarAction::OpenPauseMenu));
    }

    #[test]
    fn retired_pilot_can_open_the_menu_and_leave_but_never_reclaim_a_unit() {
        let record = crate::sim::command::FpsPossessRecord {
            entity_id: 42, house_id: 0, frame: 0,
        }.encode().unwrap();
        assert!(observer_command(&Command::OpenOptions));
        assert!(observer_command(&Command::Select { entity_ids: Vec::new(), additive: false }));
        assert!(observer_command(&Command::ExitMatch));
        assert!(!observer_command(&Command::Destruct));
        assert!(!observer_command(&Command::SynchronizedRecord { record }));
        assert!(!observer_command(&Command::Move { entity_id: 42, target_rx: 3, target_ry: 4 }));
        assert!(!ControlModeState::default().pilot_observing);
    }

    #[test]
    fn pilot_can_release_but_cannot_issue_base_or_squad_commands() {
        let release = crate::sim::command::FpsPossessRecord { entity_id: 0, house_id: 0, frame: 0 };
        assert!(pilot_command(&Command::SynchronizedRecord { record: release.encode().unwrap() }));
        assert!(pilot_command(&Command::ExitMatch));
        assert!(!pilot_command(&Command::Stop { entity_id: 12 }));
        assert!(!pilot_command(&Command::SellBuilding { entity_id: 12 }));
        assert!(!pilot_command(&Command::Destruct));
    }

    #[test]
    fn delegated_rts_admits_fps_possess_sync_command() {
        let possess_rec = crate::sim::command::FpsPossessRecord {
            house_id: 0,
            frame: 0,
            entity_id: 42,
        }
        .encode()
        .unwrap();
        let release_rec = crate::sim::command::FpsPossessRecord {
            house_id: 0,
            frame: 0,
            entity_id: 0,
        }
        .encode()
        .unwrap();
        assert!(admits_delegated_command(
            &Command::SynchronizedRecord {
                record: possess_rec,
            },
            true,
            Some(42),
        ));
        assert!(admits_delegated_command(
            &Command::SynchronizedRecord {
                record: release_rec,
            },
            false,
            None,
        ));
        assert!(admits_delegated_command(
            &Command::Stop { entity_id: 42 },
            true,
            Some(42),
        ));
        assert!(!admits_delegated_command(
            &Command::Stop { entity_id: 99 },
            true,
            Some(42),
        ));
        assert!(PlayMode::Cooperative.controls_unit());
        assert!(!PlayMode::Observer.controls_unit());
    }
}