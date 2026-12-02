//! Offline control presets and the UI's one-shot AI order targeting.

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::{camera, camera_3d, entity_pick, messages};
use crate::app::AppState;
use crate::app::match_runtime::sim_host::SimWrite;
use crate::app::match_runtime::sim_tick::screen_point_to_world_cell;
use crate::sim::command::Command;
use crate::sim::intern::InternedId;
use crate::sim::world::{RtsDirective, RtsTarget};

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

    pub(super) fn can_attach(self, player: Option<InternedId>, owner: InternedId) -> bool {
        self != Self::Cooperative || player == Some(owner)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AiOrder {
    Autonomous,
    PrecisionStrike,
    PlannedAttack,
    Occupy,
    Escort,
    AreaDefense,
}

impl AiOrder {
    pub(crate) const ALL: [Self; 6] = [
        Self::Autonomous,
        Self::PrecisionStrike,
        Self::PlannedAttack,
        Self::Occupy,
        Self::Escort,
        Self::AreaDefense,
    ];

    pub(crate) const fn shortcut_label(self) -> &'static str {
        match self {
            Self::Autonomous => "ALT+1",
            Self::PrecisionStrike => "ALT+2",
            Self::PlannedAttack => "ALT+3",
            Self::Occupy => "ALT+4",
            Self::Escort => "ALT+5",
            Self::AreaDefense => "ALT+6",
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
        KeyCode::Digit1 => Some(AiOrder::Autonomous),
        KeyCode::Digit2 => Some(AiOrder::PrecisionStrike),
        KeyCode::Digit3 => Some(AiOrder::PlannedAttack),
        KeyCode::Digit4 => Some(AiOrder::Occupy),
        KeyCode::Digit5 => Some(AiOrder::Escort),
        KeyCode::Digit6 => Some(AiOrder::AreaDefense),
        _ => None,
    }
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
    if !rts_delegated(state) || state.match_state.paused() {
        return false;
    }
    issue_ai_order(state, order);
    true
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
    pending: Option<PendingOrder>,
    pressed_order: Option<AiOrder>,
    /// A left press swallowed by the FPS PiP HUD, so only its own release is
    /// swallowed with it and a battlefield drag's release still reaches the
    /// tactical handler.
    pressed_hud: bool,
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

pub(crate) fn play_mode(state: &AppState) -> PlayMode {
    state.match_state.input.control_mode.mode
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

pub(crate) fn active_ai_order(state: &AppState) -> Option<AiOrder> {
    let directive = state
        .match_state
        .sim_runtime
        .presentation()?
        .simulation
        .active_player_rts_directive()?;
    Some(match directive {
        RtsDirective::Autonomous => AiOrder::Autonomous,
        RtsDirective::PrecisionStrike(_) => AiOrder::PrecisionStrike,
        RtsDirective::PlannedAttack => AiOrder::PlannedAttack,
        RtsDirective::Occupy(_) => AiOrder::Occupy,
        RtsDirective::Escort(_) => AiOrder::Escort,
        RtsDirective::AreaDefense(_) => AiOrder::AreaDefense,
    })
}

pub(crate) fn pending_ai_order(state: &AppState) -> Option<AiOrder> {
    state
        .match_state
        .input
        .control_mode
        .pending
        .map(|order| order.order)
}

pub(crate) fn fps_order_buttons(radar: camera_3d::FpsPipHudLayout) -> [(AiOrder, [f32; 4]); 6] {
    let gap = (4.0 * radar.scale).round().max(2.0);
    let height = ((radar.rad_h - 2.0 * gap) / 3.0).floor();
    let width = (76.0 * radar.scale).round();
    let base_x = radar.rad_x1 + gap * 2.0;
    std::array::from_fn(|index| {
        let row = (index / 2) as f32;
        let col = (index % 2) as f32;
        let x0 = base_x + col * (width + gap);
        let y0 = radar.rad_y0 + row * (height + gap);
        (AiOrder::ALL[index], [x0, y0, x0 + width, y0 + height])
    })
}

pub(crate) fn order_buttons(state: &AppState) -> Option<[(AiOrder, [f32; 4]); 6]> {
    if state.match_state.match_presentation.in_game_menu.is_open() || !rts_delegated(state) {
        return None;
    }
    let (x, y, w, h) = camera::tactical_viewport_px(state);
    let radar = camera_3d::fps_pip_hud_layout([x, y, w, h]);
    let cam = &state.match_state.input.camera_3d;
    if cam.enabled && cam.fps_active {
        let buttons = fps_order_buttons(radar);
        let fits = buttons[5].1[2] <= (x + w) as f32
            && buttons[0].1[1] >= y as f32
            && buttons[5].1[3] <= (y + h) as f32;
        return fits.then_some(buttons);
    }
    let gap = 4.0;
    let left = x as f32 + 8.0;
    let bottom = (y + h) as f32 - 8.0;
    let width = ((w as f32 - 16.0 - 5.0 * gap) / 6.0).min(64.0);
    if width < 30.0 || h < 60 {
        return None;
    }
    Some(std::array::from_fn(|i| {
        let x = left + i as f32 * (width + gap);
        (AiOrder::ALL[i], [x, bottom - 46.0, x + width, bottom])
    }))
}

fn contains([x0, y0, x1, y1]: [f32; 4], (x, y): (f32, f32)) -> bool {
    x >= x0 && y >= y0 && x < x1 && y < y1
}

fn order_button_at(buttons: [(AiOrder, [f32; 4]); 6], point: (f32, f32)) -> Option<AiOrder> {
    buttons
        .into_iter()
        .find_map(|(order, bounds)| contains(bounds, point).then_some(order))
}

pub(crate) fn pointed_order(state: &AppState) -> Option<AiOrder> {
    if state.match_state.input.camera_3d.fps_pointer_captured() {
        return None;
    }
    order_button_at(order_buttons(state)?, state.cursor_position())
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
    let control = &mut state.match_state.input.control_mode;
    if pressed {
        control.pressed_order = pointed;
        control.pressed_hud = pointed.is_none() && over_fps_hud;
        if pointed.is_some()
            && let Some(pending) = &mut control.pending
        {
            pending.left_pressed_in_battlefield = false;
        }
        return pointed.is_some() || control.pressed_hud;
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
    if !set_rts_delegated(state, mode != PlayMode::Manual) {
        return false;
    }
    state.match_state.input.control_mode.mode = mode;
    camera_3d::apply_play_mode(state, previous);
    true
}

pub(crate) fn toggle_rts_control(state: &mut AppState) -> bool {
    modes_available(state)
        && play_mode(state) == PlayMode::Cooperative
        && set_rts_delegated(state, !rts_delegated(state))
}

fn set_rts_delegated(state: &mut AppState, delegated: bool) -> bool {
    let accepted = state
        .match_state
        .sim_runtime
        .write_sim(SimWrite::Command)
        .is_some_and(|runtime| {
            if runtime.simulation.set_player_rts_delegated(delegated) {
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
            if !state
                .match_state
                .match_diagnostics
                .replay_excluded_by_rts_delegation
            {
                crate::app::match_runtime::sim_tick::close_replay_segment_for_new_timeline(state);
                state
                    .match_state
                    .match_diagnostics
                    .replay_excluded_by_rts_delegation = true;
            }
        }
        state.platform.window.request_redraw();
    }
    accepted
}

/// Keep player RTS commands on the existing issue path. Local selection and
/// match controls stay usable while the AI is managing the house.
pub(super) fn admits_player_command(state: &AppState, payload: &Command) -> bool {
    if !rts_delegated(state) {
        return true;
    }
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
    ) || matches!(payload, Command::Stop { entity_id }
        if play_mode(state).controls_unit()
            && state.match_state.input.camera_3d.fps_unit_id == Some(*entity_id))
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
    if !modes_available(state) || !rts_delegated(state) {
        return false;
    }
    cancel_pending_order(state);
    match order {
        AiOrder::Autonomous => {
            apply_directive_with_msg(state, RtsDirective::Autonomous, "已切换：自主作战。")
        }
        AiOrder::PlannedAttack => {
            apply_directive_with_msg(state, RtsDirective::PlannedAttack, "已切换：计划进攻（正在集结兵力）。")
        }
        AiOrder::Escort => {
            if directive_admitted(state, RtsDirective::Escort(None)) {
                return apply_directive_with_msg(
                    state,
                    RtsDirective::Escort(None),
                    "已切换：跟随支援（跟随玩家协同作战）。",
                );
            }
            if let Some(unit_id) = selected_escort_unit(state) {
                return apply_directive_with_msg(
                    state,
                    RtsDirective::Escort(Some(unit_id)),
                    "已切换：跟随支援（跟随所选单位协同作战）。",
                );
            }
            if is_cooperative_fps(state) {
                messages::post_selection_navigation_text(
                    state,
                    "当前未附身己方单位，无法启用跟随支援。",
                );
                return false;
            }
            begin_pending_order(state, order)
        }
        // Targeted modes: Cooperative FPS aims along the crosshair without
        // unlocking mouselook; 2D, 3D tactical, and Observer use cursor picking.
        AiOrder::PrecisionStrike | AiOrder::Occupy | AiOrder::AreaDefense
            if is_cooperative_fps(state) =>
        {
            let (entity, cell) = camera_3d::pick_fps_crosshair_target(state);
            let Some(directive) = resolve_pointed_directive(state, order, entity, cell) else {
                messages::post_selection_navigation_text(state, "准星未指向有效目标或区域。");
                return false;
            };
            apply_directive(state, directive)
        }
        AiOrder::PrecisionStrike | AiOrder::Occupy | AiOrder::AreaDefense => {
            begin_pending_order(state, order)
        }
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
        AiOrder::PrecisionStrike => "左键点选敌方单位或打击位置，右键取消。",
        AiOrder::Occupy => "左键点选需要占领并驻守的区域，右键取消。",
        AiOrder::Escort => "左键点选要跟随支援的己方单位，右键取消。",
        AiOrder::AreaDefense => "左键点选需要组织防御的区域，右键取消。",
        _ => "左键点选目标位置，右键取消。",
    };
    messages::post_selection_navigation_text(state, prompt);
    state.platform.window.request_redraw();
    true
}

fn apply_directive_with_msg(state: &mut AppState, directive: RtsDirective, text: &str) -> bool {
    let accepted = state
        .match_state
        .sim_runtime
        .write_sim(SimWrite::Command)
        .is_some_and(|runtime| runtime.simulation.set_player_rts_directive(directive));
    if accepted {
        messages::post_selection_navigation_text(state, text);
        state.platform.window.request_redraw();
    }
    accepted
}

fn apply_directive(state: &mut AppState, directive: RtsDirective) -> bool {
    let text = match directive {
        RtsDirective::Autonomous => "已切换：自主作战。",
        RtsDirective::PrecisionStrike(_) => "已下达：指定攻击。",
        RtsDirective::PlannedAttack => "已切换：计划进攻。",
        RtsDirective::Occupy(_) => "已下达：区域驻守。",
        RtsDirective::Escort(_) => "已切换：跟随支援。",
        RtsDirective::AreaDefense(_) => "已下达：区域防御。",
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

fn selected_escort_unit(state: &AppState) -> Option<u64> {
    let runtime = state.match_state.sim_runtime.presentation()?;
    let frame = state.match_state.sim_runtime.frame()?;
    frame
        .objects()
        .filter(|actor| actor.selection.is_selected())
        .map(|actor| actor.stable_id())
        .filter(|&id| runtime.simulation.player_rts_directive_admits(RtsDirective::Escort(Some(id))))
        .min()
}

fn directive_admitted(state: &AppState, directive: RtsDirective) -> bool {
    state
        .match_state
        .sim_runtime
        .presentation()
        .is_some_and(|runtime| runtime.simulation.player_rts_directive_admits(directive))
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
        AiOrder::Escort => entity.and_then(|id| {
            let directive = RtsDirective::Escort(Some(id));
            directive_admitted(state, directive).then_some(directive)
        }),
        AiOrder::AreaDefense => {
            if let Some((rx, ry)) = cell.and_then(|c| terrain_cell(state, c)) {
                return Some(RtsDirective::AreaDefense(RtsTarget::Cell { rx, ry }));
            }
            entity.and_then(|id| {
                let directive = RtsDirective::AreaDefense(RtsTarget::Entity(id));
                directive_admitted(state, directive).then_some(directive)
            })
        }
        AiOrder::Autonomous | AiOrder::PlannedAttack => None,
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
        let viewport = [12, 32, 480, 420];
        let radar = camera_3d::fps_pip_hud_layout(viewport);
        let buttons = fps_order_buttons(radar);
        assert_eq!(buttons.map(|(order, _)| order), AiOrder::ALL);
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

    /// A delegated match takes Alt+1..6 before the retail table, while a bare
    /// digit (control groups) and any Ctrl/Shift chord stay with the stock
    /// hotkeys.
    #[test]
    fn alt_digits_order_without_stealing_control_groups() {
        for (key, order) in [
            (KeyCode::Digit1, AiOrder::Autonomous),
            (KeyCode::Digit2, AiOrder::PrecisionStrike),
            (KeyCode::Digit3, AiOrder::PlannedAttack),
            (KeyCode::Digit4, AiOrder::Occupy),
            (KeyCode::Digit5, AiOrder::Escort),
            (KeyCode::Digit6, AiOrder::AreaDefense),
        ] {
            assert_eq!(ai_order_shortcut(key, true, false, false), Some(order));
            assert_eq!(ai_order_shortcut(key, false, false, false), None);
            assert_eq!(ai_order_shortcut(key, true, true, false), None);
            assert_eq!(ai_order_shortcut(key, true, false, true), None);
        }
        assert_eq!(ai_order_shortcut(KeyCode::Digit7, true, false, false), None);
        assert_eq!(ai_order_shortcut(KeyCode::KeyQ, true, false, false), None);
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
        let buttons = std::array::from_fn(|i| {
            let x = 10.0 + i as f32 * 70.0;
            (AiOrder::ALL[i], [x, 100.0, x + 64.0, 146.0])
        });
        assert_eq!(
            order_button_at(buttons, (10.0, 100.0)),
            Some(AiOrder::Autonomous)
        );
        assert_eq!(
            order_button_at(buttons, (73.9, 145.9)),
            Some(AiOrder::Autonomous)
        );
        assert_eq!(
            order_button_at(buttons, (80.0, 120.0)),
            Some(AiOrder::PrecisionStrike)
        );
        assert_eq!(
            order_button_at(buttons, (150.0, 120.0)),
            Some(AiOrder::PlannedAttack)
        );
        assert_eq!(
            order_button_at(buttons, (360.0, 120.0)),
            Some(AiOrder::AreaDefense)
        );
        assert_eq!(order_button_at(buttons, (74.0, 120.0)), None);
        assert_eq!(order_button_at(buttons, (500.0, 200.0)), None);
    }

    /// Pending is the pick waiting for its click; active is the directive the
    /// AI is already running. The pick must read first, then the directive.
    #[test]
    fn pending_outranks_active_which_outranks_hover() {
        use AiOrder::{Autonomous, PrecisionStrike};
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
            order_visual(
                PrecisionStrike,
                Some(Autonomous),
                Some(Autonomous),
                Some(Autonomous)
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
            let pending = PendingOrder::capture(AiOrder::AreaDefense, &mut cam);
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
            resolve_hud_button_click(Some(AiOrder::Escort), AiOrder::Escort),
            HudClickAction::CancelPending
        );
        assert_eq!(
            resolve_hud_button_click(Some(AiOrder::Escort), AiOrder::AreaDefense),
            HudClickAction::IssueOrder(AiOrder::AreaDefense)
        );
        assert_eq!(
            resolve_hud_button_click(None, AiOrder::Escort),
            HudClickAction::IssueOrder(AiOrder::Escort)
        );
    }
}
