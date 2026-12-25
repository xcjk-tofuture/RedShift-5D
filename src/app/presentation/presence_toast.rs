//! Top-right in-game presence notification toasts (player joined / left / disconnected).
//!
//! Presentation-only: never serialized, hashed, or read by deterministic simulation.
//! Rendered alongside `build_text` so it appears cleanly above 2D (normal & zoomed)
//! and 3D (RTS & FPS 1P/3P) views with zero GPU pipeline changes.

use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::ui::game_screen::GameScreen;

const TOAST_LIFETIME_MS: u64 = 5_000;
const TOAST_FADE_MS: u64 = 800;
const MAX_TOASTS: usize = 4;
const DEDUP_WINDOW_MS: u64 = 2_000;

const MARGIN_RIGHT: f32 = 12.0;
const TOP_Y_DEFAULT: f32 = 12.0;
const TOP_Y_BELOW_BUILD_TEXT: f32 = 36.0;
const ACCENT_WIDTH: f32 = 4.0;
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 6.0;
const GAP_Y: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresenceToastKind {
    Joined,
    Left,
    Disconnected,
}

impl PresenceToastKind {
    pub(crate) fn format_text(self, name: &str) -> String {
        match self {
            Self::Joined => format!("{name} 加入了游戏"),
            Self::Left => format!("{name} 退出了游戏"),
            Self::Disconnected => format!("{name} 已断开连接"),
        }
    }

    fn accent_rgb(self) -> [f32; 3] {
        match self {
            Self::Joined => [0.28, 0.88, 0.50],
            Self::Left => [0.96, 0.68, 0.28],
            Self::Disconnected => [0.95, 0.36, 0.32],
        }
    }

