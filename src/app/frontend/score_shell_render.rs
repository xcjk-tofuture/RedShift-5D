//! Paint the score dialog `0x108`: the paint-mode-1 dialog paint (the right
//! panel, then the side art at the dialog origin `[0xB0FC1C]`), the proc's
//! shaded rectangle (`0x005CA07F..0x005CA0FB`), and the children: the band
//! bars, the table texts, the heading, the monitor, the status line and
//! Continue.
//!
//! While the entry slide runs the bars and the monitor already show, and the
//! kind-1 texts wait for its end (retail still `g2-s2.png` mid-slide). The
//! teardown slide starts with a full dialog repaint (`0x00622C4F`) whose
//! shaded rectangle follows only once the slide has ended (the proc paints
//! after the common handler returns), and pumps no messages: the art and the
//! column. The panel, monitor, column, Continue, heading and status line are
//! the family compositor's ([`encode_family_page`]).

use anyhow::Result;

use crate::app::AppState;
use crate::app::frontend::main_menu_shell_render::shell_reveal_path_a;
use crate::app::frontend::menu_page_render::{
    FamilyFrame, encode_family_page, family_art_ready, page_panel_state, page_tree,
};
use crate::app::frontend::shell_pass::TexturedDraw;
use crate::app::frontend::shell_transition::ShellSlideKind;
use crate::render::shell_paint::{
    PARENT_BACKGROUND_DEPTH, PaintLabel, SHELL_TEXT_RGB_ENABLED, STATIC_IMAGE_DEPTH,
    push_entry_crop, push_entry_native, push_entry_scaled, push_entry_window_crop,
};
use crate::render::shell_text_reveal::PathAReveal;
use crate::ui::score_shell::{
    BAND_IDS, CONTINUE_BUTTON, NEXT_PAGE, PREVIOUS_PAGE, SCORE_PAGE, ScoreLayout, ScoreStatics,
    ScoreboardTab, format_elapsed, hit_test_scoreboard_tabs, scoreboard_tab_rects,
};
use crate::ui::shell::geom::ShellAlign;
use crate::ui::shell::geom::{RectPx, centred_in_window, dialog_origin};
use crate::ui::shell::menu_page;
use crate::util::time::Instant;

/// The shaded part of the art sits over the art.
const SHADE_DEPTH: f32 = PARENT_BACKGROUND_DEPTH - 0.00001;

pub(crate) fn score_0x108_tab_rects(layout: &ScoreLayout, rows: usize) -> Option<[RectPx; 2]> {
    let shaded = layout.shaded_rect(rows.max(1))?;
    let scale = layout.page.scale.factor();
    let tab_h = (22.0 * scale).round().max(18.0) as i32;
    Some(scoreboard_tab_rects(shaded.x, (shaded.y - tab_h - 4).max(8), scale))
}

/// A score dialog's kind-1 statics (`0x108`, `0x103`, `0xBC7`) as Path-A
/// labels at `rect_of`'s windows: each in its `0x498` colour, else the
/// shell's yellow, trailing the white highlight; hidden until its reveal
/// starts.
pub(crate) fn score_static_labels(
    statics: &mut ScoreStatics,
    now: Instant,
    rect_of: impl Fn(u16) -> Option<RectPx>,
    labels: &mut Vec<PaintLabel<'static>>,
) {
    for text in &mut statics.0 {
        let (Some(window), Some(rect)) = (text.paint(now), rect_of(text.id)) else {
            continue;
        };
        let base = text.rgb.unwrap_or([255, 255, 0]);
        labels.push(PaintLabel {
            text: text.text().to_owned().into(),
            rect,
            align: text.align,
            rgb: base.map(|channel| f32::from(channel) / 255.0),
            path_a_reveal: Some(PathAReveal {
                count: window.count,
                range: window.range,
                base_rgb: base,
                highlight_rgb: [255, 255, 255],
            }),
        });
    }
}

/// The heading `0x694` the proc sets (`0x005C9BEC..0x005C9C34`).
pub(crate) fn score_title_text(state: &AppState) -> String {
    state
        .frontend
        .score_page
        .as_ref()
        .map(|page| state.csf_text(page.model.title_key))
        .unwrap_or_default()
}

