//! Top-right in-game presence notification toasts (player joined / left / disconnected).
//!
//! Presentation-only: never serialized, hashed, or read by deterministic simulation.
//! Rendered alongside `build_text` so it appears cleanly above 2D (normal & zoomed)
//! and 3D (RTS & FPS 1P/3P) views with zero GPU pipeline changes.

use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::ui::game_screen::GameScreen;

const TOAST_LIFETIME_MS: u64 = 5_000;
const KILL_TOAST_LIFETIME_MS: u64 = 6_500;
const TOAST_FADE_MS: u64 = 800;
const MAX_TOASTS: usize = 6;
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
    HumanKill {
        headshot: bool,
        involves_local: bool,
    },
}

impl PresenceToastKind {
    pub(crate) fn format_text(self, name: &str) -> String {
        match self {
            Self::Joined => format!("{name} 加入了游戏"),
            Self::Left => format!("{name} 退出了游戏"),
            Self::Disconnected => format!("{name} 已断开连接"),
            Self::HumanKill { .. } => name.to_owned(),
        }
    }

    fn lifetime_ms(self) -> u64 {
        match self {
            Self::HumanKill { .. } => KILL_TOAST_LIFETIME_MS,
            _ => TOAST_LIFETIME_MS,
        }
    }

    fn accent_rgb(self) -> [f32; 3] {
        match self {
            Self::Joined => [0.28, 0.88, 0.50],
            Self::Left => [0.96, 0.68, 0.28],
            Self::Disconnected => [0.95, 0.36, 0.32],
            Self::HumanKill {
                headshot,
                involves_local,
            } => {
                if headshot || involves_local {
                    [1.0, 0.78, 0.18]
                } else {
                    [0.98, 0.30, 0.24]
                }
            }
        }
    }

