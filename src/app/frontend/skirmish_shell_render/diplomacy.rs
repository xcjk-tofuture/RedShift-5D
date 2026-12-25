//! In-battle Diplomacy 0x73 over the active-game shell (621FB1 -> 72F540):
//! title, Return and status line in the right-panel places, the rows and
//! headers as ordinary children.

use super::SHELL_CONTROL_DEPTH;
use super::chrome::{push_flag_entry_clipped_centered, push_scoreboard_tabs, push_solid_rect};
use super::controls::{ControlPaint, paint_control};
use crate::app::AppState;
use crate::app::input::dialog_page::pressed;
use crate::app::input::diplomacy::DIALOG;
use crate::ui::score_shell::{ScoreboardTab, hit_test_scoreboard_tabs, scoreboard_tab_rects};
use crate::ui::shell::checkbox::CheckboxFace;
use crate::ui::shell::diplomacy::{DiplomacyControl, DiplomacyHeader, DiplomacyLayout, diplomacy_layout};
use crate::ui::shell::geom::{RectPx, ShellAlign};

pub(crate) fn diplomacy_tab_rects(layout: &DiplomacyLayout) -> [RectPx; 2] {
    scoreboard_tab_rects(layout.headers[0].x, (layout.headers[0].y - 30).max(8), 1.0)
}

fn face(checked: bool) -> CheckboxFace {
    if checked {
        CheckboxFace::Checked
    } else {
        CheckboxFace::Unchecked
    }
}

