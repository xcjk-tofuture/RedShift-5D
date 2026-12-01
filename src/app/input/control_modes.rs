//! Offline control presets and the UI's one-shot AI order targeting.

use winit::event::MouseButton;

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
    Attack,
    Guard,
    Defend,
    Rally,
}

impl AiOrder {
    pub(crate) const ALL: [Self; 4] = [Self::Attack, Self::Guard, Self::Defend, Self::Rally];
}

#[derive(Clone, Copy)]
struct PendingOrder {
    order: AiOrder,
    previous_mouselook: bool,
    left_pressed_in_battlefield: bool,
}

#[derive(Default)]
pub(crate) struct ControlModeState {
    mode: PlayMode,
    pending: Option<PendingOrder>,
    pressed_order: Option<AiOrder>,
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
        RtsDirective::Attack(_) => AiOrder::Attack,
        RtsDirective::Guard => AiOrder::Guard,
        RtsDirective::Defend => AiOrder::Defend,
        RtsDirective::Rally(_) => AiOrder::Rally,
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

pub(crate) fn fps_order_buttons(radar: camera_3d::FpsPipHudLayout) -> [(AiOrder, [f32; 4]); 4] {
    let gap = (5.0 * radar.scale).round();
    let height = ((radar.rad_h - 3.0 * gap) / 4.0).floor();
    let x0 = radar.rad_x1 + gap * 2.0;
    let x1 = x0 + (80.0 * radar.scale).round();
    std::array::from_fn(|index| {
        let y0 = radar.rad_y0 + index as f32 * (height + gap);
        (AiOrder::ALL[index], [x0, y0, x1, y0 + height])
    })
}

pub(crate) fn pointed_fps_order(state: &AppState) -> Option<AiOrder> {
    let cam = &state.match_state.input.camera_3d;
    if !cam.fps_active
        || !cam.fps_hud_radar_visible
        || cam.fps_pointer_captured()
        || !rts_delegated(state)
    {
        return None;
    }
    let (x, y, w, h) = camera::tactical_viewport_px(state);
    let (cx, cy) = state.cursor_position();
    fps_order_buttons(camera_3d::fps_pip_hud_layout([x, y, w, h]))
        .into_iter()
        .find_map(|(order, [x0, y0, x1, y1])| {
            (cx >= x0 && cy >= y0 && cx < x1 && cy < y1).then_some(order)
        })
}

pub(super) fn hud_mouse(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    if button != MouseButton::Left {
        return false;
    }
    let pointed = pointed_fps_order(state);
    let control = &mut state.match_state.input.control_mode;
    if pressed {
        control.pressed_order = pointed;
        if pointed.is_some()
            && let Some(pending) = &mut control.pending
        {
            pending.left_pressed_in_battlefield = false;
        }
        return pointed.is_some();
    }
    if let Some(previous) = control.pressed_order.take() {
        if pointed == Some(previous) {
            issue_ai_order(state, previous);
        }
        return true;
    }
    false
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

pub(crate) fn issue_ai_order(state: &mut AppState, order: AiOrder) -> bool {
    if !modes_available(state) || !rts_delegated(state) {
        return false;
    }
    cancel_pending_order(state);
    match (play_mode(state), order) {
        (_, AiOrder::Guard) => apply_directive(state, RtsDirective::Guard),
        (_, AiOrder::Defend) => apply_directive(state, RtsDirective::Defend),
        (PlayMode::Cooperative, AiOrder::Attack) => {
            apply_directive(state, RtsDirective::Attack(None))
        }
        (PlayMode::Cooperative, AiOrder::Rally) => {
            if let Some(id) = state.match_state.input.camera_3d.fps_unit_id {
                apply_directive(state, RtsDirective::Rally(RtsTarget::Entity(id)))
            } else {
                messages::post_selection_navigation_text(
                    state,
                    "先接管一名己方移动单位，再向它集结。",
                );
                false
            }
        }
        (PlayMode::Observer, AiOrder::Attack | AiOrder::Rally) => {
            let input = &mut state.match_state.input;
            input.control_mode.pending = Some(PendingOrder {
                order,
                previous_mouselook: input.camera_3d.fps_free_cursor_look,
                left_pressed_in_battlefield: false,
            });
            input.camera_3d.fps_free_cursor_look = false;
            let prompt = if order == AiOrder::Attack {
                "左键点选敌方单位或建筑，右键取消。"
            } else {
                "左键点选地图上的集结位置，右键取消。"
            };
            messages::post_selection_navigation_text(state, prompt);
            true
        }
        _ => false,
    }
}

fn apply_directive(state: &mut AppState, directive: RtsDirective) -> bool {
    let accepted = state
        .match_state
        .sim_runtime
        .write_sim(SimWrite::Command)
        .is_some_and(|runtime| runtime.simulation.set_player_rts_directive(directive));
    if accepted {
        messages::post_selection_navigation_text(state, "已下达部队指令。");
        state.platform.window.request_redraw();
    }
    accepted
}

pub(super) fn cancel_pending_order(state: &mut AppState) -> bool {
    let input = &mut state.match_state.input;
    let Some(pending) = input.control_mode.pending.take() else {
        return false;
    };
    input.camera_3d.fps_free_cursor_look = pending.previous_mouselook;
    state.platform.window.request_redraw();
    true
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
    let over_battlefield =
        camera::cursor_over_battlefield(state) && pointed_fps_order(state).is_none();
    if let Some(armed) = state.match_state.input.control_mode.pending.as_mut() {
        armed.left_pressed_in_battlefield = pressed && over_battlefield;
    }
    if pressed || !over_battlefield || !pending.left_pressed_in_battlefield {
        return true;
    }
    let (x, y) = state.cursor_position();
    let directive = match pending.order {
        AiOrder::Attack => {
            let target = if state.match_state.input.camera_3d.enabled {
                camera_3d::pick_entity_id_under_ray(
                    state,
                    x,
                    y,
                    state.match_state.input.camera_3d.fps_unit_id,
                )
            } else {
                entity_pick::cursor_hover_object(state)
                    .and_then(|hover| hover.techno())
                    .map(|target| target.stable_id)
            };
            target.map(|id| RtsDirective::Attack(Some(id)))
        }
        AiOrder::Rally => {
            let target = if state.match_state.input.camera_3d.enabled {
                camera_3d::pick_ground_cell(state, x, y)
            } else {
                Some(screen_point_to_world_cell(state, x, y))
            };
            target.map(|(rx, ry)| RtsDirective::Rally(RtsTarget::Cell { rx, ry }))
        }
        _ => None,
    };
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
        let mut bottom = radar.rad_y0;
        for (_, [x0, y0, x1, y1]) in buttons {
            assert!(x0 > radar.rad_x1 && x1 < (viewport[0] + viewport[2]) as f32);
            assert!(y0 >= bottom && y1 <= radar.rad_y1);
            bottom = y1;
        }
    }
}
