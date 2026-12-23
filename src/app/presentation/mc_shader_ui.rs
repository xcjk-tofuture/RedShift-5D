//! Standalone in-game Minecraft shaderpack settings page (`F8` to toggle,
//! `Shift+F8` to quick-cycle packs, `Esc` to close).
//!
//! Styled after the Iris / OptiFine Shaders screen: left column lists all
//! built-in presets and imported `shaderpacks/` packs; right column offers
//! live sliders and toggles for volumetric clouds, water reflections, foliage
//! wind sway, weather system (Clear / Rain / Storm / Snow), bloom, light
//! shafts, atmospheric fog, sharpening, exposure, contrast, saturation, and
//! tone-mapping curve.

use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::render::bit_font::TextRaster;
use crate::render::mc_shaderpack::McShaderpackConfig;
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
    WeatherKind,
    WeatherIntensity,
    CloudDensity,
    WaterReflect,
    FoliageWind,
    BloomStrength,
    LightShafts,
    FogDensity,
    Sharpen,
    Exposure,
    Contrast,
    Saturation,
    Tonemap,
}

impl ControlId {
    const ALL: [Self; 13] = [
        Self::WeatherKind,
        Self::WeatherIntensity,
        Self::CloudDensity,
        Self::WaterReflect,
        Self::FoliageWind,
        Self::BloomStrength,
        Self::LightShafts,
        Self::FogDensity,
        Self::Sharpen,
        Self::Exposure,
        Self::Contrast,
        Self::Saturation,
        Self::Tonemap,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::WeatherKind => "天气系统",
            Self::WeatherIntensity => "天气强度",
            Self::CloudDensity => "体积云密度",
            Self::WaterReflect => "水面反射",
            Self::FoliageWind => "树叶晃动",
            Self::BloomStrength => "Bloom 泛光",
            Self::LightShafts => "体积光柱",
            Self::FogDensity => "大气雾效",
            Self::Sharpen => "高清锐化",
            Self::Exposure => "曝光亮度",
            Self::Contrast => "画面对比",
            Self::Saturation => "色彩饱和",
            Self::Tonemap => "色调映射",
        }
    }

    fn slider_range(self) -> Option<(f32, f32)> {
        match self {
            Self::WeatherIntensity => Some((0.0, 1.0)),
            Self::CloudDensity => Some((0.0, 1.0)),
            Self::WaterReflect => Some((0.5, 2.0)),
            Self::FoliageWind => Some((0.0, 2.0)),
            Self::BloomStrength => Some((0.0, 0.65)),
            Self::LightShafts => Some((0.0, 0.55)),
            Self::FogDensity => Some((0.0, 0.35)),
            Self::Sharpen => Some((0.0, 0.65)),
            Self::Exposure => Some((0.60, 1.80)),
            Self::Contrast => Some((0.80, 1.45)),
            Self::Saturation => Some((0.60, 1.60)),
            Self::WeatherKind | Self::Tonemap => None,
        }
    }

    fn value_f32(self, p: &McShaderpackConfig) -> f32 {
        match self {
            Self::WeatherIntensity => p.weather_intensity,
            Self::CloudDensity => p.cloud_density,
            Self::WaterReflect => p.water_reflect_boost,
            Self::FoliageWind => p.foliage_wind,
            Self::BloomStrength => {
                if p.bloom_enabled {
                    p.bloom_strength
                } else {
                    0.0
                }
            }
            Self::LightShafts => {
                if p.light_shafts_enabled {
                    p.light_shaft_strength
                } else {
                    0.0
                }
            }
            Self::FogDensity => p.fog_density,
            Self::Sharpen => p.sharpen_strength,
            Self::Exposure => p.exposure,
            Self::Contrast => p.contrast,
            Self::Saturation => p.saturation,
            Self::WeatherKind | Self::Tonemap => 0.0,
        }
    }

    fn apply_norm(self, p: &mut McShaderpackConfig, norm: f32) {
        let Some((lo, hi)) = self.slider_range() else {
            return;
        };
        let v = lo + (hi - lo) * norm.clamp(0.0, 1.0);
        match self {
            Self::WeatherIntensity => p.weather_intensity = v,
            Self::CloudDensity => p.cloud_density = v,
            Self::WaterReflect => p.water_reflect_boost = v,
            Self::FoliageWind => p.foliage_wind = v,
            Self::BloomStrength => {
                p.bloom_enabled = v > 0.005;
                p.bloom_strength = v;
            }
            Self::LightShafts => {
                p.light_shafts_enabled = v > 0.005;
                p.light_shaft_strength = v;
            }
            Self::FogDensity => p.fog_density = v,
            Self::Sharpen => p.sharpen_strength = v,
            Self::Exposure => p.exposure = v,
            Self::Contrast => p.contrast = v,
            Self::Saturation => p.saturation = v,
            Self::WeatherKind | Self::Tonemap => {}
        }
        p.sanitize();
    }

    fn display_value(self, p: &McShaderpackConfig) -> String {
        match self {
            Self::WeatherKind => p.weather.label().to_string(),
            Self::Tonemap => p.tonemap.label().to_string(),
            Self::Exposure | Self::Contrast | Self::Saturation => {
                format!("{:.2}", self.value_f32(p))
            }
            _ => format!("{}%", (self.value_f32(p) * 100.0).round() as i32),
        }
    }
}

