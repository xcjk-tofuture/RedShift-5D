//! Modern two-pane in-game Minecraft shaderpack, time-of-day, weather, and 3D style
//! settings panel (`F8` to toggle, `Shift+F8` to quick-cycle packs, `Esc` to close).
//!
//! Built exclusively around **real unmodified Iris/OptiFine `.zip` / folder packs**
//! loaded from `shaderpacks/` (zero fake hardcoded presets).
//!
//! Layout:
//! - **Left Sidebar**: vertical shaderpack list with `汉化` badges + `3D 画质风格` button
//! - **Top Bar**: time-of-day quick presets + draggable 24h slider + weather pills + intensity slider
//! - **Main Area**: breadcrumb navigation, directly clickable profile pills, 2-column card grid
//!   with visual ON/OFF toggle switches, `‹ ›` steppers, draggable option sliders, and mouse-wheel scroll
//! - **Footer**: hover option comment (`option.<NAME>.comment`) or honest per-pass compile status

use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::render::bit_font::TextRaster;
use crate::render::mc_shaderpack::{McTimePhase, McWeatherKind};
use crate::render::shell_text::ScissorRect;
use winit::event::MouseButton;

/// Sentinel drag row IDs stored inside `mc_shader_drag_row`.
const DRAG_TIME_SLIDER: usize = 10_001;
const DRAG_WEATHER_SLIDER: usize = 10_002;
const DRAG_WAVE_FREQ: usize = 10_003;
const DRAG_WAVE_AMP: usize = 10_004;
const DRAG_WATER_REFL: usize = 10_005;
const DRAG_OPTION_BASE: usize = 20_000;
const DRAG_LIVE_BASE: usize = 30_000;
const LIVE_IRIS_TAB: &str = "__LIVE_IRIS__";

/// Guaranteed-live 3D visual controls wired directly into `world_3d.wgsl` and `mc_post.wgsl`.
/// Every single slider here measurably changes rendered pixels with zero placebo options.
struct LiveControlSpec {
    label: &'static str,
    comment: &'static str,
    lo: f32,
    hi: f32,
    unit: &'static str,
}

const LIVE_CONTROLS: [LiveControlSpec; 18] = [
    LiveControlSpec { label: "云量密度", comment: "控制 3D 体积云覆盖率（0%=无云，100%=浓云）", lo: 0.0, hi: 1.0, unit: "%" },
    LiveControlSpec { label: "云层高度", comment: "调整体积云层海拔高度（0.5x..2.0x）", lo: 0.5, hi: 2.0, unit: "x" },
    LiveControlSpec { label: "云层速度", comment: "调整云层随风飘移速度（0=静止）", lo: 0.0, hi: 2.5, unit: "x" },
    LiveControlSpec { label: "星空亮度", comment: "调整夜晚星空与银河可见亮度", lo: 0.0, hi: 2.0, unit: "%" },
    LiveControlSpec { label: "夜晚亮度", comment: "调整夜间天空与月光环境照明亮度（避免死黑）", lo: 0.4, hi: 2.0, unit: "x" },
    LiveControlSpec { label: "波纹密度", comment: "直接修改水面波纹数量/频率", lo: 0.35, hi: 2.8, unit: "x" },
    LiveControlSpec { label: "浪高", comment: "直接修改水面波浪起伏高度与法线斜率", lo: 0.2, hi: 2.4, unit: "x" },
    LiveControlSpec { label: "水流速度", comment: "直接修改水面波浪流动速度", lo: 0.2, hi: 2.6, unit: "x" },
    LiveControlSpec { label: "水面反射", comment: "调整水面天空/建筑镜面反射强度", lo: 0.5, hi: 2.0, unit: "x" },
    LiveControlSpec { label: "水下焦散", comment: "调整浅水区光斑焦散闪烁强度", lo: 0.0, hi: 2.5, unit: "x" },
    LiveControlSpec { label: "地形凹凸", comment: "草地抬高、沙地凹陷与悬崖岩层立体置换强度", lo: 0.0, hi: 1.5, unit: "x" },
    LiveControlSpec { label: "曝光度", comment: "整体画面明亮曝光调节", lo: 0.45, hi: 2.0, unit: "x" },
    LiveControlSpec { label: "饱和度", comment: "色彩鲜艳程度（避免过饱和失真）", lo: 0.4, hi: 1.8, unit: "x" },
    LiveControlSpec { label: "对比度", comment: "明暗层次对比度调节", lo: 0.65, hi: 1.65, unit: "x" },
    LiveControlSpec { label: "锐化清晰", comment: "抗振铃细节微锐化增强", lo: 0.0, hi: 0.65, unit: "%" },
    LiveControlSpec { label: "泛光强度", comment: "HDR 亮部柔和泛光强度", lo: 0.0, hi: 0.65, unit: "%" },
    LiveControlSpec { label: "丁达尔光束", comment: "太阳/月亮方向屏幕空间体积光束强度", lo: 0.0, hi: 0.55, unit: "%" },
    LiveControlSpec { label: "雾气浓度", comment: "远处大气透视雾气浓度", lo: 0.0, hi: 0.35, unit: "%" },
];

fn get_live_control_val(
    pack: &crate::render::mc_shaderpack::McShaderpackConfig,
    env: &crate::render::mc_shaderpack::McEnvironmentState,
    idx: usize,
) -> f32 {
    match idx {
        0 => pack.cloud_density,
        1 => pack.cloud_height,
        2 => pack.cloud_speed,
        3 => pack.star_brightness,
        4 => pack.night_brightness,
        5 => pack.water_wave_freq,
        6 => pack.water_wave_amp,
        7 => pack.water_wave_speed,
        8 => pack.water_reflect_boost,
        9 => pack.water_caustics,
        10 => env.terrain_relief,
        11 => pack.exposure,
        12 => pack.saturation,
        13 => pack.contrast,
        14 => pack.sharpen_strength,
        15 => if pack.bloom_enabled { pack.bloom_strength } else { 0.0 },
        16 => if pack.light_shafts_enabled { pack.light_shaft_strength } else { 0.0 },
        _ => pack.fog_density,
    }
}

fn set_live_control_norm(
    world_3d: &mut crate::render::world_3d::World3DRenderer,
    idx: usize,
    norm: f32,
) {
    let spec = &LIVE_CONTROLS[idx.min(LIVE_CONTROLS.len() - 1)];
    let v = spec.lo + (spec.hi - spec.lo) * norm.clamp(0.0, 1.0);
    if idx == 10 {
        let env = world_3d.mc_env_mut();
        env.terrain_relief = v;
        env.sanitize();
        return;
    }
    let p = world_3d.active_mc_shaderpack_mut();
    match idx {
        0 => p.cloud_density = v,
        1 => p.cloud_height = v,
        2 => p.cloud_speed = v,
        3 => p.star_brightness = v,
        4 => p.night_brightness = v,
        5 => p.water_wave_freq = v,
        6 => p.water_wave_amp = v,
        7 => p.water_wave_speed = v,
        8 => p.water_reflect_boost = v,
        9 => p.water_caustics = v,
        11 => p.exposure = v,
        12 => p.saturation = v,
        13 => p.contrast = v,
        14 => p.sharpen_strength = v,
        15 => {
            p.bloom_enabled = v > 0.01;
            p.bloom_strength = v;
        }
        16 => {
            p.light_shafts_enabled = v > 0.01;
            p.light_shaft_strength = v;
        }
        _ => p.fog_density = v,
    }
    p.sanitize();
}