pub(crate) fn render_diplomacy_shell(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    destination: &wgpu::Texture,
) -> anyhow::Result<()> {
    super::in_game_shell::paint_dialog(state, encoder, destination, &DIALOG, |paint, ui| {
        let state = paint.state;
        let layout = paint.shell.place(diplomacy_layout);
        let view = crate::app::input::diplomacy::view(state);
        let has_fps = !view.fps_rows.is_empty();
        let active_tab = if has_fps {
            state.match_state.match_presentation.diplomacy_tab
        } else {
            ScoreboardTab::Rts
        };
        let row_step = (layout.names[1].y - layout.names[0].y).max(20);
        let panel_left = (layout.title.x - 16).max(layout.headers[0].x + 360);
        let board_x = layout.headers[0].x;
        let board_w = (panel_left - board_x - 16).max(340).min(560);
        let chrome = state.frontend.skirmish_shell_chrome.as_ref();

        if has_fps {
            let tabs = diplomacy_tab_rects(&layout);
            let (cx, cy) = super::in_game_shell::in_game_shell_cursor(state);
            let hovered = hit_test_scoreboard_tabs(tabs, cx, cy);
            if let Some(atlas) = chrome {
                push_scoreboard_tabs(
                    &mut paint.controls,
                    atlas,
                    tabs,
                    board_x,
                    board_w,
                    active_tab,
                    hovered,
                    SHELL_CONTROL_DEPTH,
                );
            }
            for (idx, tab) in ScoreboardTab::ALL.into_iter().enumerate() {
                let rgb = if active_tab == tab {
                    [1.0, 0.96, 0.72]
                } else if hovered == Some(tab) {
                    [0.92, 0.92, 0.96]
                } else {
                    [0.72, 0.72, 0.76]
                };
                paint.text_rgb(
                    tab.label(),
                    tabs[idx],
                    rgb,
                    ShellAlign::H_CENTER | ShellAlign::V_CENTER,
                );
            }
        }

        if active_tab == ScoreboardTab::Rts {
            if view.page_count > 1 {
                let held = [DiplomacyControl::PreviousPage, DiplomacyControl::NextPage]
                    .map(|c| pressed(ui, c.id()));
                paint.paging(layout.paging, held, view.page_index + 1, view.page_count);
            }
            // Title 0x694 is SS_CENTER; every other static is left-aligned.
            for header in DiplomacyHeader::ALL {
                let shown = match header {
                    DiplomacyHeader::Allies => view.allies_header,
                    DiplomacyHeader::Chat => view.chat_header,
                    DiplomacyHeader::Player | DiplomacyHeader::Kills => true,
                };
                if shown {
                    let caption = paint.label(header.label());
                    paint.text(&caption, layout.headers[header as usize], ShellAlign::NONE);
                }
            }
            let control_chrome = chrome
                .map(|atlas| atlas.control_chrome())
                .unwrap_or_default();
            let checkbox = |controls: &mut Vec<_>, face, enabled: bool, rect| {
                let control = ControlPaint::StatefulCheckbox {
                    face,
                    disabled: !enabled,
                    rect,
                };
                paint_control(
                    controls,
                    &control_chrome,
                    control,
                    crate::ui::shell::geom::RETAIL_SCALE,
                );
            };
            for (row, shown) in view.rows.iter().enumerate() {
                let Some(shown) = shown else {
                    continue;
                };
                let insignia = shown.insignia.as_deref();
                if let Some(entry) = insignia.and_then(|name| chrome?.lan_player_side(name)) {
                    let rect = layout.insignia[row];
                    push_flag_entry_clipped_centered(
                        &mut paint.controls,
                        entry,
                        rect,
                        crate::ui::shell::geom::RETAIL_SCALE,
                        SHELL_CONTROL_DEPTH,
                    );
                }
                let rgb = shown.rgb.map(|unit| f32::from(unit) / 255.0);
                paint.text_rgb(&shown.name, layout.names[row], rgb, ShellAlign::NONE);
                if let Some(kills) = shown.kills {
                    paint.text_rgb(&kills.to_string(), layout.kills[row], rgb, ShellAlign::NONE);
                }
                if let Some(allies) = shown.allies {
                    checkbox(
                        &mut paint.controls,
                        allies.face(),
                        allies.enabled,
                        layout.allies[row],
                    );
                }
                if let Some(chat) = shown.chat {
                    checkbox(
                        &mut paint.controls,
                        face(chat.checked),
                        chat.enabled,
                        layout.chat[row],
                    );
                }
            }
            if let Some(checked) = view.taunts {
                checkbox(&mut paint.controls, face(checked), true, layout.taunts);
                // The checkbox proc draws its caption 26 px right of the box,
                // vertically centred (0x0061663A..0x00616674).
                let caption = paint.label(("GUI:TauntsOn", "Taunts On"));
                let at = crate::ui::skirmish_shell::checkbox_text_rect(
                    layout.taunts,
                    crate::ui::shell::geom::RETAIL_SCALE,
                );
                paint.text(&caption, at, ShellAlign::V_CENTER);
            }
        } else {
            // In-place FPS combat table inside the exact same board area.
            let col_name = (board_w * 38) / 100;
            let col_role = (board_w * 16) / 100;
            let col_kills = (board_w * 18) / 100;
            let col_deaths = (board_w * 12) / 100;
            let col_score = board_w - col_name - col_role - col_kills - col_deaths;
            let hdr_y = layout.headers[0].y;
            let hdr_h = layout.headers[0].h.max(18);
            let hdr_rgb = [1.0, 0.88, 0.32];
            if let Some(atlas) = chrome {
                push_solid_rect(
                    &mut paint.controls,
                    atlas,
                    RectPx::new(board_x - 4, hdr_y - 2, board_w + 8, hdr_h + 4),
                    [0.14, 0.10, 0.06],
                    SHELL_CONTROL_DEPTH,
                );
            }
            paint.text_rgb("玩家", RectPx::new(board_x + 4, hdr_y, col_name - 4, hdr_h), hdr_rgb, ShellAlign::V_CENTER);
            paint.text_rgb("身份", RectPx::new(board_x + col_name, hdr_y, col_role, hdr_h), hdr_rgb, ShellAlign::H_CENTER | ShellAlign::V_CENTER);
            paint.text_rgb("击杀(真人)", RectPx::new(board_x + col_name + col_role, hdr_y, col_kills, hdr_h), hdr_rgb, ShellAlign::H_RIGHT | ShellAlign::V_CENTER);
            paint.text_rgb("阵亡", RectPx::new(board_x + col_name + col_role + col_kills, hdr_y, col_deaths, hdr_h), hdr_rgb, ShellAlign::H_RIGHT | ShellAlign::V_CENTER);
            paint.text_rgb("FPS积分", RectPx::new(board_x + col_name + col_role + col_kills + col_deaths, hdr_y, col_score - 4, hdr_h), hdr_rgb, ShellAlign::H_RIGHT | ShellAlign::V_CENTER);

            for (idx, row) in view.fps_rows.iter().take(8).enumerate() {
                let y = layout.names[idx].y;
                if let Some(atlas) = chrome {
                    let stripe = if idx % 2 == 0 {
                        [0.06, 0.06, 0.08]
                    } else {
                        [0.10, 0.10, 0.13]
                    };
                    push_solid_rect(
                        &mut paint.controls,
                        atlas,
                        RectPx::new(board_x - 4, y - 1, board_w + 8, row_step - 2),
                        stripe,
                        SHELL_CONTROL_DEPTH,
                    );
                }
                let rgb = row.rgb.map(|unit| f32::from(unit) / 255.0);
                let h = hdr_h;
                paint.text_rgb(&row.name, RectPx::new(board_x + 4, y, col_name - 4, h), rgb, ShellAlign::V_CENTER);
                paint.text_rgb(&row.role_tag, RectPx::new(board_x + col_name, y, col_role, h), rgb, ShellAlign::H_CENTER | ShellAlign::V_CENTER);
                paint.text_rgb(&row.kills.to_string(), RectPx::new(board_x + col_name + col_role, y, col_kills, h), rgb, ShellAlign::H_RIGHT | ShellAlign::V_CENTER);
                paint.text_rgb(&row.deaths.to_string(), RectPx::new(board_x + col_name + col_role + col_kills, y, col_deaths, h), rgb, ShellAlign::H_RIGHT | ShellAlign::V_CENTER);
                paint.text_rgb(&row.score.to_string(), RectPx::new(board_x + col_name + col_role + col_kills + col_deaths, y, col_score - 4, h), rgb, ShellAlign::H_RIGHT | ShellAlign::V_CENTER);
            }
        }
        if let Some(mode_name) = &view.mode_name {
            paint.text(mode_name, layout.mode_name, ShellAlign::NONE);
        }
        paint.text(&view.map_name, layout.map_name, ShellAlign::NONE);
    })
}