    fn text_rgb(self) -> [f32; 3] {
        match self {
            Self::Joined => [0.88, 1.0, 0.92],
            Self::Left => [1.0, 0.94, 0.82],
            Self::Disconnected => [1.0, 0.86, 0.84],
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PresenceToastEntry {
    pub(crate) text: String,
    pub(crate) kind: PresenceToastKind,
    pub(crate) created_ms: u64,
}

#[derive(Default)]
pub(crate) struct PresenceToasts {
    entries: Vec<PresenceToastEntry>,
}

impl PresenceToasts {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn push(&mut self, text: String, kind: PresenceToastKind, now_ms: u64) {
        self.entries
            .retain(|entry| now_ms.saturating_sub(entry.created_ms) < TOAST_LIFETIME_MS);
        let duplicate = self.entries.iter().any(|entry| {
            entry.kind == kind
                && entry.text == text
                && now_ms.saturating_sub(entry.created_ms) < DEDUP_WINDOW_MS
        });
        if duplicate {
            return;
        }
        self.entries.insert(
            0,
            PresenceToastEntry {
                text,
                kind,
                created_ms: now_ms,
            },
        );
        self.entries.truncate(MAX_TOASTS);
    }

    pub(crate) fn active_entries(&self, now_ms: u64) -> Vec<(&PresenceToastEntry, f32)> {
        let fade_start = TOAST_LIFETIME_MS.saturating_sub(TOAST_FADE_MS);
        let mut out = Vec::new();
        for entry in &self.entries {
            let age = now_ms.saturating_sub(entry.created_ms);
            if age >= TOAST_LIFETIME_MS {
                continue;
            }
            let alpha = if age <= fade_start {
                1.0
            } else {
                let remaining = TOAST_LIFETIME_MS - age;
                (remaining as f32 / TOAST_FADE_MS as f32).clamp(0.0, 1.0)
            };
            out.push((entry, alpha));
        }
        out
    }
}

/// Top-right anchor width for the current view mode (2D tactical or 3D full-screen).
fn toast_view_right_edge(state: &AppState) -> f32 {
    if state.match_state.input.camera_3d.enabled && state.match_state.input.camera_3d.fps_active {
        state.render_width() as f32
    } else {
        crate::app::input::camera::tactical_viewport_size(state).0 as f32
    }
}

pub(crate) fn build_instances(state: &AppState) -> (Vec<SpriteInstance>, Vec<SpriteInstance>) {
    if state.frontend.screen != GameScreen::InGame
        || (state.platform.capture_client_size.is_some()
            && state.platform.capture_presentation.map_picture)
    {
        return (Vec::new(), Vec::new());
    }
    let now_ms = state
        .match_state
        .match_presentation
        .tooltip_epoch
        .elapsed()
        .as_millis() as u64;
    let active = state
        .match_state
        .match_presentation
        .presence_toasts
        .active_entries(now_ms);
    if active.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let view_width = toast_view_right_edge(state);
    let camera = crate::app::input::camera::battlefield_lane_camera(state);
    let font = &state.renderer.bit_font;
    let text_height = font.cell_height() as f32;
    let mut y = if crate::rules::PHOBOS_ENABLED && crate::app::phobos_version::SHOWS_DESCRIPTION {
        TOP_Y_BELOW_BUILD_TEXT
    } else {
        TOP_Y_DEFAULT
    };

    let mut fills = Vec::with_capacity(active.len() * 2);
    let mut texts = Vec::new();
    for (entry, alpha) in active {
        let text_width = font.text_width(&entry.text) as f32;
        let box_w = ACCENT_WIDTH + PAD_X * 2.0 + text_width;
        let box_h = text_height + PAD_Y * 2.0;
        let box_x = (view_width - box_w - MARGIN_RIGHT).max(4.0);
        // Dark translucent card background
        fills.push(SpriteInstance {
            position: [box_x + camera[0], y + camera[1]],
            size: [box_w, box_h],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: [0.04, 0.06, 0.10],
            alpha: 0.80 * alpha,
            ..Default::default()
        });
        // Colored left accent strip
        fills.push(SpriteInstance {
            position: [box_x + camera[0], y + camera[1]],
            size: [ACCENT_WIDTH, box_h],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: entry.kind.accent_rgb(),
            alpha: 0.95 * alpha,
            ..Default::default()
        });
        texts.extend(font.build_text(
            &entry.text,
            box_x + ACCENT_WIDTH + PAD_X,
            y + PAD_Y,
            alpha,
            0.0,
            entry.kind.text_rgb(),
            camera,
        ));
        y += box_h + GAP_Y;
    }
    (fills, texts)
}

#[cfg(all(test, tests_app_presentation))]
mod tests {
    use super::*;

    #[test]
    fn presence_toasts_dedup_cap_and_fade() {
        let mut toasts = PresenceToasts::default();
        assert!(toasts.active_entries(0).is_empty());

        toasts.push("Alice 加入了游戏".to_owned(), PresenceToastKind::Joined, 1_000);
        // Duplicate within dedup window is ignored
        toasts.push("Alice 加入了游戏".to_owned(), PresenceToastKind::Joined, 2_500);
        assert_eq!(toasts.active_entries(2_500).len(), 1);

        // Same text after dedup window is accepted again
        toasts.push("Alice 加入了游戏".to_owned(), PresenceToastKind::Joined, 3_500);
        assert_eq!(toasts.active_entries(3_500).len(), 2);

        // Max 4 entries kept (newest first)
        for i in 0..6 {
            toasts.push(
                format!("P{i} 退出了游戏"),
                PresenceToastKind::Left,
                4_000 + i * 100,
            );
        }
        let active = toasts.active_entries(4_600);
        assert_eq!(active.len(), MAX_TOASTS);
        assert_eq!(active[0].0.text, "P5 退出了游戏");

        // Full alpha before fade window, partial during fade, gone after lifetime
        let mut single = PresenceToasts::default();
        single.push("Bob 已断开连接".to_owned(), PresenceToastKind::Disconnected, 0);
        assert!((single.active_entries(4_000)[0].1 - 1.0).abs() < 1e-5);
        let mid_alpha = single.active_entries(4_600)[0].1;
        assert!(mid_alpha > 0.0 && mid_alpha < 1.0);
        assert!(single.active_entries(5_000).is_empty());
    }

    #[test]
    fn presence_toast_text_formats_chinese() {
        assert_eq!(PresenceToastKind::Joined.format_text("张三"), "张三 加入了游戏");
        assert_eq!(PresenceToastKind::Left.format_text("李四"), "李四 退出了游戏");
        assert_eq!(
            PresenceToastKind::Disconnected.format_text("王五"),
            "王五 已断开连接"
        );
    }
}