    fn text_rgb(self) -> [f32; 3] {
        match self {
            Self::Joined => [0.88, 1.0, 0.92],
            Self::Left => [1.0, 0.94, 0.82],
            Self::Disconnected => [1.0, 0.86, 0.84],
            Self::HumanKill {
                headshot,
                involves_local,
            } => {
                if headshot || involves_local {
                    [1.0, 0.96, 0.80]
                } else {
                    [1.0, 0.88, 0.86]
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PresenceToastEntry {
    pub(crate) text: String,
    pub(crate) kind: PresenceToastKind,
    pub(crate) created_ms: u64,
}

fn clean_label(raw: &str) -> String {
    raw.trim().chars().filter(|c| !c.is_control()).collect()
}

#[derive(Default)]
pub(crate) struct PresenceToasts {
    entries: Vec<PresenceToastEntry>,
    match_human_kills: u32,
    kill_streaks: std::collections::BTreeMap<i8, u32>,
}

impl PresenceToasts {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.match_human_kills = 0;
        self.kill_streaks.clear();
    }

    pub(crate) fn push(&mut self, text: String, kind: PresenceToastKind, now_ms: u64) {
        self.entries
            .retain(|entry| now_ms.saturating_sub(entry.created_ms) < entry.kind.lifetime_ms());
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

    /// Record a human-vs-human FPS kill: pushes a top-right kill feed entry for
    /// everyone and returns `(feed_text, personal_center_banner)` so the killer
    /// can stack the special announcement onto their personal center FPS score feed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_human_kill(
        &mut self,
        killer_source: i8,
        victim_source: i8,
        killer_name: &str,
        victim_name: &str,
        unit_label: Option<&str>,
        headshot: bool,
        local_source: Option<i8>,
        now_ms: u64,
    ) -> (String, String) {
        let killer = clean_label(killer_name);
        let victim = clean_label(victim_name);
        let killer = if killer.is_empty() { "玩家" } else { killer.as_str() };
        let victim = if victim.is_empty() { "玩家" } else { victim.as_str() };
        let unit = unit_label
            .map(clean_label)
            .filter(|u| !u.is_empty());

        self.match_human_kills = self.match_human_kills.saturating_add(1);
        self.kill_streaks.insert(victim_source, 0);
        let streak = {
            let s = self.kill_streaks.entry(killer_source).or_insert(0);
            *s = s.saturating_add(1);
            *s
        };

        let base_text = match (unit.as_deref(), headshot) {
            (Some(u), true) => format!("{killer} [爆头·{u}] 击杀 {victim}"),
            (Some(u), false) => format!("{killer} [{u}] 击杀 {victim}"),
            (None, true) => format!("{killer} [爆头] 击杀 {victim}"),
            (None, false) => format!("{killer} 击杀 {victim}"),
        };
        let (zh_tag, hud_prefix) = if self.match_human_kills == 1 {
            (Some("首杀".to_owned()), "FIRST BLOOD".to_owned())
        } else if streak >= 5 {
            (Some(format!("{streak}连杀")), format!("{streak} KILL STREAK"))
        } else if streak == 4 {
            (Some("四连杀".to_owned()), "QUADRA KILL".to_owned())
        } else if streak == 3 {
            (Some("三连杀".to_owned()), "TRIPLE KILL".to_owned())
        } else if streak == 2 {
            (Some("双杀".to_owned()), "DOUBLE KILL".to_owned())
        } else if headshot {
            (None, "HEADSHOT".to_owned())
        } else {
            (None, "PLAYER KILLED".to_owned())
        };
        let feed_text = match zh_tag.as_deref() {
            Some(tag) => format!("【{tag}】{base_text}"),
            None => base_text,
        };
        let involves_local =
            local_source == Some(killer_source) || local_source == Some(victim_source);
        self.push(
            feed_text.clone(),
            PresenceToastKind::HumanKill {
                headshot,
                involves_local,
            },
            now_ms,
        );

        let ascii_victim: String = victim
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .take(16)
            .collect();
        let personal_label = if ascii_victim.is_empty() {
            hud_prefix
        } else if hud_prefix == "PLAYER KILLED" {
            format!("PLAYER KILLED {}", ascii_victim.to_ascii_uppercase())
        } else {
            format!("{hud_prefix} - {}", ascii_victim.to_ascii_uppercase())
        };
        (feed_text, personal_label)
    }

    pub(crate) fn active_entries(&self, now_ms: u64) -> Vec<(&PresenceToastEntry, f32)> {
        let mut out = Vec::new();
        for entry in &self.entries {
            let lifetime = entry.kind.lifetime_ms();
            let fade_start = lifetime.saturating_sub(TOAST_FADE_MS);
            let age = now_ms.saturating_sub(entry.created_ms);
            if age >= lifetime {
                continue;
            }
            let alpha = if age <= fade_start {
                1.0
            } else {
                let remaining = lifetime - age;
                (remaining as f32 / TOAST_FADE_MS as f32).clamp(0.0, 1.0)
            };
            out.push((entry, alpha));
        }
        out
    }
}

/// Right edge of the battlefield, left of the sidebar column (radar), in every
/// view mode: the sidebar stays on screen in 3D and FPS views too.
fn toast_view_right_edge(state: &AppState) -> f32 {
    crate::app::input::camera::tactical_viewport_size(state).0 as f32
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
    let toasts = &state.match_state.match_presentation.presence_toasts;
    let active = toasts.active_entries(now_ms);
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

        // Max 6 entries kept (newest first)
        for i in 0..8 {
            toasts.push(
                format!("P{i} 退出了游戏"),
                PresenceToastKind::Left,
                4_000 + i * 100,
            );
        }
        let active = toasts.active_entries(4_800);
        assert_eq!(active.len(), MAX_TOASTS);
        assert_eq!(active[0].0.text, "P7 退出了游戏");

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

    #[test]
    fn human_kill_broadcast_streaks_reset_and_kill_feed() {
        let mut toasts = PresenceToasts::default();

        // First blood with unit label
        let (feed1, personal1) = toasts.record_human_kill(
            0,
            1,
            "Alice",
            "Bob",
            Some("灰熊坦克"),
            false,
            Some(0),
            1_000,
        );
        assert_eq!(feed1, "【首杀】Alice [灰熊坦克] 击杀 Bob");
        assert_eq!(personal1, "FIRST BLOOD - BOB");

        // Double kill with headshot
        let (feed2, personal2) =
            toasts.record_human_kill(0, 2, "Alice", "Carol", Some("狙击手"), true, Some(0), 2_000);
        assert_eq!(feed2, "【双杀】Alice [爆头·狙击手] 击杀 Carol");
        assert_eq!(personal2, "DOUBLE KILL - CAROL");

        // Triple kill
        let (feed3, personal3) =
            toasts.record_human_kill(0, 1, "Alice", "Bob", None, false, Some(0), 3_000);
        assert_eq!(feed3, "【三连杀】Alice 击杀 Bob");
        assert_eq!(personal3, "TRIPLE KILL - BOB");

        // Victim kills Alice -> Alice's streak resets, Bob gets headshot (not first blood)
        let (feed4, personal4) =
            toasts.record_human_kill(1, 0, "Bob", "Alice", None, true, Some(0), 4_000);
        assert_eq!(feed4, "Bob [爆头] 击杀 Alice");
        assert_eq!(personal4, "HEADSHOT - ALICE");

        // Next kill by Alice starts fresh (not 4-kill streak)
        let (feed5, personal5) =
            toasts.record_human_kill(0, 1, "Alice", "Bob", None, false, Some(0), 5_000);
        assert_eq!(feed5, "Alice 击杀 Bob");
        assert_eq!(personal5, "PLAYER KILLED BOB");

        // All 5 kill feed entries remain visible in top-right feed
        assert_eq!(toasts.active_entries(5_000 + 2_000).len(), 5);
    }
}
