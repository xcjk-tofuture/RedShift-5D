//! Render glue for campaign victory dialog `0x103` and the LAN Cooperative
//! campaign end `0xBC7`.
//!
//! Native `GameExit::Victory` opens `0x103` through `0x6C8E80`, and
//! Cooperative `+0xA4` opens `0xBC7` through `0x00471420`; this renderer
//! consumes the open dialog's retail controls and texts from
//! `ui::campaign_score_shell`. It deliberately does not borrow the Skirmish
//! score table (`0x108`) or its side-art owner.

use crate::util::time::Instant;

use anyhow::Result;

use crate::app::AppState;
use crate::app::frontend::menu_page_render::{
    FamilyFrame, PanelState, encode_family_page, family_art_ready, page_tree,
};
use crate::app::frontend::shell_pass::TexturedDraw;
use crate::render::shell_paint::{
    self, DIALOG_BACKGROUND_DEPTH, PARENT_BACKGROUND_DEPTH, PaintLabel,
};
use crate::ui::campaign_score_shell::{
    CampaignScoreDialog, SCORE_ART_REGION_STATIC, STATUS_HELP_STATIC, TITLE_STATIC,
};
use crate::ui::score_shell::{ScoreboardTab, hit_test_scoreboard_tabs, scoreboard_tab_rects};
use crate::ui::shell::geom::{RectPx, ShellAlign};
use crate::ui::shell::menu_page::hovered_id;

pub(crate) fn campaign_score_tab_rects(bg: RectPx, scale: f32) -> [RectPx; 2] {
    let pad_x = (24.0 * scale).round() as i32;
    let pad_y = (14.0 * scale).round() as i32;
    scoreboard_tab_rects(bg.x + pad_x, bg.y + pad_y, scale)
}