fn live_iris_entries(ip: &crate::render::iris_pack::IrisPack) -> Vec<String> {
    let mut keys: Vec<String> = ip
        .options
        .keys()
        .filter(|k| crate::render::mc_shaderpack::McShaderpackConfig::is_iris_option_live(k))
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn format_live_val(spec: &LiveControlSpec, v: f32) -> String {
    if spec.unit == "%" {
        let pct = if spec.hi <= 1.0 { v * 100.0 } else { v * 50.0 };
        format!("{}%", pct.round() as i32)
    } else {
        format!("{v:.2}x")
    }
}

const GRID_COLS: usize = 2;
const GRID_ROWS: usize = 5;
const GRID_PAGE_SIZE: usize = GRID_COLS * GRID_ROWS;

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn inset(self, d: f32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - d * 2.0).max(0.0),
            h: (self.h - d * 2.0).max(0.0),
        }
    }
}

struct Layout {
    unit: f32,
    pad: f32,
    line: f32,
    panel: Rect,
    btn_reload: Rect,
    btn_reset: Rect,
    btn_close: Rect,
    sidebar: Rect,
    pack_cards: Vec<(usize, Rect)>,
    btn_style3d: Rect,
    // Environment bars (top of right pane)
    btn_time_auto: Rect,
    phase_btns: Vec<(McTimePhase, Rect)>,
    time_slider: Rect,
    weather_btns: Vec<(McWeatherKind, Rect)>,
    weather_slider: Rect,
    water_freq_slider: Rect,
    water_amp_slider: Rect,
    water_refl_slider: Rect,
    // Subheader (breadcrumb + directly clickable profile pills)
    btn_back: Rect,
    profile_btns: Vec<(String, Rect)>,
    // Main 2-column grid area
    grid_area: Rect,
    cards: Vec<(usize, Rect, Rect)>, // (visible_slot_idx, card_rect, control_rect)
    scrollbar_track: Rect,
    footer: Rect,
}

