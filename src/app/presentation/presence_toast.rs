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
const BANNER_LIFETIME_MS: u64 = 3_800;
const BANNER_FADE_MS: u64 = 700;
const BANNER_TOP_Y: f32 = 52.0;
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

#[derive(Clone, Debug)]
pub(crate) struct KillAnnouncementBanner {
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) accent_rgb: [f32; 3],
    pub(crate) title_rgb: [f32; 3],
    pub(crate) created_ms: u64,
}

fn clean_label(raw: &str) -> String {
    raw.trim().chars().filter(|c| !c.is_control()).collect()
}

#[derive(Default)]
pub(crate) struct PresenceToasts {
    entries: Vec<PresenceToastEntry>,
    kill_banner: Option<KillAnnouncementBanner>,
    match_human_kills: u32,
    kill_streaks: std::collections::BTreeMap<i8, u32>,
}

impl PresenceToasts {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.kill_banner = None;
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

    /// Record a human-vs-human FPS kill: pushes a top-right kill feed entry AND
    /// updates the center-top special broadcast banner (First Blood, streaks, headshot).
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

        let feed_text = match (unit.as_deref(), headshot) {
            (Some(u), true) => format!("{killer} [爆头·{u}] 击杀 {victim}"),
            (Some(u), false) => format!("{killer} [{u}] 击杀 {victim}"),
            (None, true) => format!("{killer} [爆头] 击杀 {victim}"),
            (None, false) => format!("{killer} 击杀 {victim}"),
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

        let title = if self.match_human_kills == 1 {
            "★ 首次真人击杀 · FIRST BLOOD ★".to_owned()
        } else if streak >= 5 {
            format!("★ 无人能挡 · {streak} 连杀 ★")
        } else if streak == 4 {
            "★ 四连绝世 · QUADRA KILL ★".to_owned()
        } else if streak == 3 {
            "★ 三连击杀 · TRIPLE KILL ★".to_owned()
        } else if streak == 2 {
            "★ 双杀 · DOUBLE KILL ★".to_owned()
        } else if headshot {
            "★ 精准爆头击杀 · HEADSHOT ★".to_owned()
        } else {
            "★ 真人击杀播报 ★".to_owned()
        };
        let verb = if headshot { "爆头击杀了" } else { "击杀了" };
        let subtitle = match unit.as_deref() {
            Some(u) => format!("{killer} ({u}) {verb} {victim}"),
            None => format!("{killer} {verb} {victim}"),
        };
        let (accent_rgb, title_rgb) = if local_source == Some(killer_source) {
            ([1.0, 0.80, 0.20], [1.0, 0.96, 0.72])
        } else if local_source == Some(victim_source) {
            ([0.96, 0.22, 0.22], [1.0, 0.80, 0.80])
        } else {
            ([1.0, 0.48, 0.18], [1.0, 0.92, 0.78])
        };
        self.kill_banner = Some(KillAnnouncementBanner {
            title: title.clone(),
            subtitle: subtitle.clone(),
            accent_rgb,
            title_rgb,
            created_ms: now_ms,
        });
        (feed_text, format!("{title} {subtitle}"))
    }