struct Layout {
    panel: Rect,
    btn_reload: Rect,
    btn_reset: Rect,
    btn_close: Rect,
    pack_rects: Vec<(usize, Rect)>,
    controls: Vec<(ControlId, Rect, Rect)>, // (id, row_rect, track_rect)
    unit: f32,
    line: f32,
    pad: f32,
    left_w: f32,
}

fn compute_layout(state: &AppState, pack_count: usize) -> Option<Layout> {
    let gpu = &state.renderer.gpu;
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    let raster = super::window_ui::dialog_raster(state).unwrap_or(TextRaster::NATIVE);
    let [left, top] = raster.point([vx as f32, vy as f32]);
    let w = (vw as f32 * raster.scale).min(gpu.config.width as f32 - left);
    let h = (vh as f32 * raster.scale).min(gpu.config.height as f32 - top);
    if w < 320.0 || h < 260.0 {
        return None;
    }
    let panel_w = (w * 0.72).clamp(480.0, 820.0).min(w - 20.0).round();
    let rows = ControlId::ALL.len() as f32;
    let line = ((h * 0.78) / (rows + 3.2)).clamp(22.0, 34.0).round();
    let unit = (line / 28.0).max(0.75);
    let pad = (14.0 * unit).round();
    let panel_h = (line * (rows + 2.8) + pad).min(h - 24.0).round();
    let px = (left + (w - panel_w) * 0.5).round();
    let py = (top + (h - panel_h) * 0.5).round();
    let panel = Rect {
        x: px,
        y: py,
        w: panel_w,
        h: panel_h,
    };

    let btn_w = (62.0 * unit).round();
    let btn_h = (line * 0.80).round();
    let btn_y = (py + pad * 0.55).round();
    let btn_close = Rect {
        x: px + panel_w - pad - btn_w,
        y: btn_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reset = Rect {
        x: btn_close.x - btn_w - 8.0 * unit,
        y: btn_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reload = Rect {
        x: btn_reset.x - btn_w - 8.0 * unit,
        y: btn_y,
        w: btn_w,
        h: btn_h,
    };

    let body_y = py + line * 1.45;
    let left_w = (panel_w * 0.34).clamp(175.0, 265.0).round();
    let max_packs = ((panel_h - line * 2.2) / (line * 1.12)).floor().max(1.0) as usize;
    let visible_packs = pack_count.min(max_packs);
    let mut pack_rects = Vec::with_capacity(visible_packs);
    for i in 0..visible_packs {
        pack_rects.push((
            i,
            Rect {
                x: px + pad,
                y: body_y + (i as f32) * line * 1.12,
                w: left_w - pad * 1.2,
                h: line * 0.96,
            },
        ));
    }

    let rx = px + left_w + pad;
    let rw = panel_w - left_w - pad * 2.0;
    let label_w = (96.0 * unit).round();
    let val_w = (62.0 * unit).round();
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

/// Handle pointer button events while the shader settings page is open.
/// Returns `true` if the event was consumed.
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
        }
        crate::app::input::messages::post_selection_navigation_text(state, "已重置当前光影参数");
        state.platform.window.request_redraw();
        return true;
    }
    for (idx, r) in &layout.pack_rects {
        if r.contains(mx, my) {
            let msg = state
                .renderer
                .world_3d_renderer
                .as_mut()
                .map(|w| {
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
    for (row_idx, (id, row_r, track_r)) in layout.controls.iter().enumerate() {
        if id.slider_range().is_some() && (track_r.contains(mx, my) || row_r.contains(mx, my)) {
            let norm = ((mx - track_r.x) / track_r.w.max(1.0)).clamp(0.0, 1.0);
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                id.apply_norm(world_3d.active_mc_shaderpack_mut(), norm);
            }
            state.match_state.input.camera_3d.mc_shader_drag_row = Some(row_idx);
            state.platform.window.request_redraw();
            return true;
        }
        if row_r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                let p = world_3d.active_mc_shaderpack_mut();
                match id {
                    ControlId::WeatherKind => p.weather = p.weather.next(),
                    ControlId::Tonemap => p.tonemap = p.tonemap.next(),
                    _ => {}
                }
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    // Consume clicks anywhere on the panel so they never fire/order units behind it.
    layout.panel.contains(mx, my)
}

/// Update active slider while dragging. Returns `true` if consumed.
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
        id.apply_norm(world_3d.active_mc_shaderpack_mut(), norm);
    }
    state.platform.window.request_redraw();
    true
}

/// Draw the Iris/OptiFine-style MC Shaderpack settings overlay.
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

    let mut shapes = Vec::with_capacity(96);
    let mut letters = Vec::with_capacity(512);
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

    // Panel backdrop + glowing top border
    rect(layout.panel, [0.03, 0.055, 0.085], 0.92);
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
    // Title
    let title_mid = layout.panel.y + line * 0.68;
    label(
        "MC 光影配置  (F8 关闭 · Shift+F8 快切)",
        layout.panel.x + pad,
        title_mid,
        layout.btn_reload.x - layout.panel.x - pad * 1.5,
        0.60,
        plain,
    );
    // Header buttons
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
    // Header divider + vertical split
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
            h: layout.panel.h - line * 2.25,
        },
        [0.22, 0.32, 0.40],
        1.0,
    );

    // Left column: shaderpack selector list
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
            r.x + 10.0 * unit,
            r.y + r.h * 0.5,
            r.w - 16.0 * unit,
            0.49,
            if selected { accent } else { plain },
        );
    }

    // Right column: live parameter sliders & toggles
    for (id, row_r, track_r) in &layout.controls {
        let hover = row_r.contains(mx, my);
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
            plain,
        );
        let val_text = id.display_value(&active);
        if let Some((lo, hi)) = id.slider_range() {
            let norm = ((id.value_f32(&active) - lo) / (hi - lo).max(1e-4)).clamp(0.0, 1.0);
            rect(*track_r, [0.14, 0.20, 0.26], 0.95);
            rect(
                Rect {
                    x: track_r.x,
                    y: track_r.y,
                    w: track_r.w * norm,
                    h: track_r.h,
                },
                [0.24, 0.68, 0.88],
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
                54.0 * unit,
                0.47,
                amber,
            );
        } else {
            let pill = Rect {
                x: track_r.x,
                y: track_r.y - 1.0,
                w: track_r.w + 52.0 * unit,
                h: track_r.h + 2.0,
            };
            rect(
                pill,
                if hover { [0.18, 0.36, 0.46] } else { [0.12, 0.24, 0.32] },
                0.95,
            );
            label(
                &format!("◄  {}  ►", val_text),
                pill.x + 12.0 * unit,
                mid,
                pill.w - 20.0 * unit,
                0.49,
                accent,
            );
        }
    }

    // Footer hint
    label(
        "将 MC 光影包 (.zip 或解压目录) 放入 shaderpacks/ 后点“重载”即可导入",
        layout.panel.x + pad,
        layout.panel.y + layout.panel.h - line * 0.45,
        layout.panel.w - pad * 2.0,
        0.44,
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