/// Paint campaign dialog `0x103` or `0xBC7`. It needs the shared shell chrome,
/// but no Skirmish score art: each template has its own static controls.
pub(crate) fn render_campaign_score_page(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    destination: &wgpu::Texture,
) -> Result<bool> {
    if state.frontend.campaign_score_page.is_none() || !family_art_ready(state) {
        return Ok(false);
    }

    let (width, height) = crate::app::frontend::shell_layout::shell_screen_size(state);
    let fills_window = crate::app::frontend::shell_layout::fills_window(state);
    let now = Instant::now();
    // `0x006071E0` owns both slides; `SetSlideChildSuppressProc` hides the
    // dialog's statics (including the SCRA kind-4 static) until SHOW completes,
    // and the teardown repaint covers them while the column slides out.
    let dialog = state
        .frontend
        .campaign_score_page
        .as_ref()
        .expect("checked before render")
        .dialog;
    let exit_wave = crate::app::frontend::shell_transition::shell_exit_wave(
        state,
        crate::app::frontend::shell_transition::ShellSlideKind::campaign_score(dialog),
    )
    .cloned();
    let leaving = exit_wave.is_some();
    let wave = exit_wave.or_else(|| state.frontend.shell_first_paint_slide.clone());
    let children = wave.is_none();
    // `0x006071E0` composites SCRT itself during a slide: frames 5..0 on SHOW,
    // 0..5 on CLOSE, then SCRBK at the dialog origin. Steady WM_PAINT draws
    // RadarBackground's frame 0.
    let scrt_frame = match wave.as_ref() {
        None => Some(0),
        Some(wave) => wave.panel_art().iter().find_map(|art| match art {
            crate::ui::shell::slide::PanelArt::Scrt(frame) => Some(*frame),
            _ => None,
        }),
    };
    let animation_frames = state
        .frontend
        .campaign_score_art
        .as_ref()
        .and_then(|art| art.scra.as_ref())
        .map_or(0, |strip| strip.frames.len());
    let (layout, emblem_frame) = {
        let page = state
            .frontend
            .campaign_score_page
            .as_mut()
            .expect("checked before render");
        // Production always arms a SHOW wave; if one cannot be created (or a
        // future route reuses the page without a new target edge), show the
        // page instead of leaving every static hidden forever.
        if wave.is_none() && !leaving && !page.presentation_started() {
            page.start_presentation(animation_frames, now);
        }
        let frame = if leaving {
            None
        } else if wave.is_some() {
            page.emblem_animation_frame()
        } else {
            page.poll_emblem_animation(now)
        };
        (page.layout(width, height, fills_window), frame)
    };
    let rect_of = |id| layout.control_rect(id);
    let tree = page_tree(state, dialog.id(), || dialog.nodes(), rect_of, &[]);
    // `0xBC7`'s monitor `0x71C` runs the shared kind-4 timer.
    let monitor_frame = (children && dialog == CampaignScoreDialog::CampaignEnd)
        .then(|| crate::app::frontend::menu_page_render::paint_shell_monitor(state))
        .flatten();
    let controller = &state.frontend.shell_controller;
    let active = controller.top_id() == Some(dialog.id());
    let hovered = (children && active)
        .then(|| hovered_id(controller, dialog.id()))
        .flatten();
    let status = hovered
        .and_then(|id| dialog.control(id))
        .and_then(|control| control.tooltip_key)
        .map(|key| state.csf_text(key))
        .unwrap_or_default();

    let mut labels: Vec<PaintLabel<'static>> = Vec::new();
    let mut tab_controls = Vec::new();
    let has_fps = !state.frontend.last_match_fps_scores.is_empty();
    let active_tab = if has_fps {
        state.frontend.score_tab
    } else {
        ScoreboardTab::Rts
    };
    let campaign_page = state
        .frontend
        .campaign_score_page
        .as_mut()
        .expect("checked before render");
    if children {
        let statics = &mut campaign_page.statics;
        statics.set_text(STATUS_HELP_STATIC, &status, now);
        let rect_of = |id| {
            if active_tab == ScoreboardTab::Fps && !matches!(id, TITLE_STATIC | STATUS_HELP_STATIC) {
                None
            } else {
                layout.control_rect(id)
            }
        };
        crate::app::frontend::score_shell_render::score_static_labels(
            statics,
            now,
            rect_of,
            &mut labels,
        );
        if has_fps {
            let scale_f = layout.page.scale.factor();
            let bg = layout.background;
            let tabs = campaign_score_tab_rects(bg, scale_f);
            let pad_x = (24.0 * scale_f).round() as i32;
            let (cx, cy) = state.match_state.input.cursor_px();
            let hovered = hit_test_scoreboard_tabs(tabs, cx, cy);
            if let Some(atlas) = state.frontend.skirmish_shell_chrome.as_ref() {
                crate::app::frontend::skirmish_shell_render::chrome::push_scoreboard_tabs(
                    &mut tab_controls,
                    atlas,
                    tabs,
                    bg.x + pad_x,
                    (bg.w - pad_x * 2).max(200),
                    active_tab,
                    hovered,
                    DIALOG_BACKGROUND_DEPTH - 0.00002,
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
        if active_tab == ScoreboardTab::Rts {
            // `0xBC7`'s score cells paint whole in their row colour.
            for cell in campaign_page.cells() {
                let Some(rect) = layout.control_rect(cell.id) else {
                    continue;
                };
                labels.push(PaintLabel {
                    text: cell.text.clone().into(),
                    rect,
                    align: cell.align,
                    rgb: cell.rgb.map(|channel| f32::from(channel) / 255.0),
                    path_a_reveal: None,
                });
            }
        } else {
            let scale_f = layout.page.scale.factor();
            let bg = layout.background;
            let tabs = campaign_score_tab_rects(bg, scale_f);
            let pad_x = (24.0 * scale_f).round() as i32;
            let x0 = bg.x + pad_x;
            let total_w = (bg.w - pad_x * 2).max(240);
            let table_y = tabs[0].y + tabs[0].h + (10.0 * scale_f).round() as i32;
            let row_h = (22.0 * scale_f).round().max(18.0) as i32;
            let shown = state.frontend.last_match_fps_scores.len().min(8);
            let table_h = ((shown as i32 + 1) * row_h + (10.0 * scale_f).round() as i32).min((bg.y + bg.h - table_y - 12).max(row_h * 2));
            if let Some(atlas) = state.frontend.skirmish_shell_chrome.as_ref() {
                crate::app::frontend::skirmish_shell_render::chrome::push_solid_rect(
                    &mut tab_controls,
                    atlas,
                    RectPx::new(x0, table_y, total_w, table_h),
                    [0.05, 0.05, 0.07],
                    DIALOG_BACKGROUND_DEPTH - 0.00001,
                );
                crate::app::frontend::skirmish_shell_render::chrome::push_rect_outline(
                    &mut tab_controls,
                    atlas,
                    RectPx::new(x0, table_y, total_w, table_h),
                    [0.62, 0.50, 0.22],
                    DIALOG_BACKGROUND_DEPTH - 0.00002,
                );
                crate::app::frontend::skirmish_shell_render::chrome::push_solid_rect(
                    &mut tab_controls,
                    atlas,
                    RectPx::new(x0 + 1, table_y + 1, (total_w - 2).max(1), row_h + 2),
                    [0.16, 0.11, 0.06],
                    DIALOG_BACKGROUND_DEPTH - 0.000015,
                );
            }
            let inner_x = x0 + (8.0 * scale_f).round() as i32;
            let inner_w = (total_w - (16.0 * scale_f).round() as i32).max(200);
            let col_name = (inner_w * 38) / 100;
            let col_role = (inner_w * 16) / 100;
            let col_kills = (inner_w * 18) / 100;
            let col_deaths = (inner_w * 12) / 100;
            let col_score = inner_w - col_name - col_role - col_kills - col_deaths;
            let hdr_rgb = [1.0, 0.88, 0.32];
            labels.push(PaintLabel {
                text: "玩家".into(),
                rect: RectPx::new(inner_x, table_y + 2, col_name, row_h),
                align: ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "身份".into(),
                rect: RectPx::new(inner_x + col_name, table_y + 2, col_role, row_h),
                align: ShellAlign::H_CENTER | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "击杀(真人)".into(),
                rect: RectPx::new(inner_x + col_name + col_role, table_y + 2, col_kills, row_h),
                align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "阵亡".into(),
                rect: RectPx::new(inner_x + col_name + col_role + col_kills, table_y + 2, col_deaths, row_h),
                align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            labels.push(PaintLabel {
                text: "FPS积分".into(),
                rect: RectPx::new(inner_x + col_name + col_role + col_kills + col_deaths, table_y + 2, col_score, row_h),
                align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                rgb: hdr_rgb,
                path_a_reveal: None,
            });
            for (idx, row) in state.frontend.last_match_fps_scores.iter().take(shown).enumerate() {
                let y = table_y + 4 + (idx as i32 + 1) * row_h;
                if let Some(atlas) = state.frontend.skirmish_shell_chrome.as_ref() {
                    let stripe = if idx % 2 == 0 {
                        [0.08, 0.08, 0.11]
                    } else {
                        [0.12, 0.11, 0.15]
                    };
                    crate::app::frontend::skirmish_shell_render::chrome::push_solid_rect(
                        &mut tab_controls,
                        atlas,
                        RectPx::new(x0 + 2, y, (total_w - 4).max(1), row_h - 1),
                        stripe,
                        DIALOG_BACKGROUND_DEPTH - 0.000015,
                    );
                }
                let rgb = row.rgb.map(|c| f32::from(c) / 255.0);
                labels.push(PaintLabel {
                    text: row.name.clone().into(),
                    rect: RectPx::new(inner_x, y, col_name, row_h),
                    align: ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.role_tag.clone().into(),
                    rect: RectPx::new(inner_x + col_name, y, col_role, row_h),
                    align: ShellAlign::H_CENTER | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.kills.to_string().into(),
                    rect: RectPx::new(inner_x + col_name + col_role, y, col_kills, row_h),
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.deaths.to_string().into(),
                    rect: RectPx::new(inner_x + col_name + col_role + col_kills, y, col_deaths, row_h),
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
                labels.push(PaintLabel {
                    text: row.score.to_string().into(),
                    rect: RectPx::new(inner_x + col_name + col_role + col_kills + col_deaths, y, col_score, row_h),
                    align: ShellAlign::H_RIGHT | ShellAlign::V_CENTER,
                    rgb,
                    path_a_reveal: None,
                });
            }
        }
    }

    // The family compositor paints the right panel, the monitor, the column
    // or Continue with its caption; the heading and status line are this
    // dialog's own statics.
    let panel = PanelState {
        leaving,
        // The slide engine paints the whole right-panel column; the steady
        // Continue cell is not drawn until the wave ends.
        column: wave.as_ref().map(|wave| wave.button_draws()),
        monitor: monitor_frame,
        ..PanelState::default()
    };
    let title = dialog.page().title_key;
    let mut frame = FamilyFrame::new("Campaign Score Shell", &layout.page, panel, title).on(
        state,
        dialog.id(),
        &tree,
    );
    frame.labels = labels;
    frame.over.controls.extend(tab_controls);
    if let Some(art) = state.frontend.campaign_score_art.as_ref() {
        let background = layout.background;
        let mut background_sprites = Vec::with_capacity(1);
        // Paint mode 1's `Background_Overlay` (`0x0072E730` from
        // `WM_PAINT_Handler 0x00621E90`) draws SCRBK, `0x0060CF00`'s
        // background shape for both dialogs, at `[0x00B0FC1C]` with its
        // native 472x448 or 632x568 size (`0x103` also draws it once
        // before it runs, `0x0072E9F0`). At 1024x768 the origin is the
        // centred (112, 84), never (0, 0).
        shell_paint::push_entry_sized(
            &mut background_sprites,
            art.background,
            background.x as f32,
            background.y as f32,
            [background.w as f32, background.h as f32],
            PARENT_BACKGROUND_DEPTH,
        );
        frame.under.push(TexturedDraw {
            texture: &art.texture,
            instances: background_sprites,
        });
        if let (Some(strip), Some(frame_index)) = (art.scrt.as_ref(), scrt_frame)
            && let Some(entry) = strip.frames.get(frame_index).copied()
        {
            // `WM_PAINT_Handler 0x00621E90` draws the right-panel chrome
            // first, then `RadarBackground 0x0072E920` submits SCRT frame 0
            // at `[0x00B0FC1C]`, plus x=0x50 at 800 pixels and wider.
            let panel = layout.panel;
            let mut panel_sprites = Vec::with_capacity(1);
            shell_paint::push_entry_sized(
                &mut panel_sprites,
                entry,
                panel.x as f32,
                panel.y as f32,
                [panel.w as f32, panel.h as f32],
                DIALOG_BACKGROUND_DEPTH,
            );
            frame.over_panel_art.push(TexturedDraw {
                texture: &strip.texture,
                instances: panel_sprites,
            });
        }
        if active_tab == ScoreboardTab::Rts
            && let (Some(strip), Some(frame_index)) = (art.scra.as_ref(), emblem_frame)
            && let (Some(entry), Some(window)) = (
                strip.frames.get(frame_index).copied(),
                layout.control_rect(SCORE_ART_REGION_STATIC),
            )
            && let Some(sprite) = shell_paint::paint_kind4_static(entry, window, layout.page.scale)
        {
            frame.over_panel_art.push(TexturedDraw {
                texture: &strip.texture,
                instances: vec![sprite],
            });
        }
    } else {
        frame.backdrop = true;
    }
    encode_family_page(state, encoder, destination, frame);
    Ok(true)
}