    pub(crate) fn active_banner(&self, now_ms: u64) -> Option<(&KillAnnouncementBanner, f32)> {
        let banner = self.kill_banner.as_ref()?;
        let age = now_ms.saturating_sub(banner.created_ms);
        if age >= BANNER_LIFETIME_MS {
            return None;
        }
        let fade_start = BANNER_LIFETIME_MS.saturating_sub(BANNER_FADE_MS);
        let alpha = if age <= fade_start {
            1.0
        } else {
            let remaining = BANNER_LIFETIME_MS - age;
            (remaining as f32 / BANNER_FADE_MS as f32).clamp(0.0, 1.0)
        };
        Some((banner, alpha))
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
    let toasts = &state.match_state.match_presentation.presence_toasts;
    let active = toasts.active_entries(now_ms);
    let active_banner = toasts.active_banner(now_ms);
    if active.is_empty() && active_banner.is_none() {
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

    let mut fills = Vec::with_capacity(active.len() * 2 + 5);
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

    if let Some((banner, alpha)) = active_banner {
        let title_w = font.text_width(&banner.title) as f32;
        let sub_w = font.text_width(&banner.subtitle) as f32;
        let box_w = title_w.max(sub_w) + 36.0;
        let box_h = text_height * 2.0 + 20.0;
        let box_x = ((view_width - box_w) * 0.5).max(8.0);
        let box_y = BANNER_TOP_Y;
        // Translucent dark crimson-charcoal announcement panel
        fills.push(SpriteInstance {
            position: [box_x + camera[0], box_y + camera[1]],
            size: [box_w, box_h],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: [0.08, 0.03, 0.04],
            alpha: 0.86 * alpha,
            ..Default::default()
        });
        // Glowing top & bottom borders
        fills.push(SpriteInstance {
            position: [box_x + camera[0], box_y + camera[1]],
            size: [box_w, 2.0],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: banner.accent_rgb,
            alpha: 0.95 * alpha,
            ..Default::default()
        });
        fills.push(SpriteInstance {
            position: [box_x + camera[0], box_y + box_h - 2.0 + camera[1]],
            size: [box_w, 2.0],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: banner.accent_rgb,
            alpha: 0.95 * alpha,
            ..Default::default()
        });
        // Left & right accent bars
        fills.push(SpriteInstance {
            position: [box_x + camera[0], box_y + camera[1]],
            size: [ACCENT_WIDTH, box_h],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: banner.accent_rgb,
            alpha: 0.95 * alpha,
            ..Default::default()
        });
        fills.push(SpriteInstance {
            position: [box_x + box_w - ACCENT_WIDTH + camera[0], box_y + camera[1]],
            size: [ACCENT_WIDTH, box_h],
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            tint: banner.accent_rgb,
            alpha: 0.95 * alpha,
            ..Default::default()
        });
        let title_x = box_x + (box_w - title_w) * 0.5;
        let sub_x = box_x + (box_w - sub_w) * 0.5;
        texts.extend(font.build_text(
            &banner.title,
            title_x,
            box_y + 7.0,
            alpha,
            0.0,
            banner.title_rgb,
            camera,
        ));
        texts.extend(font.build_text(
            &banner.subtitle,
            sub_x,
            box_y + 11.0 + text_height,
            alpha,
            0.0,
            [1.0, 0.96, 0.92],
            camera,
        ));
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
        let (feed1, _) = toasts.record_human_kill(
            0,
            1,
            "Alice",
            "Bob",
            Some("灰熊坦克"),
            false,
            Some(0),
            1_000,
        );
        assert_eq!(feed1, "Alice [灰熊坦克] 击杀 Bob");
        let (b1, a1) = toasts.active_banner(1_500).unwrap();
        assert!(b1.title.contains("FIRST BLOOD"));
        assert!((a1 - 1.0).abs() < 1e-5);

        // Double kill with headshot
        let (feed2, _) =
            toasts.record_human_kill(0, 2, "Alice", "Carol", Some("狙击手"), true, Some(0), 2_000);
        assert_eq!(feed2, "Alice [爆头·狙击手] 击杀 Carol");
        let (b2, _) = toasts.active_banner(2_100).unwrap();
        assert!(b2.title.contains("DOUBLE KILL"));
        assert!(b2.subtitle.contains("爆头击杀了"));

        // Triple kill
        toasts.record_human_kill(0, 1, "Alice", "Bob", None, false, Some(0), 3_000);
        assert!(toasts.active_banner(3_100).unwrap().0.title.contains("TRIPLE KILL"));

        // Victim kills Alice -> Alice's streak resets, Bob gets headshot banner (not first blood)
        toasts.record_human_kill(1, 0, "Bob", "Alice", None, true, Some(0), 4_000);
        assert!(toasts.active_banner(4_100).unwrap().0.title.contains("HEADSHOT"));
        // Next kill by Alice starts fresh (not 4-kill streak)
        toasts.record_human_kill(0, 1, "Alice", "Bob", None, false, Some(0), 5_000);
        assert!(toasts.active_banner(5_100).unwrap().0.title.contains("真人击杀播报"));

        // Banner fades near end and disappears after BANNER_LIFETIME_MS
        let mid_alpha = toasts.active_banner(5_000 + BANNER_LIFETIME_MS - 350).unwrap().1;
        assert!(mid_alpha > 0.0 && mid_alpha < 1.0);
        assert!(toasts.active_banner(5_000 + BANNER_LIFETIME_MS).is_none());
        // Kill feed entries remain visible longer than banner
        assert_eq!(toasts.active_entries(5_000 + 2_000).len(), 5);
    }
}
