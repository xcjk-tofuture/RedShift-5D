//! Standalone in-game Minecraft shaderpack, environment, and 3D render style
//! settings page (`F8` to toggle, `Shift+F8` to quick-cycle packs, `Esc` to close).
//!
//! Fuses the legacy `F7` `RenderStyle3D` selector together with shaderpack
//! switching, 24h day-night cycle, weather presets, procedural terrain relief
//! (raised grass over sand + sculpted cliffs), rain puddle mirror reflections,
//! volumetric clouds, water reflections, foliage wind sway, and night sky
//! wonders (Milky Way, Aurora Borealis, Shooting Stars).

use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::render::bit_font::TextRaster;
use crate::render::mc_shaderpack::{
    McEnvironmentState, McQualityProfile, McShaderpackConfig, McTimePhase, McWeatherKind,
};
use crate::render::shell_text::ScissorRect;
use winit::event::MouseButton;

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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlId {
    Profile,
    TimeAuto,
    TimeOfDay,
    WeatherIntensity,
    TerrainRelief,
    PuddleStrength,
    CloudDensity,
    WaterReflect,
    FoliageWind,
    MilkyWay,
    Aurora,
    Meteors,
    BloomAndShafts,
    Sharpen,
    RenderStyle3D,
}

impl ControlId {
    const ALL: [Self; 15] = [
        Self::Profile,
        Self::TimeAuto,
        Self::TimeOfDay,
        Self::WeatherIntensity,
        Self::TerrainRelief,
        Self::PuddleStrength,
        Self::CloudDensity,
        Self::WaterReflect,
        Self::FoliageWind,
        Self::MilkyWay,
        Self::Aurora,
        Self::Meteors,
        Self::BloomAndShafts,
        Self::Sharpen,
        Self::RenderStyle3D,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Profile => "画质档位",
            Self::TimeAuto => "时间模式",
            Self::TimeOfDay => "昼夜时间",
            Self::WeatherIntensity => "天气强度",
            Self::TerrainRelief => "地形凹凸",
            Self::PuddleStrength => "地面水洼",
            Self::CloudDensity => "体积云量",
            Self::WaterReflect => "水面反射",
            Self::FoliageWind => "树叶晃动",
            Self::MilkyWay => "夜空银河",
            Self::Aurora => "舞动极光",
            Self::Meteors => "夜空流星",
            Self::BloomAndShafts => "泛光光柱",
            Self::Sharpen => "高清锐化",
            Self::RenderStyle3D => "3D画质风格",
        }
    }

    fn is_supported(self, p: &McShaderpackConfig) -> bool {
        match self {
            Self::MilkyWay => p.has_milkyway,
            Self::Aurora => p.has_aurora,
            Self::Meteors => p.has_meteors,
            _ => true,
        }
    }

    fn slider_range(self) -> Option<(f32, f32)> {
        match self {
            Self::TimeOfDay => Some((0.0, 24.0)),
            Self::WeatherIntensity => Some((0.0, 1.0)),
            Self::TerrainRelief => Some((0.0, 1.5)),
            Self::PuddleStrength => Some((0.0, 1.0)),
            Self::CloudDensity => Some((0.0, 1.0)),
            Self::WaterReflect => Some((0.5, 2.0)),
            Self::FoliageWind => Some((0.0, 2.0)),
            Self::MilkyWay => Some((0.0, 1.0)),
            Self::Aurora => Some((0.0, 1.0)),
            Self::BloomAndShafts => Some((0.0, 0.65)),
            Self::Sharpen => Some((0.0, 0.65)),
            Self::Profile | Self::TimeAuto | Self::Meteors | Self::RenderStyle3D => None,
        }
    }

    fn value_f32(self, p: &McShaderpackConfig, env: &McEnvironmentState) -> f32 {
        match self {
            Self::TimeOfDay => env.time_of_day_hours,
            Self::WeatherIntensity => env.weather_intensity,
            Self::TerrainRelief => env.terrain_relief,
            Self::PuddleStrength => env.puddle_strength,
            Self::CloudDensity => p.cloud_density,
            Self::WaterReflect => p.water_reflect_boost,
            Self::FoliageWind => p.foliage_wind,
            Self::MilkyWay => env.milkyway_strength,
            Self::Aurora => env.aurora_strength,
            Self::BloomAndShafts => {
                if p.bloom_enabled || p.light_shafts_enabled {
                    p.bloom_strength
                } else {
                    0.0
                }
            }
            Self::Sharpen => p.sharpen_strength,
            Self::Profile | Self::TimeAuto | Self::Meteors | Self::RenderStyle3D => 0.0,
        }
    }

    fn apply_norm(self, p: &mut McShaderpackConfig, env: &mut McEnvironmentState, norm: f32) {
        if !self.is_supported(p) {
            return;
        }
        let Some((lo, hi)) = self.slider_range() else {
            return;
        };
        let v = lo + (hi - lo) * norm.clamp(0.0, 1.0);
        match self {
            Self::TimeOfDay => {
                env.time_of_day_hours = v.rem_euclid(24.0);
                env.auto_time_cycle = false;
                env.sanitize();
            }
            Self::WeatherIntensity => {
                env.weather_intensity = v;
                p.weather_intensity = v;
                env.sanitize();
            }
            Self::TerrainRelief => {
                env.terrain_relief = v;
                env.sanitize();
            }
            Self::PuddleStrength => {
                env.puddle_strength = v;
                env.sanitize();
            }
            Self::CloudDensity => p.cloud_density = v,
            Self::WaterReflect => p.water_reflect_boost = v,
            Self::FoliageWind => p.foliage_wind = v,
            Self::MilkyWay => {
                env.milkyway_strength = v;
                env.sanitize();
            }
            Self::Aurora => {
                env.aurora_strength = v;
                env.sanitize();
            }
            Self::BloomAndShafts => {
                let on = v > 0.005;
                p.bloom_enabled = on;
                p.light_shafts_enabled = on;
                p.bloom_strength = v;
                p.light_shaft_strength = (v * 0.85).clamp(0.0, 0.55);
            }
            Self::Sharpen => p.sharpen_strength = v,
            Self::Profile | Self::TimeAuto | Self::Meteors | Self::RenderStyle3D => {}
        }
        p.sanitize();
    }

    fn display_value(
        self,
        p: &McShaderpackConfig,
        env: &McEnvironmentState,
        style_label: &str,
    ) -> String {
        if !self.is_supported(p) {
            return "本包无".to_string();
        }
        match self {
            Self::Profile => p.profile.label_for_pack(&p.id).to_string(),
            Self::TimeAuto => {
                if env.auto_time_cycle {
                    "自动流逝".to_string()
                } else {
                    "固定时间".to_string()
                }
            }
            Self::Meteors => {
                if env.meteor_enabled {
                    "开启".to_string()
                } else {
                    "关闭".to_string()
                }
            }
            Self::RenderStyle3D => style_label.to_string(),
            Self::TimeOfDay => env.formatted_time(),
            _ => format!("{}%", (self.value_f32(p, env) * 100.0).round() as i32),
        }
    }
}

