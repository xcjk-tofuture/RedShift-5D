//! In-battle Diplomacy 0x73 over the active-game shell (621FB1 -> 72F540):
//! title, Return and status line in the right-panel places, the rows and
//! headers as ordinary children.

use super::SHELL_CONTROL_DEPTH;
use super::chrome::push_flag_entry_clipped_centered;
use super::controls::{ControlPaint, paint_control};
use crate::app::AppState;
use crate::app::input::dialog_page::pressed;
use crate::app::input::diplomacy::DIALOG;
use crate::ui::shell::checkbox::CheckboxFace;
use crate::ui::shell::diplomacy::{DiplomacyControl, DiplomacyHeader, diplomacy_layout};
use crate::ui::shell::geom::ShellAlign;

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
        if view.page_count > 1 {
            let held = [DiplomacyControl::PreviousPage, DiplomacyControl::NextPage]
                .map(|c| pressed(ui, c.id()));
            paint.paging(layout.paging, held, view.page_index + 1, view.page_count);
        }
        // Dual-panel section title for the left RTS diplomacy/score table.
        let row_step = (layout.names[1].y - layout.names[0].y).max(20);
        let section_rgb = [1.0, 0.88, 0.32];
        let rts_title_rect = crate::ui::shell::geom::RectPx::new(
            layout.headers[0].x,
            (layout.headers[0].y - row_step + 2).max(6),
            200,
            row_step,
        );
        paint.text_rgb("[RTS 阵营分数]", rts_title_rect, section_rgb, ShellAlign::NONE);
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
        let chrome = state.frontend.skirmish_shell_chrome.as_ref();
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
        if let Some(mode_name) = &view.mode_name {
            paint.text(mode_name, layout.mode_name, ShellAlign::NONE);
        }
        paint.text(&view.map_name, layout.map_name, ShellAlign::NONE);

        // Right-side (or stacked on narrow windows) FPS scoreboard:
        // K = enemy human-piloted kills only, D = piloted deaths, plus FPS score.
        if !view.fps_rows.is_empty() {
            let rts_right = [
                layout.kills[0].x + layout.kills[0].w,
                layout.headers[DiplomacyHeader::Kills as usize].x
                    + layout.headers[DiplomacyHeader::Kills as usize].w,
                if view.allies_header {
                    layout.allies[1].x + layout.allies[1].w
                } else {
                    0
                },
                if view.chat_header {
                    layout.chat[1].x + layout.chat[1].w
                } else {
                    0
                },
            ]
            .into_iter()
            .max()
            .unwrap_or(layout.kills[0].x + 80);
            let panel_left = (layout.title.x - 16).max(rts_right + 12);
            let side_avail = panel_left - (rts_right + 16);
            let (fps_x, fps_y, fps_w, max_rows) = if side_avail >= 210 {
                (
                    rts_right + 16,
                    layout.headers[0].y,
                    side_avail.min(360),
                    8usize,
                )
            } else {
                let stacked_y = (layout.map_name.y + layout.map_name.h + 12)
                    .max(layout.names[7].y + row_step + 8);
                let stacked_w = (panel_left - layout.headers[0].x).max(240).min(460);
                (layout.headers[0].x, stacked_y, stacked_w, 6usize)
            };
            let col_name_w = (fps_w * 54) / 100;
            let col_kd_w = (fps_w * 24) / 100;
            let col_score_w = fps_w - col_name_w - col_kd_w;
            let header_h = layout.headers[0].h.max(18);
            let mk_rect = |x, y, w, h| crate::ui::shell::geom::RectPx::new(x, y, w, h);

            paint.text_rgb(
                "[FPS 战绩榜]",
                mk_rect(fps_x, (fps_y - row_step + 2).max(6), fps_w, header_h),
                section_rgb,
                ShellAlign::NONE,
            );
            paint.text(
                "玩家",
                mk_rect(fps_x, fps_y, col_name_w, header_h),
                ShellAlign::NONE,
            );
            paint.text(
                "K/D(真人)",
                mk_rect(fps_x + col_name_w, fps_y, col_kd_w, header_h),
                ShellAlign::H_CENTER,
            );
            paint.text(
                "FPS积分",
                mk_rect(fps_x + col_name_w + col_kd_w, fps_y, col_score_w, header_h),
                ShellAlign::H_RIGHT,
            );

            let first_row_y = if side_avail >= 210 {
                layout.names[0].y
            } else {
                fps_y + row_step
            };
            for (idx, row) in view.fps_rows.iter().take(max_rows).enumerate() {
                let y = first_row_y + (idx as i32) * row_step;
                let rgb = row.rgb.map(|unit| f32::from(unit) / 255.0);
                let name_label = format!("{} [{}]", row.name, row.role_tag);
                let kd_label = format!("{}/{}", row.kills, row.deaths);
                let score_label = row.score.to_string();
                paint.text_rgb(
                    &name_label,
                    mk_rect(fps_x, y, col_name_w, header_h),
                    rgb,
                    ShellAlign::NONE,
                );
                paint.text_rgb(
                    &kd_label,
                    mk_rect(fps_x + col_name_w, y, col_kd_w, header_h),
                    rgb,
                    ShellAlign::H_CENTER,
                );
                paint.text_rgb(
                    &score_label,
                    mk_rect(fps_x + col_name_w + col_kd_w, y, col_score_w, header_h),
                    rgb,
                    ShellAlign::H_RIGHT,
                );
            }
        }
    })
}