fn compute_layout(
    state: &AppState,
    pack_count: usize,
    profile_names: &[String],
) -> Option<Layout> {
    let gpu = &state.renderer.gpu;
    let w = gpu.config.width as f32;
    let h = gpu.config.height as f32;
    if w < 320.0 || h < 240.0 {
        return None;
    }
    let unit = (h / 720.0).clamp(0.75, 1.45);
    let pad = (16.0 * unit).round();
    let line = (28.0 * unit).round();

    let pw = (980.0 * unit).min(w - 28.0).round();
    let ph = (560.0 * unit).min(h - 28.0).round();
    let px = ((w - pw) * 0.5).round();
    let py = ((h - ph) * 0.5).round();
    let panel = Rect {
        x: px,
        y: py,
        w: pw,
        h: ph,
    };

    // Header buttons
    let btn_h = (28.0 * unit).round();
    let btn_w = (68.0 * unit).round();
    let gap = (8.0 * unit).round();
    let header_y = py + (12.0 * unit).round();
    let btn_close = Rect {
        x: px + pw - pad - btn_w,
        y: header_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reset = Rect {
        x: btn_close.x - gap - btn_w,
        y: header_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reload = Rect {
        x: btn_reset.x - gap - btn_w,
        y: header_y,
        w: btn_w,
        h: btn_h,
    };

    let body_top = py + (52.0 * unit).round();
    let footer_h = (36.0 * unit).round();
    let footer = Rect {
        x: px + pad,
        y: py + ph - footer_h - (6.0 * unit).round(),
        w: pw - pad * 2.0,
        h: footer_h,
    };
    let body_h = (footer.y - body_top - (10.0 * unit).round()).max(120.0);

    // Left sidebar: vertical shaderpack list
    let sb_w = (232.0 * unit).round();
    let sidebar = Rect {
        x: px + pad,
        y: body_top,
        w: sb_w,
        h: body_h,
    };
    let btn_style3d = Rect {
        x: sidebar.x + (8.0 * unit).round(),
        y: sidebar.y + sidebar.h - (42.0 * unit).round(),
        w: sidebar.w - (16.0 * unit).round(),
        h: (34.0 * unit).round(),
    };
    let list_top = sidebar.y + (34.0 * unit).round();
    let list_bottom = btn_style3d.y - (10.0 * unit).round();
    let card_h = (38.0 * unit).round();
    let card_gap = (6.0 * unit).round();
    let mut pack_cards = Vec::with_capacity(pack_count);
    let mut cy = list_top;
    for idx in 0..pack_count {
        if cy + card_h > list_bottom + 2.0 {
            break;
        }
        pack_cards.push((
            idx,
            Rect {
                x: sidebar.x + (8.0 * unit).round(),
                y: cy,
                w: sidebar.w - (16.0 * unit).round(),
                h: card_h,
            },
        ));
        cy += card_h + card_gap;
    }

    // Right main pane
    let main_x = sidebar.x + sidebar.w + (14.0 * unit).round();
    let main_w = px + pw - pad - main_x;

    // Environment card (Time + Weather + Water always accessible)
    let env_h = (110.0 * unit).round();
    let env_y = body_top;
    let row_h = (26.0 * unit).round();
    let t_y = env_y + (8.0 * unit).round();
    let w_y = t_y + row_h + (8.0 * unit).round();
    let aq_y = w_y + row_h + (8.0 * unit).round();

    let lbl_w = (44.0 * unit).round();
    let auto_w = (62.0 * unit).round();
    let btn_time_auto = Rect {
        x: main_x + lbl_w + (8.0 * unit).round(),
        y: t_y,
        w: auto_w,
        h: row_h,
    };
    let phases = [
        McTimePhase::Dawn,
        McTimePhase::Day,
        McTimePhase::Dusk,
        McTimePhase::Night,
    ];
    let pbtn_w = (54.0 * unit).round();
    let mut px_cur = btn_time_auto.x + btn_time_auto.w + (6.0 * unit).round();
    let mut phase_btns = Vec::with_capacity(phases.len());
    for ph_kind in phases {
        phase_btns.push((
            ph_kind,
            Rect {
                x: px_cur,
                y: t_y,
                w: pbtn_w,
                h: row_h,
            },
        ));
        px_cur += pbtn_w + (4.0 * unit).round();
    }
    let time_slider = Rect {
        x: px_cur + (8.0 * unit).round(),
        y: t_y + (8.0 * unit).round(),
        w: (main_x + main_w - (px_cur + (16.0 * unit).round()) - (46.0 * unit).round()).max(80.0),
        h: (12.0 * unit).round(),
    };

    let weathers = [
        McWeatherKind::Clear,
        McWeatherKind::Rain,
        McWeatherKind::Storm,
        McWeatherKind::Snow,
    ];
    let wbtn_w = (68.0 * unit).round();
    let mut wx_cur = main_x + lbl_w + (8.0 * unit).round();
    let mut weather_btns = Vec::with_capacity(weathers.len());
    for wk in weathers {
        weather_btns.push((
            wk,
            Rect {
                x: wx_cur,
                y: w_y,
                w: wbtn_w,
                h: row_h,
            },
        ));
        wx_cur += wbtn_w + (4.0 * unit).round();
    }
    let weather_slider = Rect {
        x: wx_cur + (8.0 * unit).round(),
        y: w_y + (7.0 * unit).round(),
        w: (main_x + main_w - (wx_cur + (16.0 * unit).round()) - (46.0 * unit).round()).max(80.0),
        h: (12.0 * unit).round(),
    };

    // Row 3: Water wave count / height / reflection sliders
    let aq_start = main_x + lbl_w + (8.0 * unit).round();
    let aq_avail = (main_x + main_w - aq_start - (12.0 * unit).round()).max(180.0);
    let aq_slot = (aq_avail / 3.0).floor();
    let aq_lbl_w = (40.0 * unit).round();
    let aq_val_w = (42.0 * unit).round();
    let aq_sl_w = (aq_slot - aq_lbl_w - aq_val_w - (12.0 * unit).round()).max(46.0);
    let water_freq_slider = Rect {
        x: aq_start + aq_lbl_w,
        y: aq_y + (7.0 * unit).round(),
        w: aq_sl_w,
        h: (12.0 * unit).round(),
    };
    let water_amp_slider = Rect {
        x: aq_start + aq_slot + aq_lbl_w,
        y: aq_y + (7.0 * unit).round(),
        w: aq_sl_w,
        h: (12.0 * unit).round(),
    };
    let water_refl_slider = Rect {
        x: aq_start + aq_slot * 2.0 + aq_lbl_w,
        y: aq_y + (7.0 * unit).round(),
        w: aq_sl_w,
        h: (12.0 * unit).round(),
    };

    // Subheader bar: breadcrumb / back button + direct profile pills
    let sub_y = env_y + env_h + (10.0 * unit).round();
    let sub_h = (32.0 * unit).round();
    let btn_back = Rect {
        x: main_x,
        y: sub_y,
        w: (112.0 * unit).round(),
        h: sub_h,
    };
    let mut profile_btns = Vec::new();
    let mut rx = main_x + main_w;
    for name in profile_names.iter().rev().take(7) {
        let bw = ((name.chars().count().max(3) as f32 * 8.5 + 22.0) * unit).round().min(100.0 * unit);
        rx -= bw;
        profile_btns.push((
            name.clone(),
            Rect {
                x: rx,
                y: sub_y + (2.0 * unit).round(),
                w: bw,
                h: sub_h - (4.0 * unit).round(),
            },
        ));
        rx -= (5.0 * unit).round();
    }
    profile_btns.reverse();

    // 2-column modern card grid
    let grid_top = sub_y + sub_h + (10.0 * unit).round();
    let grid_h = (footer.y - (10.0 * unit).round() - grid_top).max(120.0);
    let sb_track_w = (6.0 * unit).round();
    let grid_w = main_w - sb_track_w - (8.0 * unit).round();
    let grid_area = Rect {
        x: main_x,
        y: grid_top,
        w: grid_w,
        h: grid_h,
    };
    let scrollbar_track = Rect {
        x: main_x + grid_w + (6.0 * unit).round(),
        y: grid_top + (2.0 * unit).round(),
        w: sb_track_w,
        h: grid_h - (4.0 * unit).round(),
    };

    let col_gap = (10.0 * unit).round();
    let row_gap = (8.0 * unit).round();
    let cell_w = ((grid_w - col_gap) * 0.5).floor();
    let cell_h = ((grid_h - row_gap * (GRID_ROWS as f32 - 1.0)) / GRID_ROWS as f32).floor();
    let mut cards = Vec::with_capacity(GRID_PAGE_SIZE);
    for slot in 0..GRID_PAGE_SIZE {
        let r = slot / GRID_COLS;
        let c = slot % GRID_COLS;
        let x = main_x + c as f32 * (cell_w + col_gap);
        let y = grid_top + r as f32 * (cell_h + row_gap);
        let card = Rect {
            x,
            y,
            w: cell_w,
            h: cell_h,
        };
        let ctrl_w = (128.0 * unit).round().min(cell_w * 0.44);
        let ctrl = Rect {
            x: x + cell_w - ctrl_w - (10.0 * unit).round(),
            y: y + ((cell_h - (24.0 * unit).round()) * 0.5).round(),
            w: ctrl_w,
            h: (24.0 * unit).round(),
        };
        cards.push((slot, card, ctrl));
    }

    Some(Layout {
        unit,
        pad,
        line,
        panel,
        btn_reload,
        btn_reset,
        btn_close,
        sidebar,
        pack_cards,
        btn_style3d,
        btn_time_auto,
        phase_btns,
        time_slider,
        weather_btns,
        weather_slider,
        water_freq_slider,
        water_amp_slider,
        water_refl_slider,
        btn_back,
        profile_btns,
        grid_area,
        cards,
        scrollbar_track,
        footer,
    })
}

pub(crate) fn is_open(state: &AppState) -> bool {
    let cam = &state.match_state.input.camera_3d;
    cam.mc_shader_ui_open
        && cam.enabled
        && matches!(
            state.match_state.match_presentation.in_game_menu,
            crate::ui::pause_menu::InGameMenuState::Closed
        )
}

fn cursor_native_px(state: &AppState) -> [f32; 2] {
    let raster = super::window_ui::dialog_raster(state).unwrap_or(TextRaster::NATIVE);
    raster.point([
        state.match_state.input.cursor_x,
        state.match_state.input.cursor_y,
    ])
}

fn active_profiles(state: &AppState) -> Vec<String> {
    state
        .renderer
        .world_3d_renderer
        .as_ref()
        .and_then(|w| w.active_iris_pack())
        .map(|ip| ip.profiles.iter().map(|p| p.name.clone()).collect())
        .unwrap_or_default()
}

/// Handle mouse wheel scrolling inside the 2-column Iris option grid.
pub(crate) fn handle_wheel(state: &mut AppState, lines: f32) -> bool {
    if !is_open(state) {
        return false;
    }
    let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
    let total = if cur_screen.as_deref() == Some(LIVE_IRIS_TAB) {
        state
            .renderer
            .world_3d_renderer
            .as_ref()
            .and_then(|w| w.active_iris_pack())
            .map_or(0, |ip| live_iris_entries(ip).len())
    } else {
        LIVE_CONTROLS.len()
    };
    let max_scroll = total.saturating_sub(GRID_PAGE_SIZE);
    let max_scroll = ((max_scroll + GRID_COLS - 1) / GRID_COLS) * GRID_COLS;
    let scroll = &mut state.match_state.input.camera_3d.mc_shader_iris_scroll;
    if lines > 0.0 {
        *scroll = scroll.saturating_sub(GRID_COLS);
    } else if lines < 0.0 {
        *scroll = (*scroll + GRID_COLS).min(max_scroll);
    }
    state.platform.window.request_redraw();
    true
}

/// Handle pointer button events while the shader settings page is open.
pub(crate) fn handle_mouse(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    if !is_open(state) {
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        return false;
    }
    if button != MouseButton::Left {
        return true;
    }
    if !pressed {
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        return true;
    }
    let pack_count = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .map_or(0, |r| r.mc_shaderpacks().len());
    let prof_names = active_profiles(state);
    let Some(layout) = compute_layout(state, pack_count, &prof_names) else {
        return false;
    };
    let [mx, my] = cursor_native_px(state);

    if layout.btn_close.contains(mx, my) {
        state.match_state.input.camera_3d.mc_shader_ui_open = false;
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        crate::app::input::cursor::reassert_cursor_confinement(state);
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_reload.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.reload_mc_shaderpacks();
            world_3d.bump_iris_revision();
        }
        state.match_state.input.camera_3d.mc_shader_iris_screen = None;
        state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
        crate::app::input::messages::post_selection_navigation_text(state, "已重载 shaderpacks/");
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_reset.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.reset_active_mc_shaderpack();
            world_3d.reset_mc_env();
            world_3d.bump_iris_revision();
        }
        crate::app::input::messages::post_selection_navigation_text(state, "已重置光影、时间与天气");
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_style3d.contains(mx, my) {
        crate::app::input::camera_3d::cycle_render_style_3d(state);
        state.platform.window.request_redraw();
        return true;
    }

    // Sidebar pack cards
    for (idx, r) in &layout.pack_cards {
        if r.contains(mx, my) {
            state.match_state.input.camera_3d.mc_shader_iris_screen = None;
            state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
            let msg = state.renderer.world_3d_renderer.as_mut().map(|w| {
                w.bump_iris_revision();
                let p = w.select_mc_shaderpack(*idx);
                if p.enabled {
                    format!("光影: {}", short_pack_name(&p.display_name))
                } else {
                    "光影: 关闭（原版）".to_string()
                }
            });
            if let Some(m) = msg {
                crate::app::input::messages::post_selection_navigation_text(state, &m);
            }
            state.platform.window.request_redraw();
            return true;
        }
    }

    // Time system controls
    if layout.btn_time_auto.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let env = world_3d.mc_env_mut();
            env.auto_time_cycle = !env.auto_time_cycle;
            env.sanitize();
        }
        state.platform.window.request_redraw();
        return true;
    }
    for (phase, r) in &layout.phase_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.mc_env_mut().set_phase(*phase);
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    if layout.time_slider.inset(-6.0).contains(mx, my) {
        let norm = ((mx - layout.time_slider.x) / layout.time_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let env = world_3d.mc_env_mut();
            env.time_of_day_hours = (norm * 24.0).rem_euclid(24.0);
            env.auto_time_cycle = false;
            env.sanitize();
        }
        state.match_state.input.camera_3d.mc_shader_drag_row = Some(DRAG_TIME_SLIDER);
        state.platform.window.request_redraw();
        return true;
    }

    // Weather system controls
    for (wk, r) in &layout.weather_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.mc_env_mut().weather = *wk;
                world_3d.active_mc_shaderpack_mut().weather = *wk;
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    if layout.weather_slider.inset(-6.0).contains(mx, my) {
        let norm =
            ((mx - layout.weather_slider.x) / layout.weather_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.mc_env_mut().weather_intensity = norm;
            world_3d.active_mc_shaderpack_mut().weather_intensity = norm;
            world_3d.mc_env_mut().sanitize();
        }
        state.match_state.input.camera_3d.mc_shader_drag_row = Some(DRAG_WEATHER_SLIDER);
        state.platform.window.request_redraw();
        return true;
    }
    for (drag_id, sl_r, lo, hi, apply) in [
        (DRAG_WAVE_FREQ, layout.water_freq_slider, 0.35f32, 2.8f32, 0u8),
        (DRAG_WAVE_AMP, layout.water_amp_slider, 0.2, 2.4, 1),
        (DRAG_WATER_REFL, layout.water_refl_slider, 0.5, 2.0, 2),
    ] {
        if sl_r.inset(-6.0).contains(mx, my) {
            let norm = ((mx - sl_r.x) / sl_r.w.max(1.0)).clamp(0.0, 1.0);
            let val = lo + (hi - lo) * norm;
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                let p = world_3d.active_mc_shaderpack_mut();
                match apply {
                    0 => p.water_wave_freq = val,
                    1 => p.water_wave_amp = val,
                    _ => p.water_reflect_boost = val,
                }
                p.sanitize();
            }
            state.match_state.input.camera_3d.mc_shader_drag_row = Some(drag_id);
            state.platform.window.request_redraw();
            return true;
        }
    }

    // Tab switch button: toggle between Core Live Controls (default) and Live Iris Pack Options
    if layout.btn_back.contains(mx, my) {
        let cur = state.match_state.input.camera_3d.mc_shader_iris_screen.as_deref();
        state.match_state.input.camera_3d.mc_shader_iris_screen = if cur == Some(LIVE_IRIS_TAB) {
            None
        } else {
            Some(LIVE_IRIS_TAB.to_string())
        };
        state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
        state.platform.window.request_redraw();
        return true;
    }

    // Directly clickable profile pills
    for (name, r) in &layout.profile_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                if let Some(ip) = world_3d.active_iris_pack_mut() {
                    ip.apply_profile(name);
                }
                world_3d.sync_active_iris();
                world_3d.bump_iris_revision();
            }
            crate::app::input::messages::post_selection_navigation_text(
                state,
                &format!("已实时切换预设: {name}"),
            );
            state.platform.window.request_redraw();
            return true;
        }
    }

    // 2-column grid: default = 18 guaranteed-live controls; LIVE_IRIS_TAB = verified live pack options ONLY
    let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
    let scroll = state.match_state.input.camera_3d.mc_shader_iris_scroll;
    let is_iris_tab = cur_screen.as_deref() == Some(LIVE_IRIS_TAB);
    for (slot, card_r, ctrl_r) in &layout.cards {
        if !card_r.contains(mx, my) {
            continue;
        }
        let entry_idx = scroll + slot;
        if !is_iris_tab {
            if entry_idx < LIVE_CONTROLS.len() {
                let norm = ((mx - ctrl_r.x) / ctrl_r.w.max(1.0)).clamp(0.0, 1.0);
                if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                    set_live_control_norm(world_3d, entry_idx, norm);
                }
                state.match_state.input.camera_3d.mc_shader_drag_row =
                    Some(DRAG_LIVE_BASE + *slot);
                state.platform.window.request_redraw();
                return true;
            }
            continue;
        }
        let opt_name = state
            .renderer
            .world_3d_renderer
            .as_ref()
            .and_then(|w| w.active_iris_pack())
            .and_then(|ip| live_iris_entries(ip).get(entry_idx).cloned());
        if let Some(opt_name) = opt_name {
            let is_slider = state
                .renderer
                .world_3d_renderer
                .as_ref()
                .and_then(|w| w.active_iris_pack())
                .and_then(|ip| ip.options.get(&opt_name))
                .is_some_and(|o| o.is_slider && o.allowed_values.len() > 1);
            if is_slider && ctrl_r.inset(-4.0).contains(mx, my) {
                let norm = ((mx - ctrl_r.x) / ctrl_r.w.max(1.0)).clamp(0.0, 1.0);
                if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                    if let Some(ip) = world_3d.active_iris_pack_mut()
                        && let Some(opt) = ip.options.get_mut(&opt_name)
                    {
                        opt.set_by_norm(norm);
                    }
                    world_3d.sync_active_iris();
                    world_3d.bump_iris_revision();
                }
                state.match_state.input.camera_3d.mc_shader_drag_row =
                    Some(DRAG_OPTION_BASE + *slot);
            } else if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                let go_prev = mx < ctrl_r.x + ctrl_r.w * 0.5 && ctrl_r.contains(mx, my);
                let notice = if let Some(ip) = world_3d.active_iris_pack_mut() {
                    let lang = ip.lang.clone();
                    ip.options.get_mut(&opt_name).map(|opt| {
                        if go_prev {
                            opt.cycle_prev();
                        } else {
                            opt.cycle_next();
                        }
                        format!("✓ 已联动生效: {} = {}", opt.label, opt.display_value(&lang))
                    })
                } else {
                    None
                };
                world_3d.sync_active_iris();
                world_3d.bump_iris_revision();
                if let Some(msg) = notice {
                    crate::app::input::messages::post_selection_navigation_text(state, &msg);
                }
            }
        }
        state.platform.window.request_redraw();
        return true;
    }

    layout.panel.contains(mx, my)
}