struct Layout {
    panel: Rect,
    btn_reload: Rect,
    btn_reset: Rect,
    btn_close: Rect,
    pack_rects: Vec<(usize, Rect)>,
    phase_header_y: f32,
    phase_btns: [(McTimePhase, Rect); 4],
    weather_header_y: f32,
    weather_btns: [(McWeatherKind, Rect); 4],
    controls: Vec<(ControlId, Rect, Rect)>,
    unit: f32,
    line: f32,
    pad: f32,
    left_w: f32,
}

const WEATHERS: [McWeatherKind; 4] = [
    McWeatherKind::Clear,
    McWeatherKind::Rain,
    McWeatherKind::Storm,
    McWeatherKind::Snow,
];

fn compute_layout(state: &AppState, pack_count: usize) -> Option<Layout> {
    let gpu = &state.renderer.gpu;
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    let raster = super::window_ui::dialog_raster(state).unwrap_or(TextRaster::NATIVE);
    let [left, top] = raster.point([vx as f32, vy as f32]);
    let w = (vw as f32 * raster.scale).min(gpu.config.width as f32 - left);
    let h = (vh as f32 * raster.scale).min(gpu.config.height as f32 - top);
    if w < 320.0 || h < 280.0 {
        return None;
    }
    let panel_w = (w * 0.78).clamp(520.0, 900.0).min(w - 18.0).round();
    let rows = ControlId::ALL.len() as f32;
    let line = ((h * 0.84) / (rows + 2.8)).clamp(21.0, 32.0).round();
    let unit = (line / 26.0).max(0.74);
    let pad = (13.0 * unit).round();
    let panel_h = (line * (rows + 2.55) + pad).min(h - 18.0).round();
    let px = (left + (w - panel_w) * 0.5).round();
    let py = (top + (h - panel_h) * 0.5).round();
    let panel = Rect {
        x: px,
        y: py,
        w: panel_w,
        h: panel_h,
    };

    let btn_w = (60.0 * unit).round();
    let btn_h = (line * 0.84).round();
    let btn_y = (py + pad * 0.5).round();
    let btn_close = Rect {
        x: px + panel_w - pad - btn_w,
        y: btn_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reset = Rect {
        x: btn_close.x - btn_w - 7.0 * unit,
        y: btn_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reload = Rect {
        x: btn_reset.x - btn_w - 7.0 * unit,
        y: btn_y,
        w: btn_w,
        h: btn_h,
    };

    let body_y = py + line * 1.42;
    let left_w = (panel_w * 0.34).clamp(180.0, 285.0).round();
    let inner_lw = left_w - pad * 1.4;
    let bottom_zone_h = line * 5.7;
    let pack_area_h = (panel_h - line * 2.4 - bottom_zone_h).max(line * 2.0);
    let max_packs = (pack_area_h / (line * 1.08)).floor().max(1.0) as usize;
    let visible_packs = pack_count.min(max_packs);
    let mut pack_rects = Vec::with_capacity(visible_packs);
    for i in 0..visible_packs {
        pack_rects.push((
            i,
            Rect {
                x: px + pad,
                y: body_y + (i as f32) * line * 1.08,
                w: inner_lw,
                h: line * 0.94,
            },
        ));
    }

    let weather_y = py + panel_h - line * 2.75;
    let weather_header_y = weather_y - line * 0.52;
    let phase_y = weather_header_y - line * 1.72;
    let phase_header_y = phase_y - line * 0.52;
    let gap = 6.0 * unit;
    let chip_w = ((inner_lw - gap) * 0.5).floor();
    let chip_h = (line * 0.88).round();
    let grid_btn = |idx: usize, base_y: f32| {
        let col = (idx % 2) as f32;
        let row = (idx / 2) as f32;
        Rect {
            x: px + pad + col * (chip_w + gap),
            y: base_y + row * (chip_h + gap * 0.65),
            w: chip_w,
            h: chip_h,
        }
    };
    let phase_btns = [
        (McTimePhase::ALL[0], grid_btn(0, phase_y)),
        (McTimePhase::ALL[1], grid_btn(1, phase_y)),
        (McTimePhase::ALL[2], grid_btn(2, phase_y)),
        (McTimePhase::ALL[3], grid_btn(3, phase_y)),
    ];
    let weather_btns = [
        (WEATHERS[0], grid_btn(0, weather_y)),
        (WEATHERS[1], grid_btn(1, weather_y)),
        (WEATHERS[2], grid_btn(2, weather_y)),
        (WEATHERS[3], grid_btn(3, weather_y)),
    ];

    let rx = px + left_w + pad;
    let rw = panel_w - left_w - pad * 2.0;
    let label_w = (96.0 * unit).round();
    let val_w = (96.0 * unit).round();
    let track_x = rx + label_w;
    let track_w = (rw - label_w - val_w).max(60.0);
    let mut controls = Vec::with_capacity(ControlId::ALL.len());
    for (i, id) in ControlId::ALL.iter().copied().enumerate() {
        let ry = body_y + (i as f32) * line;
        controls.push((
            id,
            Rect {
                x: rx,
                y: ry,
                w: rw,
                h: line * 0.88,
            },
            Rect {
                x: track_x,
                y: ry + line * 0.14,
                w: track_w,
                h: line * 0.60,
            },
        ));
    }

    Some(Layout {
        panel,
        btn_reload,
        btn_reset,
        btn_close,
        pack_rects,
        phase_header_y,
        phase_btns,
        weather_header_y,
        weather_btns,
        controls,
        unit,
        line,
        pad,
        left_w,
    })
}

fn is_open(state: &AppState) -> bool {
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

/// Handle mouse wheel scrolling while the `F8` shader settings page is open.
pub(crate) fn handle_wheel(state: &mut AppState, lines: f32) -> bool {
    if !is_open(state) {
        return false;
    }
    let has_iris = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .is_some_and(|w| w.active_iris_pack().is_some());
    if !has_iris {
        return true;
    }
    let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
    let total = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .and_then(|w| w.active_iris_pack())
        .map_or(0, |ip| ip.visible_entries(cur_screen.as_deref()).len());
    let max_visible = 12usize;
    let max_scroll = total.saturating_sub(max_visible);
    let scroll = &mut state.match_state.input.camera_3d.mc_shader_iris_scroll;
    if lines > 0.0 {
        *scroll = scroll.saturating_sub(2);
    } else if lines < 0.0 {
        *scroll = (*scroll + 2).min(max_scroll);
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
    let Some(layout) = compute_layout(state, pack_count) else {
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
        }
        crate::app::input::messages::post_selection_navigation_text(state, "已重载 shaderpacks/");
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_reset.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.reset_active_mc_shaderpack();
            world_3d.reset_mc_env();
        }
        crate::app::input::messages::post_selection_navigation_text(state, "已重置光影、天气与地形凹凸");
        state.platform.window.request_redraw();
        return true;
    }
    for (idx, r) in &layout.pack_rects {
        if r.contains(mx, my) {
            state.match_state.input.camera_3d.mc_shader_iris_screen = None;
            state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
            let msg = state
                .renderer
                .world_3d_renderer
                .as_mut()
                .map(|w| {
                    w.bump_iris_revision();
                    let p = w.select_mc_shaderpack(*idx);
                    if p.enabled {
                        format!("MC 光影: {}", p.display_name)
                    } else {
                        "MC 光影: 关闭".to_string()
                    }
                });
            if let Some(m) = msg {
                crate::app::input::messages::post_selection_navigation_text(state, &m);
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    for (phase, r) in layout.phase_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.mc_env_mut().set_phase(phase);
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    for (weather, r) in layout.weather_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.mc_env_mut().weather = weather;
                world_3d.active_mc_shaderpack_mut().weather = weather;
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    // If a real unmodified Iris `.zip` / folder pack is active, clicks drive its real `shaders.properties` menu!
    let has_iris = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .is_some_and(|w| w.active_iris_pack().is_some());
    if has_iris {
        let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
        let scroll = state.match_state.input.camera_3d.mc_shader_iris_scroll;
        for (row_idx, (_, row_r, _)) in layout.controls.iter().enumerate() {
            if !row_r.contains(mx, my) {
                continue;
            }
            if row_idx == 0 {
                if cur_screen.is_some() {
                    state.match_state.input.camera_3d.mc_shader_iris_screen = None;
                    state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
                } else if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                    if let Some(ip) = world_3d.active_iris_pack_mut() {
                        ip.cycle_profile();
                    }
                    world_3d.bump_iris_revision();
                }
            } else if row_idx < layout.controls.len().saturating_sub(2) {
                let entry_idx = scroll + (row_idx - 1);
                let clicked_entry = state
                    .renderer
                    .world_3d_renderer
                    .as_ref()
                    .and_then(|w| w.active_iris_pack())
                    .and_then(|ip| ip.visible_entries(cur_screen.as_deref()).get(entry_idx).cloned());
                match clicked_entry {
                    Some(crate::render::iris_pack::IrisMenuEntry::Subscreen { name, .. }) => {
                        state.match_state.input.camera_3d.mc_shader_iris_screen = Some(name);
                        state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
                    }
                    Some(crate::render::iris_pack::IrisMenuEntry::Option(opt_name)) => {
                        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                            if let Some(ip) = world_3d.active_iris_pack_mut()
                                && let Some(opt) = ip.options.get_mut(&opt_name)
                            {
                                opt.cycle_next();
                            }
                            world_3d.bump_iris_revision();
                        }
                    }
                    None => {}
                }
            }
            state.platform.window.request_redraw();
            return true;
        }
        return layout.panel.contains(mx, my);
    }
    for (row_idx, (id, row_r, track_r)) in layout.controls.iter().enumerate() {
        if id.slider_range().is_some() && (track_r.contains(mx, my) || row_r.contains(mx, my)) {
            let norm = ((mx - track_r.x) / track_r.w.max(1.0)).clamp(0.0, 1.0);
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                let mut env = world_3d.mc_env().clone();
                id.apply_norm(world_3d.active_mc_shaderpack_mut(), &mut env, norm);
                *world_3d.mc_env_mut() = env;
            }
            state.match_state.input.camera_3d.mc_shader_drag_row = Some(row_idx);
            state.platform.window.request_redraw();
            return true;
        }
        if row_r.contains(mx, my) {
            match id {
                ControlId::Profile => {
                    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                        let p = world_3d.active_mc_shaderpack_mut();
                        let next = match p.profile {
                            McQualityProfile::Low => McQualityProfile::Medium,
                            McQualityProfile::Medium => McQualityProfile::High,
                            McQualityProfile::High => McQualityProfile::Ultra,
                            McQualityProfile::Ultra => McQualityProfile::Low,
                        };
                        p.apply_profile(next);
                    }
                }
                ControlId::TimeAuto => {
                    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                        let e = world_3d.mc_env_mut();
                        e.auto_time_cycle = !e.auto_time_cycle;
                    }
                }
                ControlId::Meteors => {
                    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut()
                        && world_3d.active_mc_shaderpack().has_meteors
                    {
                        let e = world_3d.mc_env_mut();
                        e.meteor_enabled = !e.meteor_enabled;
                    }
                }
                ControlId::RenderStyle3D => {
                    crate::app::input::camera_3d::cycle_render_style_3d(state);
                }
                _ => {}
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    layout.panel.contains(mx, my)
}

/// Update active slider while dragging.
pub(crate) fn handle_cursor_moved(state: &mut AppState) -> bool {
    if !is_open(state) {
        return false;
    }
    let Some(row_idx) = state.match_state.input.camera_3d.mc_shader_drag_row else {
        return true;
    };
    let pack_count = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .map_or(0, |r| r.mc_shaderpacks().len());
    let Some(layout) = compute_layout(state, pack_count) else {
        return true;
    };
    let Some((id, _, track_r)) = layout.controls.get(row_idx) else {
        return true;
    };
    let [mx, _] = cursor_native_px(state);
    let norm = ((mx - track_r.x) / track_r.w.max(1.0)).clamp(0.0, 1.0);
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        let mut env = world_3d.mc_env().clone();
        id.apply_norm(world_3d.active_mc_shaderpack_mut(), &mut env, norm);
        *world_3d.mc_env_mut() = env;
    }
    state.platform.window.request_redraw();
    true
}

/// Draw the fused MC Shaderpack + Time/Weather + Terrain Relief + RenderStyle3D overlay.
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
    let active = world_3d.active_mc_shaderpack().clone();
    let env = world_3d.mc_env().clone();
    let style_label = state.persistence.options_profile.render_style_3d.label();
    let Some(layout) = compute_layout(state, packs.len()) else {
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

    let accent = [0.35, 0.85, 1.0];
    let amber = [1.0, 0.72, 0.28];
    let plain = [0.94, 0.97, 1.0];
    let muted = [0.62, 0.74, 0.84];
    let line = layout.line;
    let pad = layout.pad;
    let unit = layout.unit;

    let mut shapes = Vec::with_capacity(140);
    let mut letters = Vec::with_capacity(768);
    let mut rect = |r: Rect, tint: [f32; 3], alpha: f32| {
        shapes.push(SpriteInstance {
            position: [r.x.round(), r.y.round()],
            size: [r.w.round().max(1.0), r.h.round().max(1.0)],
            uv_size: [1.0, 1.0],
            tint,
            alpha,
            ..Default::default()
        });
    };
    let mut label = |s: &str, px: f32, mid: f32, max_w: f32, sz: f32, tint: [f32; 3]| {
        let scale = (line * sz / font.glyph_height().max(1.0))
            .min(max_w / font.text_width(s).max(1) as f32);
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

    rect(layout.panel, [0.025, 0.050, 0.080], 0.92);
    rect(
        Rect {
            x: layout.panel.x,
            y: layout.panel.y,
            w: layout.panel.w,
            h: 3.0,
        },
        accent,
        1.0,
    );
    let title_mid = layout.panel.y + line * 0.68;
    label(
        "光影与画质中心  (F8 关闭 · Shift+F8 切光影)",
        layout.panel.x + pad,
        title_mid,
        layout.btn_reload.x - layout.panel.x - pad * 1.5,
        0.58,
        plain,
    );
    for (r, text, tint) in [
        (layout.btn_reload, "重载", accent),
        (layout.btn_reset, "重置", amber),
        (layout.btn_close, "关闭", [1.0, 0.45, 0.40]),
    ] {
        let hover = r.contains(mx, my);
        rect(
            r,
            if hover { [0.20, 0.30, 0.38] } else { [0.10, 0.16, 0.22] },
            0.96,
        );
        label(
            text,
            r.x + 12.0 * unit,
            r.y + r.h * 0.5,
            r.w - 16.0 * unit,
            0.50,
            tint,
        );
    }
    rect(
        Rect {
            x: layout.panel.x + pad,
            y: layout.panel.y + line * 1.24,
            w: layout.panel.w - pad * 2.0,
            h: 1.0,
        },
        [0.24, 0.36, 0.44],
        1.0,
    );
    rect(
        Rect {
            x: layout.panel.x + layout.left_w,
            y: layout.panel.y + line * 1.40,
            w: 1.0,
            h: layout.panel.h - line * 2.15,
        },
        [0.22, 0.32, 0.40],
        1.0,
    );

    for (idx, r) in &layout.pack_rects {
        let Some(pack) = packs.get(*idx) else {
            continue;
        };
        let selected = *idx == active_idx;
        let hover = r.contains(mx, my);
        let bg = if selected {
            [0.12, 0.34, 0.44]
        } else if hover {
            [0.12, 0.20, 0.27]
        } else {
            [0.07, 0.11, 0.16]
        };
        rect(*r, bg, 0.95);
        if selected {
            rect(
                Rect {
                    x: r.x,
                    y: r.y,
                    w: 3.0,
                    h: r.h,
                },
                accent,
                1.0,
            );
        }
        label(
            &pack.display_name,
            r.x + 9.0 * unit,
            r.y + r.h * 0.5,
            r.w - 14.0 * unit,
            0.49,
            if selected { accent } else { plain },
        );
    }

    label(
        "昼夜快捷切换",
        layout.panel.x + pad,
        layout.phase_header_y,
        layout.left_w - pad * 1.4,
        0.46,
        muted,
    );
    let cur_phase = env.phase();
    for (phase, r) in layout.phase_btns {
        let selected = phase == cur_phase;
        let hover = r.contains(mx, my);
        rect(
            r,
            if selected {
                [0.24, 0.22, 0.10]
            } else if hover {
                [0.13, 0.21, 0.28]
            } else {
                [0.07, 0.11, 0.16]
            },
            0.96,
        );
        if selected {
            rect(
                Rect {
                    x: r.x,
                    y: r.y + r.h - 2.0,
                    w: r.w,
                    h: 2.0,
                },
                amber,
                1.0,
            );
        }
        label(
            phase.label(),
            r.x + 12.0 * unit,
            r.y + r.h * 0.5,
            r.w - 16.0 * unit,
            0.49,
            if selected { amber } else { plain },
        );
    }

    label(
        "天气系统",
        layout.panel.x + pad,
        layout.weather_header_y,
        layout.left_w - pad * 1.4,
        0.46,
        muted,
    );
    for (weather, r) in layout.weather_btns {
        let selected = weather == env.weather;
        let hover = r.contains(mx, my);
        rect(
            r,
            if selected {
                [0.11, 0.30, 0.42]
            } else if hover {
                [0.13, 0.21, 0.28]
            } else {
                [0.07, 0.11, 0.16]
            },
            0.96,
        );
        if selected {
            rect(
                Rect {
                    x: r.x,
                    y: r.y + r.h - 2.0,
                    w: r.w,
                    h: 2.0,
                },
                accent,
                1.0,
            );
        }
        label(
            weather.label(),
            r.x + 12.0 * unit,
            r.y + r.h * 0.5,
            r.w - 16.0 * unit,
            0.49,
            if selected { accent } else { plain },
        );
    }

    let iris_active = world_3d.active_iris_pack().cloned();
    if let Some(ref ip) = iris_active {
        // Real unmodified Iris/OptiFine `.zip` dynamic menu (verbatim from shaders.properties + lang/*.lang)
        let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
        let scroll = state.match_state.input.camera_3d.mc_shader_iris_scroll;
        let entries = ip.visible_entries(cur_screen.as_deref());
        let status_line = world_3d
            .iris_runtime()
            .map(|rt| {
                let first = rt
                    .statuses()
                    .iter()
                    .map(|s| format!("{}: {}", s.pass_name, if s.ok { "OK" } else { "ERR" }))
                    .collect::<Vec<_>>()
                    .join(" · ");
                if first.is_empty() {
                    rt.status_summary()
                } else {
                    format!("{} | {first}", rt.status_summary())
                }
            })
            .unwrap_or_else(|| "真实 GLSL 运行时待首帧编译".to_string());
        let status_detail = world_3d
            .iris_runtime()
            .and_then(|rt| rt.statuses().first())
            .map(|s| s.detail.clone())
            .unwrap_or_else(|| ip.summary_line());
        let last_row = layout.controls.len().saturating_sub(1);
        let second_last_row = layout.controls.len().saturating_sub(2);
        for (row_idx, (_, row_r, track_r)) in layout.controls.iter().enumerate() {
            let mid = row_r.y + row_r.h * 0.5;
            let hover = row_r.contains(mx, my);
            if hover && row_idx < second_last_row {
                rect(*row_r, [0.10, 0.17, 0.24], 0.55);
            }
            if row_idx == 0 {
                if let Some(ref scr_name) = cur_screen {
                    let scr_label = ip
                        .screens
                        .get(scr_name)
                        .map(|s| s.label.as_str())
                        .unwrap_or(scr_name.as_str());
                    label(
                        &format!("◄ 返回上级   [{scr_label}]  (滚轮翻页)"),
                        row_r.x + 4.0 * unit,
                        mid,
                        row_r.w - 8.0 * unit,
                        0.49,
                        accent,
                    );
                } else {
                    let prof = ip.active_profile.as_deref().unwrap_or("默认");
                    label(
                        "原包档位 (Profile)",
                        row_r.x + 4.0 * unit,
                        mid,
                        track_r.x - row_r.x - 8.0 * unit,
                        0.49,
                        plain,
                    );
                    let pill = Rect {
                        x: track_r.x,
                        y: track_r.y - 1.0,
                        w: track_r.w + 86.0 * unit,
                        h: track_r.h + 2.0,
                    };
                    rect(pill, [0.14, 0.34, 0.44], 0.95);
                    label(
                        &format!("◄  {}  ►", prof),
                        pill.x + 12.0 * unit,
                        mid,
                        pill.w - 20.0 * unit,
                        0.49,
                        accent,
                    );
                }
            } else if row_idx < second_last_row {
                let entry_idx = scroll + (row_idx - 1);
                if let Some(entry) = entries.get(entry_idx) {
                    let pill = Rect {
                        x: track_r.x,
                        y: track_r.y - 1.0,
                        w: track_r.w + 86.0 * unit,
                        h: track_r.h + 2.0,
                    };
                    match entry {
                        crate::render::iris_pack::IrisMenuEntry::Subscreen { label: slbl, .. } => {
                            label(
                                &format!("▸ {slbl}"),
                                row_r.x + 4.0 * unit,
                                mid,
                                track_r.x - row_r.x - 8.0 * unit,
                                0.48,
                                accent,
                            );
                            rect(pill, [0.10, 0.24, 0.36], 0.95);
                            label(
                                "进入子菜单 ›",
                                pill.x + 12.0 * unit,
                                mid,
                                pill.w - 20.0 * unit,
                                0.47,
                                accent,
                            );
                        }
                        crate::render::iris_pack::IrisMenuEntry::Option(opt_name) => {
                            if let Some(opt) = ip.options.get(opt_name) {
                                label(
                                    &opt.label,
                                    row_r.x + 4.0 * unit,
                                    mid,
                                    track_r.x - row_r.x - 8.0 * unit,
                                    0.48,
                                    plain,
                                );
                                rect(pill, [0.11, 0.22, 0.30], 0.95);
                                label(
                                    &opt.display_value(&ip.lang),
                                    pill.x + 12.0 * unit,
                                    mid,
                                    pill.w - 20.0 * unit,
                                    0.48,
                                    amber,
                                );
                            }
                        }
                    }
                }
            } else if row_idx == second_last_row {
                let page_note = if entries.len() > second_last_row.saturating_sub(1) {
                    format!(
                        "{status_line}  [{}-{} / {}]",
                        scroll + 1,
                        (scroll + second_last_row.saturating_sub(1)).min(entries.len()),
                        entries.len()
                    )
                } else {
                    status_line.clone()
                };
                label(
                    &page_note,
                    row_r.x + 4.0 * unit,
                    mid,
                    row_r.w - 8.0 * unit,
                    0.43,
                    accent,
                );
            } else if row_idx == last_row {
                label(
                    &status_detail,
                    row_r.x + 4.0 * unit,
                    mid,
                    row_r.w - 8.0 * unit,
                    0.41,
                    muted,
                );
            }
        }
    } else {
        for (id, row_r, track_r) in &layout.controls {
            let supported = id.is_supported(&active);
            let hover = supported && row_r.contains(mx, my);
            if hover {
                rect(*row_r, [0.10, 0.17, 0.24], 0.55);
            }
            let mid = row_r.y + row_r.h * 0.5;
            label(
                id.label(),
                row_r.x + 4.0 * unit,
                mid,
                track_r.x - row_r.x - 8.0 * unit,
                0.49,
                if supported { plain } else { [0.45, 0.52, 0.60] },
            );
            let val_text = id.display_value(&active, &env, &style_label);
            if !supported {
                label(
                    &val_text,
                    track_r.x + 8.0 * unit,
                    mid,
                    track_r.w,
                    0.46,
                    [0.48, 0.54, 0.62],
                );
                continue;
            }
            if let Some((lo, hi)) = id.slider_range() {
                let norm = ((id.value_f32(&active, &env) - lo) / (hi - lo).max(1e-4)).clamp(0.0, 1.0);
                let bar_col = match id {
                    ControlId::TimeOfDay => match env.phase() {
                        McTimePhase::Dawn | McTimePhase::Dusk => [0.96, 0.56, 0.26],
                        McTimePhase::Night => [0.38, 0.52, 0.92],
                        McTimePhase::Day => [0.28, 0.72, 0.94],
                    },
                    ControlId::Aurora => [0.16, 0.92, 0.62],
                    ControlId::MilkyWay => [0.64, 0.48, 0.96],
                    ControlId::TerrainRelief => [0.46, 0.84, 0.36],
                    _ => [0.24, 0.68, 0.88],
                };
                rect(*track_r, [0.14, 0.20, 0.26], 0.95);
                rect(
                    Rect {
                        x: track_r.x,
                        y: track_r.y,
                        w: track_r.w * norm,
                        h: track_r.h,
                    },
                    bar_col,
                    0.95,
                );
                let knob_x = track_r.x + track_r.w * norm - 3.0;
                rect(
                    Rect {
                        x: knob_x,
                        y: track_r.y - 2.0,
                        w: 6.0,
                        h: track_r.h + 4.0,
                    },
                    plain,
                    1.0,
                );
                label(
                    &val_text,
                    track_r.x + track_r.w + 8.0 * unit,
                    mid,
                    86.0 * unit,
                    0.47,
                    amber,
                );
            } else {
                let pill = Rect {
                    x: track_r.x,
                    y: track_r.y - 1.0,
                    w: track_r.w + 86.0 * unit,
                    h: track_r.h + 2.0,
                };
                let is_on = (*id == ControlId::TimeAuto && env.auto_time_cycle)
                    || (*id == ControlId::Meteors && env.meteor_enabled);
                rect(
                    pill,
                    if is_on {
                        [0.14, 0.38, 0.30]
                    } else if hover {
                        [0.18, 0.36, 0.46]
                    } else {
                        [0.12, 0.24, 0.32]
                    },
                    0.95,
                );
                label(
                    &format!("◄  {}  ►", val_text),
                    pill.x + 12.0 * unit,
                    mid,
                    pill.w - 20.0 * unit,
                    0.49,
                    if is_on { [0.46, 0.98, 0.72] } else { accent },
                );
            }
        }
    }

    let footer = if let Some(ref ip) = iris_active {
        format!("已加载真实 Iris 原包: {}  ({})", ip.name, ip.summary_line())
    } else {
        "当前为内置近似预设 · 将真实 MC 光影 .zip (如 photon / BSL) 放入 shaderpacks/ 点“重载”即可加载原包菜单".to_string()
    };
    label(
        &footer,
        layout.panel.x + pad,
        layout.panel.y + layout.panel.h - line * 0.36,
        layout.panel.w - pad * 2.0,
        0.41,
        muted,
    );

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