/// Paint dialog `0x108`. Returns `false` when its chrome or art is missing.
pub(crate) fn render_score_page(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    destination: &wgpu::Texture,
) -> Result<bool> {
    if state.frontend.score_page.is_none()
        || state.frontend.score_art.is_none()
        || !family_art_ready(state)
    {
        return Ok(false);
    }
    let layout = crate::app::frontend::shell_layout::score_layout(state);
    let (screen, scale, dialog) = (layout.page.screen, layout.page.scale, SCORE_PAGE.dialog);
    let has_fps = !state.frontend.last_match_fps_scores.is_empty();
    let active_tab = if has_fps {
        state.frontend.score_tab
    } else {
        ScoreboardTab::Rts
    };
    let paged = active_tab == ScoreboardTab::Rts
        && state
            .frontend
            .score_page
            .as_ref()
            .is_some_and(|page| page.page_count() > 1);
    let rect_of = |id| layout.control_rect(id, paged);
    let tree = page_tree(state, dialog, crate::ui::score_shell::nodes, rect_of, &[]);
    // Only Continue has status help; the paging pair has none.
    let mut panel = page_panel_state(
        state,
        ShellSlideKind::Score,
        true,
        |state| {
            let controller = &state.frontend.shell_controller;
            (controller.top_id() == Some(dialog))
                .then(|| menu_page::hovered_help(controller, dialog))
                .flatten()
        },
        layout.page.status_help,
    );
    // Children paint until the teardown repaint covers them; the kind-1
    // texts stay hidden until the entry slide's end starts them.
    let leaving = panel.leaving;
    let mut labels: Vec<PaintLabel<'static>> = Vec::new();
    let mut tab_controls = Vec::new();
    if let Some(window) = panel.title.take() {
        labels.push(PaintLabel {
            text: score_title_text(state).into(),
            rect: layout.page.title,
            align: ShellAlign::H_CENTER,
            rgb: SHELL_TEXT_RGB_ENABLED,
            path_a_reveal: Some(shell_reveal_path_a(window)),
        });
    }
    let rts_rows = state
        .frontend
        .score_page
        .as_ref()
        .map_or(0, |p| p.visible_range().len());
    let fps_rows_len = state.frontend.last_match_fps_scores.len().min(8);
    let shown_rows = match active_tab {
        ScoreboardTab::Rts => rts_rows,
        ScoreboardTab::Fps => fps_rows_len,
    };
    if !leaving && has_fps
        && let Some(tabs) = score_0x108_tab_rects(&layout, shown_rows)
        && let Some(shaded) = layout.shaded_rect(shown_rows.max(1))
    {
        let (cx, cy) = state.match_state.input.cursor_px();
        let hovered = hit_test_scoreboard_tabs(tabs, cx, cy);
        if let Some(atlas) = state.frontend.skirmish_shell_chrome.as_ref() {
            crate::app::frontend::skirmish_shell_render::chrome::push_scoreboard_tabs(
                &mut tab_controls,
                atlas,
                tabs,
                shaded.x,
                shaded.w,
                active_tab,
                hovered,
                STATIC_IMAGE_DEPTH - 0.00002,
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
            labels.push(PaintLabel {
                text: tab.label().into(),
                rect: tabs[idx],
                align: ShellAlign::H_CENTER | ShellAlign::V_CENTER,
                rgb,
                path_a_reveal: None,
            });
        }
    }
    // The statics carry the template windows `0x0060B950` keeps; on a
    // stretched page they map onto the window with the table.
    if !leaving {
        if active_tab == ScoreboardTab::Rts {
            if let Some(page) = state.frontend.score_page.as_mut() {
                let rect_of = |id| layout.table.get(id);
                score_static_labels(&mut page.statics, Instant::now(), rect_of, &mut labels);
            }
        } else if let Some(shaded) = layout.shaded_rect(shown_rows.max(1)) {
            let row_h = (22.0 * scale.factor()).round() as i32;
            let x0 = shaded.x + (10.0 * scale.factor()).round() as i32;
            let total_w = (shaded.w - (20.0 * scale.factor()).round() as i32).max(240);
            let col_name = (total_w * 38) / 100;
            let col_role = (total_w * 16) / 100;
            let col_kills = (total_w * 18) / 100;
            let col_deaths = (total_w * 12) / 100;
            let col_score = total_w - col_name - col_role - col_kills - col_deaths;
            let hdr_rgb = [1.0, 0.88, 0.32];
            // Band 0: title + formatted match time
            if let (Some(game_rect), Some(time_rect)) = (layout.table.get(0x06D2), layout.table.get(0x03EA))
                && let Some(page) = state.frontend.score_page.as_ref()
            {
                let time_fmt = state.csf_text("TXT_TIME_FORMAT_HOURS");
                let elapsed = format_elapsed(&page.model, &time_fmt);
                labels.push(PaintLabel {
                    text: "FPS 战绩结算".into(),
                    rect: game_rect,
                    align: ShellAlign::V_CENTER,
                    rgb: hdr_rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: elapsed.into(),
                    rect: time_rect,
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb: SHELL_TEXT_RGB_ENABLED,
                    path_a_reveal: None,
                });
            }
            // Band 1: FPS column headers
            let hdr_y = layout.table.get(0x069D).map_or(shaded.y + row_h + 6, |r| r.y);
            let hdr_h = layout.table.get(0x069D).map_or(row_h, |r| r.h);
            labels.push(PaintLabel {
                text: "玩家".into(),
                rect: RectPx::new(x0, hdr_y, col_name, hdr_h),
                align: ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "身份".into(),
                rect: RectPx::new(x0 + col_name, hdr_y, col_role, hdr_h),
                align: ShellAlign::H_CENTER | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "击杀(真人)".into(),
                rect: RectPx::new(x0 + col_name + col_role, hdr_y, col_kills, hdr_h),
                align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "阵亡".into(),
                rect: RectPx::new(x0 + col_name + col_role + col_kills, hdr_y, col_deaths, hdr_h),
                align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "FPS积分".into(),
                rect: RectPx::new(x0 + col_name + col_role + col_kills + col_deaths, hdr_y, col_score, hdr_h),
                align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            // Player rows aligned onto native PCX horizontal bars
            const ROW_NAME_IDS: [u16; 8] = [0x0411, 0x0412, 0x0413, 0x0414, 0x0415, 0x0416, 0x0417, 0x0418];
            for (idx, row) in state.frontend.last_match_fps_scores.iter().take(8).enumerate() {
                let Some(slot_rect) = layout.table.get(ROW_NAME_IDS[idx]) else {
                    continue;
                };
                let (y, h) = (slot_rect.y, slot_rect.h);
                let rgb = row.rgb.map(|c| f32::from(c) / 255.0);
                labels.push(PaintLabel {
                    text: row.name.clone().into(),
                    rect: RectPx::new(x0, y, col_name, h),
                    align: ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.role_tag.clone().into(),
                    rect: RectPx::new(x0 + col_name, y, col_role, h),
                    align: ShellAlign::H_CENTER | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.kills.to_string().into(),
                    rect: RectPx::new(x0 + col_name + col_role, y, col_kills, h),
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.deaths.to_string().into(),
                    rect: RectPx::new(x0 + col_name + col_role + col_kills, y, col_deaths, h),
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.score.to_string().into(),
                    rect: RectPx::new(x0 + col_name + col_role + col_kills + col_deaths, y, col_score, h),
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
            }
        }
    }
    let page = state
        .frontend
        .score_page
        .as_ref()
        .expect("checked before render");
    let art = state
        .frontend
        .score_art
        .as_ref()
        .expect("checked before render");
    // Paint mode 1 (`0x00621E90`): the right panel, then the dialog's own
    // background at the dialog origin.
    let origin = dialog_origin(screen.w, screen.h);
    let mut art_sprites = Vec::new();
    if let Some(background) = art.background {
        if scale.is_unscaled() {
            push_entry_native(
                &mut art_sprites,
                background,
                origin.0,
                origin.1,
                PARENT_BACKGROUND_DEPTH,
            );
        } else {
            push_entry_scaled(
                &mut art_sprites,
                background,
                0,
                0,
                scale,
                PARENT_BACKGROUND_DEPTH,
            );
        }
    }
    if !leaving {
        match (art.background_shaded, layout.shaded_rect(shown_rows)) {
            (Some(shaded), Some(rect)) if scale.is_unscaled() => {
                push_entry_crop(&mut art_sprites, shaded, origin, rect, SHADE_DEPTH)
            }
            (Some(shaded), Some(rect)) => {
                let window = scale.dialog_rect();
                push_entry_window_crop(&mut art_sprites, shaded, window, rect, SHADE_DEPTH)
            }
            _ => {}
        }
        // Bands 0 and 1 always carry a bar; player bands only up to the row
        // count (`0x005C9D82..0x005C9DD1`, `0x005C9E4C..0x005C9E7A`). The bar
        // image is centred by its authored window and stretched with it.
        let bands = 2 + shown_rows;
        for (id, bar) in BAND_IDS.into_iter().zip(&art.bars).take(bands) {
            let (Some(bar), Some(window)) = (*bar, layout.table.get(id)) else {
                continue;
            };
            let (w, h) = bar.native_size();
            let (x, y) = centred_in_window(scale.base_rect(window), w, h);
            push_entry_scaled(&mut art_sprites, bar, x, y, scale, STATIC_IMAGE_DEPTH);
        }
    }

    // The slide engine draws the whole column while either slide runs
    // (`0x006071E0`); otherwise Continue and VERA's paging pair paint.
    if panel.column.is_none() && paged {
        let (index, count) = (page.page_index() + 1, page.page_count());
        labels.push(PaintLabel {
            text: crate::i18n::tr_fill("VERA:PageOf", &[("page", &index), ("pages", &count)])
                .into(),
            rect: layout.page_label(),
            align: ShellAlign::H_CENTER,
            rgb: SHELL_TEXT_RGB_ENABLED,
            path_a_reveal: None,
        });
    }

    // The shell pass draws in array order with depth off, so paint mode 1's
    // panel goes under the background. A country card (`[EndGameScreens]
    // Score*Art=`) is opaque over the whole dialog and would hide the panel,
    // Continue and the lower strip, so it goes under the chrome instead.
    let art_draw = TexturedDraw {
        texture: &art.texture,
        instances: art_sprites,
    };
    let title = SCORE_PAGE.title_key;
    let mut frame =
        FamilyFrame::new("Score Shell", &layout.page, panel, title).on(state, dialog, &tree);
    frame.ids = vec![CONTINUE_BUTTON, PREVIOUS_PAGE, NEXT_PAGE];
    frame.labels = labels;
    frame.over.controls.extend(tab_controls);
    if page.model.background.is_some() {
        frame.under.push(art_draw);
    } else {
        frame.over_panel_art.push(art_draw);
    }
    encode_family_page(state, encoder, destination, frame);
    Ok(true)
}