/// Handle cursor dragging for time, weather intensity, and slider-type pack options.
pub(crate) fn handle_cursor_moved(state: &mut AppState) -> bool {
    if !is_open(state) {
        return false;
    }
    let Some(drag_id) = state.match_state.input.camera_3d.mc_shader_drag_row else {
        return true;
    };
    let pack_count = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .map_or(0, |r| r.mc_shaderpacks().len());
    let prof_names = active_profiles(state);
    let Some(layout) = compute_layout(state, pack_count, &prof_names) else {
        return true;
    };
    let [mx, _] = cursor_native_px(state);

    if drag_id == DRAG_TIME_SLIDER {
        let norm = ((mx - layout.time_slider.x) / layout.time_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let env = world_3d.mc_env_mut();
            env.time_of_day_hours = (norm * 24.0).rem_euclid(24.0);
            env.auto_time_cycle = false;
            env.sanitize();
        }
    } else if drag_id == DRAG_WEATHER_SLIDER {
        let norm =
            ((mx - layout.weather_slider.x) / layout.weather_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.mc_env_mut().weather_intensity = norm;
            world_3d.active_mc_shaderpack_mut().weather_intensity = norm;
            world_3d.mc_env_mut().sanitize();
        }
    } else if drag_id == DRAG_WAVE_FREQ {
        let norm =
            ((mx - layout.water_freq_slider.x) / layout.water_freq_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_wave_freq = 0.35 + (2.8 - 0.35) * norm;
            p.sanitize();
        }
    } else if drag_id == DRAG_WAVE_AMP {
        let norm =
            ((mx - layout.water_amp_slider.x) / layout.water_amp_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_wave_amp = 0.2 + (2.4 - 0.2) * norm;
            p.sanitize();
        }
    } else if drag_id == DRAG_WATER_REFL {
        let norm =
            ((mx - layout.water_refl_slider.x) / layout.water_refl_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_reflect_boost = 0.5 + (2.0 - 0.5) * norm;
            p.sanitize();
        }
    } else if drag_id >= DRAG_LIVE_BASE {
        let slot = drag_id - DRAG_LIVE_BASE;
        if let Some((_, _, ctrl_r)) = layout.cards.get(slot) {
            let norm = ((mx - ctrl_r.x) / ctrl_r.w.max(1.0)).clamp(0.0, 1.0);
            let entry_idx = state.match_state.input.camera_3d.mc_shader_iris_scroll + slot;
            if entry_idx < LIVE_CONTROLS.len()
                && let Some(world_3d) = state.renderer.world_3d_renderer.as_mut()
            {
                set_live_control_norm(world_3d, entry_idx, norm);
            }
        }
    } else if drag_id >= DRAG_OPTION_BASE {
        let slot = drag_id - DRAG_OPTION_BASE;
        if let Some((_, _, ctrl_r)) = layout.cards.get(slot) {
            let norm = ((mx - ctrl_r.x) / ctrl_r.w.max(1.0)).clamp(0.0, 1.0);
            let entry_idx = state.match_state.input.camera_3d.mc_shader_iris_scroll + slot;
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                let opt_name = world_3d
                    .active_iris_pack()
                    .and_then(|ip| live_iris_entries(ip).get(entry_idx).cloned());
                if let Some(name) = opt_name {
                    if let Some(ip) = world_3d.active_iris_pack_mut()
                        && let Some(opt) = ip.options.get_mut(&name)
                    {
                        opt.set_by_norm(norm);
                    }
                    world_3d.sync_active_iris();
                    world_3d.bump_iris_revision();
                }
            }
        }
    }
    state.platform.window.request_redraw();
    true
}

/// Draw the modern two-pane shader settings overlay.
pub(crate) fn draw(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
) {
    if !is_open(state) {
        return;
    }
    let Some(world_3d) = state.renderer.world_3d_renderer.as_ref() else {
        return;
    };
    let packs = world_3d.mc_shaderpacks().to_vec();
    let active_idx = world_3d.active_mc_shaderpack_index();
    let env = world_3d.mc_env().clone();
    let active_pack = world_3d.active_mc_shaderpack().clone();
    let iris_active = world_3d.active_iris_pack().cloned();
    let pack_zh_flags: Vec<bool> = packs
        .iter()
        .map(|p| world_3d.iris_pack_for(&p.id).is_some_and(|ip| ip.has_zh_cn()))
        .collect();
    let zh_count = pack_zh_flags.iter().filter(|&&b| b).count();
    let prof_names: Vec<String> = iris_active
        .as_ref()
        .map(|ip| ip.profiles.iter().map(|p| p.name.clone()).collect())
        .unwrap_or_default();
    let runtime_summary = world_3d
        .iris_runtime()
        .map(|rt| (rt.has_live_final(), rt.status_summary(), rt.statuses().to_vec()));
    let style_label = state.persistence.options_profile.render_style_3d.label();
    let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
    let scroll = state.match_state.input.camera_3d.mc_shader_iris_scroll;

    let Some(layout) = compute_layout(state, packs.len(), &prof_names) else {
        return;
    };
    let Some(overlay) = state
        .match_state
        .match_presentation
        .selection_overlay
        .as_ref()
    else {
        return;
    };
    let [mx, my] = cursor_native_px(state);
    let gpu = &state.renderer.gpu;
    let font = &state.renderer.bit_font;
    let previous = font.set_raster(TextRaster::NATIVE);

    // Palette: modern translucent slate + crisp cyan + emerald toggles
    let bg_main = [0.045, 0.062, 0.090];
    let bg_card = [0.075, 0.104, 0.145];
    let bg_card_hover = [0.105, 0.150, 0.210];
    let _bg_sub = [0.085, 0.140, 0.205];
    let border_dim = [0.16, 0.23, 0.31];
    let accent = [0.30, 0.82, 1.0];
    let emerald = [0.22, 0.84, 0.56];
    let amber = [1.0, 0.74, 0.28];
    let plain = [0.94, 0.96, 0.99];
    let muted = [0.58, 0.69, 0.80];

    let unit = layout.unit;
    let line = layout.line;
    let mut shapes = Vec::with_capacity(260);
    let mut letters = Vec::with_capacity(1400);

    let push_rect = |out: &mut Vec<SpriteInstance>, r: Rect, tint: [f32; 3], alpha: f32| {
        out.push(SpriteInstance {
            position: [r.x.round(), r.y.round()],
            size: [r.w.round().max(1.0), r.h.round().max(1.0)],
            uv_size: [1.0, 1.0],
            tint,
            alpha,
            ..Default::default()
        });
    };
    let push_outlined = |out: &mut Vec<SpriteInstance>, r: Rect, fill: [f32; 3], alpha: f32, edge: [f32; 3]| {
        push_rect(out, r, edge, 0.55);
        push_rect(out, r.inset(1.0), fill, alpha);
    };
    let mut text = |s: &str, px: f32, mid: f32, max_w: f32, sz: f32, tint: [f32; 3]| {
        let scale = (line * sz / font.glyph_height().max(1.0))
            .min(max_w.max(8.0) / font.text_width(s).max(1) as f32);
        letters.extend(font.build_text(
            s,
            px.round(),
            (mid - font.glyph_height() * scale * 0.5).round(),
            scale,
            0.0,
            tint,
            [0.0, 0.0],
        ));
    };

    // Outer glass shell + top accent bar
    push_outlined(&mut shapes, layout.panel, bg_main, 0.93, [0.22, 0.34, 0.46]);
    push_rect(&mut shapes, 
        Rect {
            x: layout.panel.x,
            y: layout.panel.y,
            w: layout.panel.w,
            h: 3.0,
        },
        accent,
        1.0,
    );

    // Header bar
    let header_mid = layout.btn_close.y + layout.btn_close.h * 0.5;
    text(
        "光影设置中心",
        layout.panel.x + layout.pad,
        header_mid,
        220.0 * unit,
        0.64,
        plain,
    );
    text(
        "F8 开关 · Shift+F8 切包 · 修改实时生效（无需确认）",
        layout.panel.x + layout.pad + 148.0 * unit,
        header_mid,
        layout.btn_reload.x - layout.panel.x - 170.0 * unit,
        0.44,
        muted,
    );
    for (r, lbl, tint) in [
        (layout.btn_reload, "重载", accent),
        (layout.btn_reset, "重置", amber),
        (layout.btn_close, "关闭", [1.0, 0.46, 0.42]),
    ] {
        push_outlined(&mut shapes, 
            r,
            if r.contains(mx, my) { bg_card_hover } else { bg_card },
            0.96,
            border_dim,
        );
        let tw = font.text_width(lbl) as f32 * (line * 0.46 / font.glyph_height().max(1.0));
        text(lbl, r.x + (r.w - tw) * 0.5, r.y + r.h * 0.5, r.w - 8.0, 0.46, tint);
    }

    // Left Sidebar: real shaderpack cards
    push_outlined(&mut shapes, layout.sidebar, [0.036, 0.050, 0.074], 0.96, border_dim);
    text(
        &format!("光影包  ({zh_count} 汉化 / {} 个)", packs.len().saturating_sub(1)),
        layout.sidebar.x + 12.0 * unit,
        layout.sidebar.y + 18.0 * unit,
        layout.sidebar.w - 20.0 * unit,
        0.44,
        muted,
    );
    for (idx, r) in &layout.pack_cards {
        let p = &packs[*idx];
        let sel = *idx == active_idx;
        let hover = r.contains(mx, my);
        let fill = if sel {
            [0.09, 0.19, 0.28]
        } else if hover {
            bg_card_hover
        } else {
            bg_card
        };
        push_outlined(&mut shapes, *r, fill, 0.95, if sel { accent } else { border_dim });
        if sel {
            push_rect(&mut shapes, 
                Rect {
                    x: r.x,
                    y: r.y + 3.0,
                    w: 3.0,
                    h: r.h - 6.0,
                },
                accent,
                1.0,
            );
        }
        let sname = if !p.enabled {
            "关闭（原版画面）".to_string()
        } else {
            short_pack_name(&p.display_name)
        };
        let is_zh = pack_zh_flags[*idx];
        let text_max = if is_zh { r.w - 58.0 * unit } else { r.w - 18.0 * unit };
        text(
            &sname,
            r.x + 10.0 * unit,
            r.y + r.h * 0.5,
            text_max,
            0.46,
            if sel { plain } else { [0.80, 0.86, 0.92] },
        );
        if is_zh {
            let badge = Rect {
                x: r.x + r.w - 40.0 * unit,
                y: r.y + (r.h - 17.0 * unit) * 0.5,
                w: 32.0 * unit,
                h: 17.0 * unit,
            };
            push_rect(&mut shapes, badge, [0.10, 0.34, 0.24], 0.95);
            text("汉化", badge.x + 4.0 * unit, badge.y + badge.h * 0.5, badge.w - 6.0, 0.37, emerald);
        }
    }
    push_outlined(&mut shapes, 
        layout.btn_style3d,
        if layout.btn_style3d.contains(mx, my) {
            bg_card_hover
        } else {
            bg_card
        },
        0.96,
        border_dim,
    );
    text(
        &format!("风格: {style_label}"),
        layout.btn_style3d.x + 10.0 * unit,
        layout.btn_style3d.y + layout.btn_style3d.h * 0.5,
        layout.btn_style3d.w - 18.0 * unit,
        0.43,
        accent,
    );

    // Environment card (Time + Weather + Water)
    let env_rect = Rect {
        x: layout.grid_area.x,
        y: layout.sidebar.y,
        w: layout.panel.x + layout.panel.w - layout.pad - layout.grid_area.x,
        h: (110.0 * unit).round(),
    };
    push_outlined(&mut shapes, env_rect, [0.055, 0.080, 0.118], 0.94, border_dim);

    // Row 1: Time
    let t_mid = layout.btn_time_auto.y + layout.btn_time_auto.h * 0.5;
    text("时间", env_rect.x + 10.0 * unit, t_mid, 36.0 * unit, 0.45, muted);
    push_outlined(&mut shapes, 
        layout.btn_time_auto,
        if env.auto_time_cycle {
            [0.10, 0.30, 0.24]
        } else {
            bg_card
        },
        0.96,
        if env.auto_time_cycle { emerald } else { border_dim },
    );
    text(
        if env.auto_time_cycle { "自动" } else { "固定" },
        layout.btn_time_auto.x + 14.0 * unit,
        t_mid,
        layout.btn_time_auto.w - 16.0 * unit,
        0.43,
        if env.auto_time_cycle { emerald } else { plain },
    );
    for (ph_kind, r) in &layout.phase_btns {
        let sel = !env.auto_time_cycle && env.phase() == *ph_kind;
        push_outlined(&mut shapes, 
            *r,
            if sel {
                [0.14, 0.28, 0.40]
            } else if r.contains(mx, my) {
                bg_card_hover
            } else {
                bg_card
            },
            0.95,
            if sel { accent } else { border_dim },
        );
        text(
            ph_kind.label(),
            r.x + 10.0 * unit,
            r.y + r.h * 0.5,
            r.w - 12.0 * unit,
            0.42,
            if sel { accent } else { plain },
        );
    }
    let t_norm = (env.time_of_day_hours / 24.0).clamp(0.0, 1.0);
    push_rect(&mut shapes, layout.time_slider, [0.14, 0.20, 0.27], 1.0);
    push_rect(&mut shapes, 
        Rect {
            w: layout.time_slider.w * t_norm,
            ..layout.time_slider
        },
        match env.phase() {
            McTimePhase::Dawn | McTimePhase::Dusk => amber,
            McTimePhase::Night => [0.46, 0.56, 0.96],
            McTimePhase::Day => accent,
        },
        1.0,
    );
    push_rect(&mut shapes, 
        Rect {
            x: layout.time_slider.x + layout.time_slider.w * t_norm - 3.0,
            y: layout.time_slider.y - 3.0,
            w: 6.0,
            h: layout.time_slider.h + 6.0,
        },
        plain,
        1.0,
    );
    let hh = env.time_of_day_hours.floor() as u32 % 24;
    let mm = ((env.time_of_day_hours.fract() * 60.0) as u32).min(59);
    text(
        &format!("{hh:02}:{mm:02}"),
        layout.time_slider.x + layout.time_slider.w + 8.0 * unit,
        t_mid,
        44.0 * unit,
        0.42,
        plain,
    );

    // Row 2: Weather
    let w_mid = layout.weather_btns[0].1.y + layout.weather_btns[0].1.h * 0.5;
    text("天气", env_rect.x + 10.0 * unit, w_mid, 36.0 * unit, 0.45, muted);
    for (wk, r) in &layout.weather_btns {
        let sel = env.weather == *wk;
        push_outlined(&mut shapes, 
            *r,
            if sel {
                [0.14, 0.28, 0.40]
            } else if r.contains(mx, my) {
                bg_card_hover
            } else {
                bg_card
            },
            0.95,
            if sel { accent } else { border_dim },
        );
        text(
            wk.label(),
            r.x + 8.0 * unit,
            r.y + r.h * 0.5,
            r.w - 10.0 * unit,
            0.42,
            if sel { accent } else { plain },
        );
    }
    let w_norm = env.weather_intensity.clamp(0.0, 1.0);
    push_rect(&mut shapes, layout.weather_slider, [0.14, 0.20, 0.27], 1.0);
    push_rect(&mut shapes, 
        Rect {
            w: layout.weather_slider.w * w_norm,
            ..layout.weather_slider
        },
        [0.38, 0.72, 0.96],
        1.0,
    );
    push_rect(&mut shapes, 
        Rect {
            x: layout.weather_slider.x + layout.weather_slider.w * w_norm - 3.0,
            y: layout.weather_slider.y - 3.0,
            w: 6.0,
            h: layout.weather_slider.h + 6.0,
        },
        plain,
        1.0,
    );
    text(
        &format!("{}%", (w_norm * 100.0).round() as u32),
        layout.weather_slider.x + layout.weather_slider.w + 8.0 * unit,
        w_mid,
        44.0 * unit,
        0.42,
        plain,
    );

    // Row 3: Water wave count / height / reflection sliders
    let aq_mid = layout.water_freq_slider.y + layout.water_freq_slider.h * 0.5;
    text("水体", env_rect.x + 10.0 * unit, aq_mid, 36.0 * unit, 0.45, muted);
    for (lbl, sl_r, val, lo, hi) in [
        ("波纹", layout.water_freq_slider, active_pack.water_wave_freq, 0.35f32, 2.8f32),
        ("浪高", layout.water_amp_slider, active_pack.water_wave_amp, 0.2, 2.4),
        ("水反", layout.water_refl_slider, active_pack.water_reflect_boost, 0.5, 2.0),
    ] {
        let norm = ((val - lo) / (hi - lo)).clamp(0.0, 1.0);
        text(lbl, sl_r.x - 36.0 * unit, aq_mid, 34.0 * unit, 0.42, muted);
        push_rect(&mut shapes, sl_r, [0.14, 0.20, 0.27], 1.0);
        push_rect(
            &mut shapes,
            Rect {
                w: sl_r.w * norm,
                ..sl_r
            },
            [0.24, 0.78, 0.92],
            1.0,
        );
        push_rect(
            &mut shapes,
            Rect {
                x: sl_r.x + sl_r.w * norm - 3.0,
                y: sl_r.y - 3.0,
                w: 6.0,
                h: sl_r.h + 6.0,
            },
            plain,
            1.0,
        );
        text(
            &format!("{val:.1}x"),
            sl_r.x + sl_r.w + 6.0 * unit,
            aq_mid,
            40.0 * unit,
            0.40,
            plain,
        );
    }

    // Subheader + 2-column grid:
    // Default (`None`): 18 guaranteed-live visual sliders directly wired into `world_3d.wgsl` / `mc_post.wgsl`
    // `LIVE_IRIS_TAB`: ONLY the real `.zip` pack's options verified by `is_iris_option_live()`
    let mut hover_comment: Option<String> = None;
    if let Some(ref ip) = iris_active {
        let sub_mid = layout.btn_back.y + layout.btn_back.h * 0.5;
        let is_iris_tab = cur_screen.as_deref() == Some(LIVE_IRIS_TAB);
        let live_keys = live_iris_entries(ip);
        let tab_rect = Rect {
            w: 112.0 * unit,
            ..layout.btn_back
        };
        push_outlined(
            &mut shapes,
            tab_rect,
            if tab_rect.contains(mx, my) {
                bg_card_hover
            } else {
                bg_card
            },
            0.95,
            if is_iris_tab { accent } else { emerald },
        );
        text(
            if is_iris_tab {
                "‹ 核心画面"
            } else {
                "原包联动 ›"
            },
            tab_rect.x + 10.0 * unit,
            sub_mid,
            tab_rect.w - 14.0 * unit,
            0.42,
            if is_iris_tab { accent } else { emerald },
        );
        text(
            &if is_iris_tab {
                format!("原包已联动选项 ({} 项)", live_keys.len())
            } else {
                format!("{} · 全部实时生效 (18)", short_pack_name(&ip.name))
            },
            tab_rect.x + tab_rect.w + 10.0 * unit,
            sub_mid,
            230.0 * unit,
            0.43,
            plain,
        );

        // Direct profile pills
        for (name, r) in &layout.profile_btns {
            let active = ip
                .active_profile
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(name));
            push_outlined(&mut shapes, 
                *r,
                if active {
                    [0.14, 0.34, 0.44]
                } else if r.contains(mx, my) {
                    bg_card_hover
                } else {
                    bg_card
                },
                0.96,
                if active { accent } else { border_dim },
            );
            let lbl = ip
                .profiles
                .iter()
                .find(|p| p.name == *name)
                .map(|p| p.label.as_str())
                .unwrap_or(name.as_str());
            text(
                lbl,
                r.x + 8.0 * unit,
                r.y + r.h * 0.5,
                r.w - 12.0 * unit,
                0.40,
                if active { accent } else { muted },
            );
        }

        let total_entries = if is_iris_tab {
            live_keys.len()
        } else {
            LIVE_CONTROLS.len()
        };
        for (slot, card_r, ctrl_r) in &layout.cards {
            let entry_idx = scroll + slot;
            if entry_idx >= total_entries {
                continue;
            }
            let hover = card_r.contains(mx, my);
            let mid = card_r.y + card_r.h * 0.5;
            if !is_iris_tab {
                let spec = &LIVE_CONTROLS[entry_idx];
                if hover {
                    hover_comment = Some(spec.comment.to_string());
                }
                let val = get_live_control_val(&active_pack, &env, entry_idx);
                let norm = ((val - spec.lo) / (spec.hi - spec.lo)).clamp(0.0, 1.0);
                push_outlined(
                    &mut shapes,
                    *card_r,
                    if hover { bg_card_hover } else { bg_card },
                    0.95,
                    if hover { accent } else { border_dim },
                );
                text(
                    spec.label,
                    card_r.x + 12.0 * unit,
                    mid,
                    ctrl_r.x - card_r.x - 18.0 * unit,
                    0.44,
                    plain,
                );
                let bar = Rect {
                    x: ctrl_r.x,
                    y: mid - 5.0 * unit,
                    w: ctrl_r.w - 46.0 * unit,
                    h: 10.0 * unit,
                };
                push_rect(&mut shapes, bar, [0.14, 0.20, 0.27], 1.0);
                push_rect(&mut shapes, Rect { w: bar.w * norm, ..bar }, accent, 1.0);
                push_rect(
                    &mut shapes,
                    Rect {
                        x: bar.x + bar.w * norm - 3.0,
                        y: bar.y - 3.0,
                        w: 6.0,
                        h: bar.h + 6.0,
                    },
                    plain,
                    1.0,
                );
                text(
                    &format_live_val(spec, val),
                    bar.x + bar.w + 6.0 * unit,
                    mid,
                    42.0 * unit,
                    0.40,
                    amber,
                );
                continue;
            }

            let opt_name = &live_keys[entry_idx];
            let Some(opt) = ip.options.get(opt_name) else {
                continue;
            };
            if hover {
                hover_comment = opt.comment.clone();
            }
            push_outlined(&mut shapes, 
                *card_r,
                if hover { bg_card_hover } else { bg_card },
                0.95,
                if hover { accent } else { border_dim },
            );
            text(
                &opt.label,
                card_r.x + 12.0 * unit,
                mid,
                ctrl_r.x - card_r.x - 18.0 * unit,
                0.44,
                plain,
            );
            if opt.is_toggle {
                let on = opt.current_value == "true" || opt.current_value == "1";
                let sw_w = 50.0 * unit;
                let sw_h = 22.0 * unit;
                let sw = Rect {
                    x: card_r.x + card_r.w - sw_w - 12.0 * unit,
                    y: mid - sw_h * 0.5,
                    w: sw_w,
                    h: sw_h,
                };
                push_rect(&mut shapes, sw, if on { emerald } else { [0.22, 0.28, 0.35] }, 0.96);
                let knob_x = if on { sw.x + sw.w - 19.0 * unit } else { sw.x + 3.0 * unit };
                push_rect(&mut shapes, 
                    Rect {
                        x: knob_x,
                        y: sw.y + 3.0 * unit,
                        w: 16.0 * unit,
                        h: sw.h - 6.0 * unit,
                    },
                    plain,
                    1.0,
                );
                text(
                    if on { "开" } else { "关" },
                    sw.x - 24.0 * unit,
                    mid,
                    20.0 * unit,
                    0.40,
                    if on { emerald } else { muted },
                );
            } else if opt.is_slider && opt.allowed_values.len() > 1 {
                let norm = opt.norm_pos();
                let bar = Rect {
                    x: ctrl_r.x,
                    y: mid - 5.0 * unit,
                    w: ctrl_r.w - 42.0 * unit,
                    h: 10.0 * unit,
                };
                push_rect(&mut shapes, bar, [0.14, 0.20, 0.27], 1.0);
                push_rect(&mut shapes, Rect { w: bar.w * norm, ..bar }, accent, 1.0);
                push_rect(&mut shapes, 
                    Rect {
                        x: bar.x + bar.w * norm - 3.0,
                        y: bar.y - 3.0,
                        w: 6.0,
                        h: bar.h + 6.0,
                    },
                    plain,
                    1.0,
                );
                text(
                    &opt.display_value(&ip.lang),
                    bar.x + bar.w + 6.0 * unit,
                    mid,
                    38.0 * unit,
                    0.40,
                    amber,
                );
            } else {
                push_outlined(&mut shapes, *ctrl_r, [0.09, 0.14, 0.20], 0.96, border_dim);
                text(
                    &format!("‹  {}  ›", opt.display_value(&ip.lang)),
                    ctrl_r.x + 8.0 * unit,
                    mid,
                    ctrl_r.w - 14.0 * unit,
                    0.41,
                    amber,
                );
            }
        }

        // Scrollbar thumb when list exceeds 1 page
        if total_entries > GRID_PAGE_SIZE {
            push_rect(&mut shapes, layout.scrollbar_track, [0.10, 0.15, 0.22], 0.85);
            let max_s = (total_entries - GRID_PAGE_SIZE).max(1) as f32;
            let frac = (GRID_PAGE_SIZE as f32 / total_entries as f32).clamp(0.14, 1.0);
            let thumb_h = layout.scrollbar_track.h * frac;
            let thumb_y = layout.scrollbar_track.y
                + (layout.scrollbar_track.h - thumb_h) * (scroll as f32 / max_s).clamp(0.0, 1.0);
            push_rect(&mut shapes, 
                Rect {
                    y: thumb_y,
                    h: thumb_h,
                    ..layout.scrollbar_track
                },
                accent,
                0.9,
            );
        }
    } else {
        // Off (Vanilla) empty state
        push_outlined(&mut shapes, layout.grid_area, [0.05, 0.07, 0.10], 0.72, border_dim);
        text(
            "当前未启用光影包（原版画面）",
            layout.grid_area.x + 32.0 * unit,
            layout.grid_area.y + layout.grid_area.h * 0.44,
            layout.grid_area.w - 64.0 * unit,
            0.54,
            plain,
        );
        text(
            "时间与天气系统仍然生效；在左侧选择一个真实 .zip 光影包（带绿色「汉化」标签为官方中文）即可开始。",
            layout.grid_area.x + 32.0 * unit,
            layout.grid_area.y + layout.grid_area.h * 0.56,
            layout.grid_area.w - 64.0 * unit,
            0.44,
            muted,
        );
    }

    // Footer: hover option comment OR honest real-time pass compile status
    push_outlined(&mut shapes, layout.footer, [0.036, 0.052, 0.078], 0.95, border_dim);
    let f_mid = layout.footer.y + layout.footer.h * 0.5;
    if let Some(comment) = hover_comment {
        text(
            &format!("说明：{comment}"),
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.42,
            plain,
        );
    } else if let Some((ok_live, summary, statuses)) = runtime_summary {
        let badge_col = if ok_live { emerald } else { amber };
        let detail = statuses
            .iter()
            .map(|s| format!("{} [{}]: {}", s.pass_name, if s.ok { "OK" } else { "ERR" }, s.detail))
            .collect::<Vec<_>>()
            .join("   |   ");
        text(
            &format!("{summary}   ·   {detail}"),
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.40,
            badge_col,
        );
    } else {
        text(
            "放入真实 Iris/OptiFine 光影包 (.zip) 到 shaderpacks/ 后点击「重载」即可读取原包菜单与汉化。",
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.41,
            muted,
        );
    }

    font.set_raster(previous);
    let pool = &mut state.renderer.instance_pool;
    pool.upload(gpu, "rs5d_mc_shader_ui_shapes", &shapes);
    pool.upload(gpu, "rs5d_mc_shader_ui_text", &letters);
    let clip = ScissorRect {
        x: 0,
        y: 0,
        w: gpu.config.width,
        h: gpu.config.height,
    };
    let mut pass = state.renderer.window_ui.begin_pass(state, encoder, view);
    for (key, texture) in [
        ("rs5d_mc_shader_ui_shapes", overlay.white_texture()),
        ("rs5d_mc_shader_ui_text", font.atlas()),
    ] {
        if let Some((buffer, count)) = state.renderer.instance_pool.get(key) {
            pass.draw(texture, buffer, count, clip);
        }
    }
}

fn short_pack_name(display: &str) -> String {
    display
        .trim_end_matches(" (已导入)")
        .replace('_', " ")
        .replace("Shader ", "")
}
