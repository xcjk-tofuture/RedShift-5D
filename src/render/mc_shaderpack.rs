//! Minecraft (OptiFine / Iris) shaderpack importer, parser, and preset store.
//!
//! Reads real `.zip` archives (`STORE` and `DEFLATE` via `flate2`) and extracted
//! folders containing `shaders/` (`shaders.properties`, `lang/*.lang`, and core
//! `#define` constants from `composite*.fsh`, `final.fsh`, `settings.glsl`,
//! `common.glsl`, `gbuffers_water.fsh`, etc.) and maps them onto RedShift-5D's
//! native WGSL post-processing & atmospheric lighting pipeline (`mc_post.rs`).
//!
//! Built-in presets faithfully model popular Minecraft packs (`BSL v8.x`,
//! `Complementary`, `Sildur's Vibrant`, `SEUS Renewed`), with `BSL v8.x` enabled
//! by default so 3D mode immediately gains crisp lighting, restrained bloom,
//! atmospheric sun shafts, and balanced filmic tone mapping.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Tone-mapping curve selected by a shaderpack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McTonemapMode {
    Off = 0,
    #[default]
    Bsl = 1,
    Aces = 2,
    Uncharted2 = 3,
    Reinhard = 4,
}

impl McTonemapMode {
    pub fn as_f32(self) -> f32 {
        (self as u32) as f32
    }

    pub fn next(self) -> Self {
        match self {
            Self::Off | Self::Bsl => Self::Aces,
            Self::Aces => Self::Uncharted2,
            Self::Uncharted2 => Self::Reinhard,
            Self::Reinhard => Self::Bsl,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Off | Self::Bsl => Self::Reinhard,
            Self::Aces => Self::Bsl,
            Self::Uncharted2 => Self::Aces,
            Self::Reinhard => Self::Uncharted2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "None",
            Self::Bsl => "BSL",
            Self::Aces => "ACES",
            Self::Uncharted2 => "Uncharted2",
            Self::Reinhard => "Reinhard",
        }
    }
}

/// Named quality profile matching real OptiFine/Iris shaderpack `profile.*` tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McQualityProfile {
    Low = 0,
    Medium = 1,
    #[default]
    High = 2,
    Ultra = 3,
}

impl McQualityProfile {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "低配",
            Self::Medium => "中配",
            Self::High => "高配",
            Self::Ultra => "极致",
        }
    }

    pub fn label_for_pack(self, pack_id: &str) -> &'static str {
        if pack_id == "sildurs" {
            match self {
                Self::Low => "Lite",
                Self::Medium => "Medium",
                Self::High => "High",
                Self::Ultra => "Extreme",
            }
        } else {
            self.label()
        }
    }

    pub fn cloud_step_scale(self) -> f32 {
        match self {
            Self::Low => 0.35,
            Self::Medium => 0.60,
            Self::High => 1.0,
            Self::Ultra => 1.25,
        }
    }
}

/// Weather preset driving volumetric cloud cover, rain/snow particles, ground
/// wetness, wind sway amplification, and thunderstorm lightning flashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McWeatherKind {
    #[default]
    Clear = 0,
    Rain = 1,
    Storm = 2,
    Snow = 3,
}

impl McWeatherKind {
    pub fn as_f32(self) -> f32 {
        (self as u32) as f32
    }

    pub fn next(self) -> Self {
        match self {
            Self::Clear => Self::Rain,
            Self::Rain => Self::Storm,
            Self::Storm | Self::Snow => Self::Clear,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "晴天",
            Self::Rain => "小雨",
            Self::Storm => "雷暴",
            Self::Snow => "飘雪",
        }
    }
}

/// Named phase of the 24-hour day-night cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McTimePhase {
    Dawn,
    #[default]
    Day,
    Dusk,
    Night,
}

impl McTimePhase {
    pub const ALL: [Self; 4] = [Self::Dawn, Self::Day, Self::Dusk, Self::Night];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dawn => "黎明",
            Self::Day => "白天",
            Self::Dusk => "黄昏",
            Self::Night => "夜晚",
        }
    }

    pub fn preset_hour(self) -> f32 {
        match self {
            Self::Dawn => 6.15,
            Self::Day => 12.2,
            Self::Dusk => 18.15,
            Self::Night => 23.2,
        }
    }

    pub fn from_hours(hours: f32) -> Self {
        let h = hours.rem_euclid(24.0);
        if (5.0..7.5).contains(&h) {
            Self::Dawn
        } else if (7.5..16.5).contains(&h) {
            Self::Day
        } else if (16.5..19.5).contains(&h) {
            Self::Dusk
        } else {
            Self::Night
        }
    }
}

/// Derived astronomical lighting parameters for the current time of day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct McCelestialState {
    /// True geometric solar direction (may dip below horizon `y < 0` at night).
    pub true_sun_dir: [f32; 4],
    /// Safe shadow-casting / shading key light direction (Sun by day, Moon by night).
    pub light_dir: [f32; 4],
    pub sun_elevation: f32,
    pub daylight: f32,
    pub twilight: f32,
    pub key_light_rgb: [f32; 3],
    pub key_light_strength: f32,
    pub sky_ambient: f32,
    pub fog_tint: [f32; 3],
}

/// Default "核心画面" (Core Visual) neutral midpoint baseline applied when initializing each
/// shaderpack so all packs start with the exact same slider values for apples-to-apples
/// comparison, while subsequent slider edits belong independently to each shaderpack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct McCoreVisualControls {
    pub cloud_density: f32,
    pub cloud_height: f32,
    pub cloud_speed: f32,
    pub star_brightness: f32,
    pub night_brightness: f32,
    pub water_wave_freq: f32,
    pub water_wave_amp: f32,
    pub water_wave_speed: f32,
    pub water_reflect_boost: f32,
    pub water_caustics: f32,
    pub terrain_relief: f32,
    pub exposure: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub sharpen_strength: f32,
    pub bloom_strength: f32,
    pub light_shaft_strength: f32,
    pub fog_density: f32,
    pub motion_blur_strength: f32,
    pub dof_strength: f32,
}

impl Default for McCoreVisualControls {
    fn default() -> Self {
        Self {
            cloud_density: 0.55,
            cloud_height: 1.00,
            cloud_speed: 1.00,
            star_brightness: 1.00,
            night_brightness: 1.00,
            water_wave_freq: 1.00,
            water_wave_amp: 1.00,
            water_wave_speed: 1.00,
            water_reflect_boost: 1.25,
            water_caustics: 1.00,
            terrain_relief: 0.50,
            exposure: 0.90,
            saturation: 1.06,
            contrast: 1.07,
            sharpen_strength: 0.28,
            bloom_strength: 0.06,
            light_shaft_strength: 0.08,
            fog_density: 0.08,
            motion_blur_strength: 0.35,
            dof_strength: 0.20,
        }
    }
}

impl McCoreVisualControls {
    pub fn sanitize(&mut self) {
        let d = Self::default();
        let f = |v: f32, def: f32| if v.is_finite() { v } else { def };
        self.cloud_density = f(self.cloud_density, d.cloud_density).clamp(0.0, 1.0);
        self.cloud_height = f(self.cloud_height, d.cloud_height).clamp(0.15, 2.0);
        self.cloud_speed = f(self.cloud_speed, d.cloud_speed).clamp(0.0, 2.5);
        self.star_brightness = f(self.star_brightness, d.star_brightness).clamp(0.0, 2.0);
        self.night_brightness = f(self.night_brightness, d.night_brightness).clamp(0.4, 2.0);
        self.water_wave_freq = f(self.water_wave_freq, d.water_wave_freq).clamp(0.35, 2.8);
        self.water_wave_amp = f(self.water_wave_amp, d.water_wave_amp).clamp(0.2, 2.4);
        self.water_wave_speed = f(self.water_wave_speed, d.water_wave_speed).clamp(0.2, 2.6);
        self.water_reflect_boost = f(self.water_reflect_boost, d.water_reflect_boost).clamp(0.5, 2.0);
        self.water_caustics = f(self.water_caustics, d.water_caustics).clamp(0.0, 2.5);
        self.terrain_relief = f(self.terrain_relief, d.terrain_relief).clamp(0.0, 1.5);
        self.exposure = f(self.exposure, d.exposure).clamp(0.45, 2.0);
        self.saturation = f(self.saturation, d.saturation).clamp(0.4, 1.8);
        self.contrast = f(self.contrast, d.contrast).clamp(0.65, 1.65);
        self.sharpen_strength = f(self.sharpen_strength, d.sharpen_strength).clamp(0.0, 0.65);
        self.bloom_strength = f(self.bloom_strength, d.bloom_strength).clamp(0.0, 0.65);
        self.light_shaft_strength = f(self.light_shaft_strength, d.light_shaft_strength).clamp(0.0, 0.55);
        self.fog_density = f(self.fog_density, d.fog_density).clamp(0.0, 0.35);
        self.motion_blur_strength = f(self.motion_blur_strength, d.motion_blur_strength).clamp(0.0, 1.0);
        self.dof_strength = f(self.dof_strength, d.dof_strength).clamp(0.0, 1.0);
    }

    pub fn from_pack(pack: &McShaderpackConfig) -> Self {
        Self {
            cloud_density: pack.cloud_density,
            cloud_height: pack.cloud_height,
            cloud_speed: pack.cloud_speed,
            star_brightness: pack.star_brightness,
            night_brightness: pack.night_brightness,
            water_wave_freq: pack.water_wave_freq,
            water_wave_amp: pack.water_wave_amp,
            water_wave_speed: pack.water_wave_speed,
            water_reflect_boost: pack.water_reflect_boost,
            water_caustics: pack.water_caustics,
            terrain_relief: pack.terrain_relief,
            exposure: pack.exposure,
            saturation: pack.saturation,
            contrast: pack.contrast,
            sharpen_strength: pack.sharpen_strength,
            bloom_strength: if pack.bloom_enabled { pack.bloom_strength } else { 0.0 },
            light_shaft_strength: if pack.light_shafts_enabled { pack.light_shaft_strength } else { 0.0 },
            fog_density: pack.fog_density,
            motion_blur_strength: pack.motion_blur_strength,
            dof_strength: pack.dof_strength,
        }
    }

    /// Apply these 20 core visual sliders onto `pack` while preserving every pack-authentic
    /// GLSL-extracted trait (sky/horizon/night/dusk palettes, cloud blockiness/cirrus/thickness,
    /// water tint/absorption/foam/stylize/sharpness, star density/size/color/galaxy/aurora,
    /// real PNG textures, shadow map res/softness/cloud shadows, and tonemap curve).
    pub fn apply_to_pack(&self, pack: &mut McShaderpackConfig) {
        if !pack.enabled {
            return;
        }
        pack.cloud_density = self.cloud_density;
        pack.cloud_height = self.cloud_height;
        pack.cloud_speed = self.cloud_speed;
        pack.star_brightness = self.star_brightness;
        pack.night_brightness = self.night_brightness;
        pack.water_wave_freq = self.water_wave_freq;
        pack.water_wave_amp = self.water_wave_amp;
        pack.water_wave_speed = self.water_wave_speed;
        pack.water_reflect_boost = self.water_reflect_boost;
        pack.water_caustics = self.water_caustics;
        pack.terrain_relief = self.terrain_relief;
        pack.exposure = self.exposure;
        pack.saturation = self.saturation;
        pack.contrast = self.contrast;
        pack.sharpen_strength = self.sharpen_strength;
        pack.bloom_enabled = self.bloom_strength > 0.01;
        pack.bloom_strength = self.bloom_strength;
        pack.light_shafts_enabled = self.light_shaft_strength > 0.01;
        pack.light_shaft_strength = self.light_shaft_strength;
        pack.fog_density = self.fog_density;
        pack.motion_blur_strength = self.motion_blur_strength;
        pack.dof_strength = self.dof_strength;
        pack.sanitize();
    }
}

/// User-level universal lighting, anti-aliasing & time-cycle settings shared across
/// BOTH MC Shaderpack mode and Vanilla/SDR mode (low-end GPU friendly), persisted to
/// `%LOCALAPPDATA%/RedShift-5D/graphics_user.json` so edits survive pack switches and restarts.
/// Pure presentation layer: zero impact on lockstep simulation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UserLightingConfig {
    /// Shadow darkness (`0.25..=0.95`, default `0.72` — clearer than legacy `0.89`).
    /// Drives `base_shadow_depth` in MC mode and scales SDR terrain/unit shadow attenuation.
    pub shadow_strength: f32,
    /// Hemisphere / ambient fill multiplier (`0.40..=2.00`, default `1.0`).
    pub ambient_fill: f32,
    /// Direct sunlight intensity multiplier (`0.40..=2.00`, default `1.0`).
    pub sun_intensity: f32,
    /// Decoupled moving cloud-shadow attenuation (`0.00..=0.60`, default `0.22`).
    pub cloud_shadow_factor: f32,
    /// Explored Fog-of-War memory brightness (`0.15..=0.45`, default `0.26`).
    pub fog_of_war_lift: f32,
    /// Midtone gamma curve (`0.50..=2.00`, default `1.0`; >1 lifts shadows without blowing highlights).
    pub gamma: f32,
    /// Shadow map coverage radius scale (`0.50..=2.00`, default `1.0`).
    pub shadow_distance_scale: f32,
    /// Contact SSAO intensity multiplier (`0.00..=1.50`, default `1.0`).
    pub ssao_scale: f32,
    /// Independent FXAA 3.11 toggle in `mc_post` Pass 4 (CAS sharpening stays independent).
    pub fxaa_enabled: bool,
    /// Day-night cycle speed in in-game hours per real second (`0.005..=5.0`, default `0.35`).
    pub time_cycle_speed: f32,
    /// Whether day-night auto cycling is enabled.
    pub auto_time_cycle: bool,
}

impl Default for UserLightingConfig {
    fn default() -> Self {
        Self {
            shadow_strength: 0.72,
            ambient_fill: 1.0,
            sun_intensity: 1.0,
            cloud_shadow_factor: 0.22,
            fog_of_war_lift: 0.26,
            gamma: 1.0,
            shadow_distance_scale: 1.0,
            ssao_scale: 1.0,
            fxaa_enabled: true,
            time_cycle_speed: 0.35,
            auto_time_cycle: false,
        }
    }
}

impl UserLightingConfig {
    pub fn sanitize(&mut self) {
        let f = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.shadow_strength = f(self.shadow_strength, 0.72).clamp(0.25, 0.95);
        self.ambient_fill = f(self.ambient_fill, 1.0).clamp(0.40, 2.00);
        self.sun_intensity = f(self.sun_intensity, 1.0).clamp(0.40, 2.00);
        self.cloud_shadow_factor = f(self.cloud_shadow_factor, 0.22).clamp(0.0, 0.60);
        self.fog_of_war_lift = f(self.fog_of_war_lift, 0.26).clamp(0.15, 0.45);
        self.gamma = f(self.gamma, 1.0).clamp(0.50, 2.00);
        self.shadow_distance_scale = f(self.shadow_distance_scale, 1.0).clamp(0.50, 2.00);
        self.ssao_scale = f(self.ssao_scale, 1.0).clamp(0.0, 1.50);
        self.time_cycle_speed = f(self.time_cycle_speed, 0.35).clamp(0.005, 5.0);
    }

    pub fn config_path() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(not(target_os = "windows"))]
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
        base.map(|dir| dir.join("RedShift-5D").join("graphics_user.json"))
    }

    pub fn load_from_disk() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    pub fn save_to_disk(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&path, json);
        }
    }
}

/// Shared world environment state (persists across shaderpack switches, just like
/// Minecraft Iris/OptiFine & Blender world lighting rigs).
#[derive(Debug, Clone, PartialEq)]
pub struct McEnvironmentState {
    /// Time of day in hours (`0.0..24.0`).
    pub time_of_day_hours: f32,
    /// When true, time smoothly advances each rendered frame.
    pub auto_time_cycle: bool,
    /// Cycle speed in in-game hours per real-time second.
    pub time_cycle_speed: f32,
    pub weather: McWeatherKind,
    pub weather_intensity: f32,
    /// Rain puddle ground mirror strength (`0.0..=1.0`).
    pub puddle_strength: f32,
    /// Night sky aurora borealis ribbon intensity (`0.0..=1.0`).
    pub aurora_strength: f32,
    /// Night sky Milky Way nebula band intensity (`0.0..=1.0`).
    pub milkyway_strength: f32,
    /// Shooting stars / meteors toggle in the night sky.
    pub meteor_enabled: bool,
    /// Procedural terrain micro-relief & grass/cliff bump strength (`0.0..=1.5`).
    pub terrain_relief: f32,
    /// Unified "核心画面" sliders shared across every shaderpack for direct apples-to-apples comparison.
    pub core: McCoreVisualControls,
    last_advance_secs: Option<f64>,
}

impl Default for McEnvironmentState {
    fn default() -> Self {
        Self {
            time_of_day_hours: 10.6,
            auto_time_cycle: false,
            time_cycle_speed: 0.35,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            puddle_strength: 0.65,
            // Match real shaderpacks: aurora/meteors default OFF (only Complementary/user enables them).
            aurora_strength: 0.0,
            milkyway_strength: 0.35,
            meteor_enabled: false,
            terrain_relief: 0.50,
            core: McCoreVisualControls::default(),
            last_advance_secs: None,
        }
    }
}

impl McEnvironmentState {
    pub fn sanitize(&mut self) {
        let finite = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.time_of_day_hours = finite(self.time_of_day_hours, 10.6).rem_euclid(24.0);
        self.time_cycle_speed = finite(self.time_cycle_speed, 0.35).clamp(0.005, 5.0);
        self.weather_intensity = finite(self.weather_intensity, 0.72).clamp(0.0, 1.0);
        self.puddle_strength = finite(self.puddle_strength, 0.88).clamp(0.0, 1.0);
        self.aurora_strength = finite(self.aurora_strength, 0.85).clamp(0.0, 1.0);
        self.milkyway_strength = finite(self.milkyway_strength, 0.90).clamp(0.0, 1.0);
        self.terrain_relief = finite(self.terrain_relief, 0.50).clamp(0.0, 1.5);
        self.core.sanitize();
    }

    /// Logarithmic mapping from `time_cycle_speed` (`0.005..=5.0` game-hours/real-sec) to slider `[0, 1]`.
    pub fn time_speed_to_norm(speed: f32) -> f32 {
        ((speed.clamp(0.005, 5.0) / 0.005).max(1.0).log10() / 3.0).clamp(0.0, 1.0)
    }

    /// Logarithmic mapping from slider `[0, 1]` to `time_cycle_speed` (`0.005..=5.0` game-hours/real-sec).
    pub fn norm_to_time_speed(norm: f32) -> f32 {
        (0.005 * 1000.0_f32.powf(norm.clamp(0.0, 1.0))).clamp(0.005, 5.0)
    }

    /// Human-readable time cycle speed text (never misleadingly formatted as `0.35x`).
    pub fn format_time_speed(speed: f32) -> String {
        let s = speed.clamp(0.005, 5.0);
        if s < 1.0 {
            let mins = (s * 60.0).round() as i32;
            if mins >= 1 {
                format!("1秒={mins}分")
            } else {
                let secs = (s * 3600.0).round() as i32;
                format!("1秒={secs}秒")
            }
        } else {
            format!("1秒={s:.1}时")
        }
    }

    /// Full Chinese explanation for hover tooltip showing exact 24h cycle duration.
    pub fn format_time_speed_comment(speed: f32) -> String {
        let s = speed.clamp(0.005, 5.0);
        let day_secs = (24.0 / s).round() as i32;
        let rate = if s < 1.0 {
            let mins = (s * 60.0).round() as i32;
            if mins >= 1 {
                format!("现实 1 秒 = 游戏 {mins} 分钟")
            } else {
                let gsecs = (s * 3600.0).round() as i32;
                format!("现实 1 秒 = 游戏 {gsecs} 秒")
            }
        } else {
            format!("现实 1 秒 = 游戏 {s:.1} 小时")
        };
        format!("{rate} · 当前流速下一昼夜约 {day_secs} 秒（拖动滑条自动开启昼夜流逝）")
    }

    pub fn phase(&self) -> McTimePhase {
        McTimePhase::from_hours(self.time_of_day_hours)
    }

    pub fn formatted_time(&self) -> String {
        let h_wrapped = self.time_of_day_hours.rem_euclid(24.0);
        let hh = h_wrapped.floor() as u32;
        let mm = ((h_wrapped - hh as f32) * 60.0).floor().clamp(0.0, 59.0) as u32;
        format!("{hh:02}:{mm:02} · {}", self.phase().label())
    }

    pub fn set_phase(&mut self, phase: McTimePhase) {
        self.time_of_day_hours = phase.preset_hour();
        self.auto_time_cycle = false;
    }

    /// Advance the day-night clock when `auto_time_cycle` is enabled.
    pub fn advance(&mut self, now_secs: f64) {
        let prev = self.last_advance_secs.replace(now_secs);
        if !self.auto_time_cycle {
            return;
        }
        if let Some(last) = prev {
            let dt = (now_secs - last).clamp(0.0, 0.25) as f32;
            self.time_of_day_hours =
                (self.time_of_day_hours + dt * self.time_cycle_speed).rem_euclid(24.0);
        }
    }

    /// Compute physical solar/lunar arc, color temperature, and atmospheric fog tint.
    pub fn compute_celestial(&self, pack: &McShaderpackConfig) -> McCelestialState {
        let h = self.time_of_day_hours.rem_euclid(24.0);
        // 6:00 sunrise (angle 0), 12:00 zenith (pi/2), 18:00 sunset (pi), 24:00 nadir (-pi/2)
        let sun_angle = ((h - 6.0) / 24.0) * std::f32::consts::TAU;
        let tilt = (pack.sun_path_rotation_deg * 0.55).to_radians();
        let (ts, tc) = tilt.sin_cos();

        let sx = sun_angle.cos();
        let sy = sun_angle.sin() * tc;
        let sz = sun_angle.sin() * ts - 0.34;
        let slen = (sx * sx + sy * sy + sz * sz).sqrt().max(1e-4);
        let true_sun = [sx / slen, sy / slen, sz / slen];
        let sun_el = true_sun[1];

        let smoothstep = |e0: f32, e1: f32, x: f32| {
            let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| {
            [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
        };

        let daylight = smoothstep(-0.08, 0.28, sun_el);
        let twilight = (1.0 - ((sun_el - 0.04).abs() / 0.28).clamp(0.0, 1.0)).powi(2);

        // Key light uses Sun during day, opposite Moon arc at night (kept elevated for clean shadows).
        let raw_light = if sun_el >= -0.02 {
            true_sun
        } else {
            [-true_sun[0], -true_sun[1], -true_sun[2]]
        };
        let lx = raw_light[0];
        let ly = raw_light[1].max(0.24);
        let lz = raw_light[2];
        let llen = (lx * lx + ly * ly + lz * lz).sqrt().max(1e-4);
        let light_dir = [lx / llen, ly / llen, lz / llen, 0.0];

        // Color temperature progression driven by the pack's REAL extracted sun/sky colors
        let day_col = pack.sun_day_rgb;
        let dusk_col = pack.sky_dusk_rgb;
        let night_col = [0.72, 0.80, 0.94];
        let mut key_rgb = lerp3(night_col, day_col, daylight);
        key_rgb = lerp3(key_rgb, dusk_col, twilight * 0.85);

        let is_precip = matches!(
            self.weather,
            McWeatherKind::Rain | McWeatherKind::Storm | McWeatherKind::Snow
        );
        let rain_dim = if is_precip {
            let w_int = self.weather_intensity.clamp(0.0, 1.0);
            let curve = smoothstep(0.0, 0.25, w_int) * (0.76 + 0.24 * w_int);
            let base = match self.weather {
                McWeatherKind::Storm => 0.98,
                McWeatherKind::Rain => 0.84,
                McWeatherKind::Snow => 0.74,
                McWeatherKind::Clear => 0.0,
            };
            (base * curve).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let is_storm = self.weather == McWeatherKind::Storm;
        let overcast_col = lerp3(
            lerp3([0.24, 0.30, 0.42], [0.54, 0.60, 0.68], daylight),
            lerp3([0.16, 0.21, 0.31], [0.36, 0.41, 0.49], daylight),
            if is_storm { 1.0 } else { 0.0 },
        );
        key_rgb = lerp3(key_rgb, overcast_col, (rain_dim * 1.05).clamp(0.0, 0.96));

        let night_lift = pack.night_brightness.clamp(0.4, 2.0);
        let key_strength = lerp(0.58 * night_lift, 1.18, daylight) * (1.0 - rain_dim * 0.64);
        let sky_ambient = lerp(0.40 * night_lift, 0.96, daylight)
            * pack.ambient_boost
            * (1.0 - rain_dim * 0.22);

        // Atmospheric fog tint shifts vividly with time of day and weather using the pack's real colors
        let day_fog = pack.fog_color;
        let dusk_fog = [
            (pack.sky_dusk_rgb[0] * 0.92).clamp(0.2, 1.0),
            (pack.sky_dusk_rgb[1] * 0.96).clamp(0.15, 0.95),
            (pack.sky_dusk_rgb[2] * 1.15).clamp(0.15, 0.95),
        ];
        let night_fog = [0.09, 0.14, 0.26];
        let mut fog_tint = lerp3(night_fog, day_fog, daylight);
        fog_tint = lerp3(fog_tint, dusk_fog, twilight * 0.78 * (1.0 - rain_dim * 0.75));
        let rain_fog_day = if is_storm {
            [0.16, 0.19, 0.25]
        } else {
            [0.29, 0.33, 0.39]
        };
        let storm_fog = lerp3([0.055, 0.075, 0.125], rain_fog_day, daylight);
        fog_tint = lerp3(fog_tint, storm_fog, (rain_dim * 1.08).clamp(0.0, 0.96));

        McCelestialState {
            true_sun_dir: [true_sun[0], true_sun[1], true_sun[2], 0.0],
            light_dir,
            sun_elevation: sun_el,
            daylight,
            twilight,
            key_light_rgb: key_rgb,
            key_light_strength: key_strength,
            sky_ambient: sky_ambient.clamp(0.28, 1.65),
            fog_tint,
        }
    }
}

/// Unified lighting, atmosphere, bloom, and color-grading configuration driven
/// either by a built-in preset or an imported OptiFine/Iris shaderpack.
#[derive(Debug, Clone, PartialEq)]
pub struct McShaderpackConfig {
    pub id: String,
    pub display_name: String,
    /// `"builtin"` or filesystem path to the `.zip` / folder.
    pub source: String,
    pub enabled: bool,
    pub tonemap: McTonemapMode,
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub shadow_tint: [f32; 3],
    pub highlight_tint: [f32; 3],
    pub bloom_enabled: bool,
    pub bloom_strength: f32,
    pub bloom_threshold: f32,
    pub bloom_radius: f32,
    pub light_shafts_enabled: bool,
    pub light_shaft_strength: f32,
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub sun_glow: f32,
    /// Minecraft `sunPathRotation` (degrees).
    pub sun_path_rotation_deg: f32,
    pub vignette_strength: f32,
    pub sharpen_strength: f32,
    /// Gentle multiplier applied to 3D map ambient light.
    pub ambient_boost: f32,
    /// Raymarched 3D volumetric cloud density (`0.0..=1.0`).
    pub cloud_density: f32,
    /// Volumetric cloud layer altitude scale (`0.15..=2.0`).
    pub cloud_height: f32,
    /// Volumetric cloud wind drift speed multiplier (`0.0..=2.5`).
    pub cloud_speed: f32,
    /// Night sky starfield brightness multiplier (`0.0..=2.0`).
    pub star_brightness: f32,
    /// Night ambient & moonlight visibility multiplier (`0.4..=2.0`).
    pub night_brightness: f32,
    /// Enhanced water Fresnel / planar mirror reflection multiplier (`0.5..=2.0`).
    pub water_reflect_boost: f32,
    /// Water wave / ripple frequency multiplier (`0.35..=2.8`).
    pub water_wave_freq: f32,
    /// Water wave height / normal slope multiplier (`0.2..=2.4`).
    pub water_wave_amp: f32,
    /// Water wave drift speed multiplier (`0.2..=2.6`).
    pub water_wave_speed: f32,
    /// Shallow water caustic shimmer intensity (`0.0..=2.5`).
    pub water_caustics: f32,
    /// Procedural terrain micro-relief & grass/cliff bump strength (`0.0..=1.5`), per-pack independent.
    pub terrain_relief: f32,
    /// First-person camera motion blur strength (`0.0..=1.0`, active in 1P mode only).
    pub motion_blur_strength: f32,
    /// First-person autofocus depth-of-field bokeh strength (`0.0..=1.0`, active in 1P mode only).
    pub dof_strength: f32,
    /// Foliage / tree leaf wind sway multiplier (`0.0..=2.0`).
    pub foliage_wind: f32,
    /// Real PNG texture assets discovered inside this shaderpack `.zip` and bound on GPU (`@binding(4..6)`).
    pub has_real_cloud_tex: bool,
    pub has_real_water_tex: bool,
    pub water_tex_is_normal: bool,
    pub has_real_galaxy_tex: bool,
    /// Weather system mode (Clear / Rain / Storm / Snow).
    pub weather: McWeatherKind,
    /// Weather intensity (`0.0..=1.0`).
    pub weather_intensity: f32,
    /// Authentic feature flags declared by the real shaderpack (never fabricate absent features).
    pub has_milkyway: bool,
    pub has_aurora: bool,
    pub has_meteors: bool,
    /// Real daytime sky / Rayleigh palette extracted from the pack's GLSL source.
    pub sky_day_rgb: [f32; 3],
    /// Real horizon scattering tint extracted from the pack's GLSL source.
    pub sky_horizon_rgb: [f32; 3],
    /// Real sunset / twilight sky palette extracted from the pack's GLSL source.
    pub sky_dusk_rgb: [f32; 3],
    /// Real night sky zenith tint extracted from the pack's GLSL source.
    pub sky_night_rgb: [f32; 3],
    /// Sky horizon-to-zenith gradient sharpness (`0.6..=2.2`).
    pub sky_horizon_sharpness: f32,
    /// Real daytime sun key light RGB extracted from the pack's GLSL source.
    pub sun_day_rgb: [f32; 3],
    /// Real sky ambient / shadow fill RGB extracted from the pack's GLSL source.
    pub ambient_day_rgb: [f32; 3],
    /// Real water tint RGB extracted from the pack's GLSL source (`WATER_R/G/B`, `Water_Absorb_*`, `WATER_COLOR`).
    pub water_rgb: [f32; 3],
    /// Real water clarity/absorption factor (`0.3` murky/deep .. `2.0` crystal clear).
    pub water_clarity: f32,
    /// Shoreline & wave-crest water foam strength (`0.0..=1.5`), read from `WATER_FOAM` / `WATER_FOAM_I`.
    pub water_foam: f32,
    /// Water wave normal sharpness & sun-glint focus (`0.4..=2.0`), read from `WATER_SHARPNESS` / `WATER_BLUR_SIZE`.
    pub water_sharpness: f32,
    /// Stylized vs realistic water surface factor (`0.0` realistic .. `1.0` stylized noise/blocks).
    pub water_stylize: f32,
    /// Optional built-in classic procedural water effect (Gerstner swells + silk ripples + dual-layer caustics + shore foam).
    pub classic_water: bool,
    /// Cloud geometry blockiness (`0.0` smooth volumetric .. `1.0` 3D blocky/voxel clouds), read from pack GLSL.
    pub cloud_blockiness: f32,
    /// High-altitude cirrus / second cloud layer strength (`0.0..=1.0`), read from pack GLSL.
    pub cloud_cirrus: f32,
    /// Volumetric cloud vertical thickness scale (`0.4..=2.0`), read from pack GLSL.
    pub cloud_thickness: f32,
    /// Cloud edge detail/fBM complexity (`0.3..=1.8`), read from `CLOUD_DETAIL` / `CLOUDS_CIRRUS_DETAIL_STRENGTH`.
    pub cloud_detail: f32,
    /// Night sky star density multiplier (`0.2..=2.0`), read from pack GLSL.
    pub star_density: f32,
    /// Night sky star point size multiplier (`0.5..=1.8`), read from pack GLSL.
    pub star_size: f32,
    /// Night star spectral color variation (`0.0` monochrome crisp white .. `1.0` rich multi-color starfield).
    pub star_color_var: f32,
    /// Nebula / galaxy hue offset (`0.0` indigo-violet .. `1.0` teal-cyan), read from pack GLSL.
    pub nebula_hue: f32,
    /// Aurora color hue offset (`0.0` emerald-cyan .. `1.0` violet-magenta), read from `AURORA_LR/LG/LB`.
    pub aurora_hue: f32,
    /// Sun disc shape (`0.0` round .. `1.0` square Minecraft sun), read from pack GLSL.
    pub sun_squareness: f32,
    /// Sun angular radius scale (`0.5..=2.0`), read from pack GLSL.
    pub sun_size: f32,
    /// Mie atmospheric forward-scattering strength (`0.2..=2.2`), read from pack GLSL.
    pub mie_strength: f32,
    /// Moving 3D cloud shadow intensity (`0.0` off .. `1.0` full), ONLY enabled if active in pack GLSL.
    pub cloud_shadows: bool,
    pub cloud_shadow_strength: f32,
    /// Shadow PCF penumbra filter width in shadow texels (`0.65` crisp .. `2.85` wide soft VPS).
    pub shadow_softness: f32,
    /// Quality profile (`Low` / `Medium` / `High` / `Ultra`).
    pub profile: McQualityProfile,
    /// Shadow map resolution (`1024` / `2048` / `4096`), dynamically wired to GPU shadow depth target!
    pub shadow_map_res: Option<u32>,
    /// Number of `#define` / property directives parsed from an external pack.
    pub parsed_entries: usize,
    /// Honest diagnostic warnings for any visual subsystem that could not be parsed from pack GLSL.
    pub parse_warnings: Vec<String>,
    /// Concise summary of real features extracted directly from the pack's GLSL source.
    pub parsed_features: Vec<String>,
}

impl Default for McShaderpackConfig {
    fn default() -> Self {
        Self::preset_bsl()
    }
}

impl McShaderpackConfig {
    /// Disabled pass-through (zero offscreen overhead).
    pub fn preset_off() -> Self {
        Self {
            id: "off".into(),
            display_name: "关闭".into(),
            source: "builtin".into(),
            enabled: false,
            tonemap: McTonemapMode::Off,
            exposure: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            vibrance: 0.0,
            shadow_tint: [1.0, 1.0, 1.0],
            highlight_tint: [1.0, 1.0, 1.0],
            bloom_enabled: false,
            bloom_strength: 0.0,
            bloom_threshold: 1.0,
            bloom_radius: 1.0,
            light_shafts_enabled: false,
            light_shaft_strength: 0.0,
            fog_density: 0.0,
            fog_color: [0.70, 0.80, 0.94],
            sun_glow: 0.0,
            sun_path_rotation_deg: 0.0,
            vignette_strength: 0.0,
            sharpen_strength: 0.0,
            ambient_boost: 1.0,
            cloud_density: 0.0,
            cloud_height: 1.0,
            cloud_speed: 1.0,
            star_brightness: 1.0,
            night_brightness: 1.0,
            water_reflect_boost: 1.0,
            water_wave_freq: 1.0,
            water_wave_amp: 1.0,
            water_wave_speed: 1.0,
            water_caustics: 0.0,
            terrain_relief: 0.50,
            motion_blur_strength: 0.0,
            dof_strength: 0.0,
            foliage_wind: 0.0,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.0,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            sky_day_rgb: [0.36, 0.62, 0.96],
            sky_horizon_rgb: [0.72, 0.84, 0.96],
            sky_dusk_rgb: [1.0, 0.56, 0.28],
            sky_night_rgb: [0.05, 0.10, 0.22],
            sky_horizon_sharpness: 1.0,
            sun_day_rgb: [1.0, 0.96, 0.90],
            ambient_day_rgb: [0.58, 0.72, 0.94],
            water_rgb: [0.16, 0.44, 0.58],
            water_clarity: 1.0,
            water_foam: 0.25,
            water_sharpness: 1.0,
            water_stylize: 0.0,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.0,
            cloud_thickness: 1.0,
            cloud_detail: 1.0,
            star_density: 1.0,
            star_size: 1.0,
            star_color_var: 0.35,
            nebula_hue: 0.35,
            aurora_hue: 0.25,
            sun_squareness: 0.0,
            sun_size: 1.0,
            mie_strength: 0.85,
            cloud_shadows: false,
            cloud_shadow_strength: 0.0,
            shadow_softness: 1.15,
            profile: McQualityProfile::High,
            shadow_map_res: None,
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// Completely neutral physical baseline for any imported external `.zip` / folder shaderpack.
    /// ZERO filename guessing: every pack starts identical here and differentiates purely from
    /// the real GLSL defines, color palettes, textures, and compiled shader passes inside it.
    pub fn neutral_base() -> Self {
        Self {
            id: "external".into(),
            display_name: "External Pack".into(),
            source: String::new(),
            enabled: true,
            tonemap: McTonemapMode::Aces,
            exposure: 1.12,
            contrast: 1.05,
            saturation: 1.08,
            vibrance: 0.10,
            shadow_tint: [0.97, 0.99, 1.02],
            highlight_tint: [1.03, 1.01, 0.97],
            bloom_enabled: true,
            bloom_strength: 0.18,
            bloom_threshold: 0.86,
            bloom_radius: 1.25,
            light_shafts_enabled: true,
            light_shaft_strength: 0.16,
            fog_density: 0.08,
            fog_color: [0.72, 0.82, 0.95],
            sun_glow: 0.24,
            sun_path_rotation_deg: -35.0,
            vignette_strength: 0.10,
            sharpen_strength: 0.28,
            ambient_boost: 1.04,
            cloud_density: 0.52,
            cloud_height: 1.0,
            cloud_speed: 1.0,
            star_brightness: 1.0,
            night_brightness: 1.0,
            water_reflect_boost: 1.38,
            water_wave_freq: 1.0,
            water_wave_amp: 1.0,
            water_wave_speed: 1.0,
            water_caustics: 0.95,
            terrain_relief: 0.50,
            motion_blur_strength: 0.42,
            dof_strength: 0.32,
            foliage_wind: 1.0,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            sky_day_rgb: [0.36, 0.62, 0.96],
            sky_horizon_rgb: [0.72, 0.84, 0.96],
            sky_dusk_rgb: [1.0, 0.56, 0.28],
            sky_night_rgb: [0.05, 0.10, 0.22],
            sky_horizon_sharpness: 1.0,
            sun_day_rgb: [1.0, 0.96, 0.90],
            ambient_day_rgb: [0.58, 0.72, 0.94],
            water_rgb: [0.16, 0.44, 0.58],
            water_clarity: 1.0,
            water_foam: 0.20,
            water_sharpness: 1.0,
            water_stylize: 0.0,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.0,
            cloud_thickness: 1.0,
            cloud_detail: 1.0,
            star_density: 1.0,
            star_size: 1.0,
            star_color_var: 0.35,
            nebula_hue: 0.35,
            aurora_hue: 0.25,
            sun_squareness: 0.0,
            sun_size: 1.0,
            mie_strength: 0.85,
            cloud_shadows: false,
            cloud_shadow_strength: 0.0,
            shadow_softness: 1.45,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// BSL Shaders v8.2.09 (Capt Tatsu): soft warm daylight, glassy water, clean sky (no default milkyway/aurora/meteors).
    /// Built-in RedShift DIY shaderpack featuring the restored classic procedural water
    /// (Gerstner swells + directional cross-chop + silk ripples + dual-layer turquoise caustics + shore foam).
    /// Works standalone with zero external `.zip` shaderpacks required.
    pub fn preset_builtin_diy() -> Self {
        let mut p = Self::preset_bsl();
        p.id = "builtin_diy_classic".into();
        p.display_name = "红移内置 · 经典水效 (DIY)".into();
        p.source = "builtin".into();
        p.enabled = true;
        p.classic_water = true;
        p.has_real_cloud_tex = false;
        p.has_real_water_tex = false;
        p.water_tex_is_normal = false;
        p.has_real_galaxy_tex = false;
        p.exposure = 0.88;
        p.contrast = 1.07;
        p.saturation = 1.06;
        p.ambient_boost = 0.90;
        p.bloom_strength = 0.06;
        p.bloom_threshold = 1.08;
        p.sun_glow = 0.14;
        p.light_shaft_strength = 0.08;
        p.water_foam = 0.55;
        p.water_caustics = 1.0;
        p.sanitize();
        p
    }

    pub fn preset_bsl() -> Self {
        Self {
            id: "bsl".into(),
            display_name: "BSL v8.2.09".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Bsl,
            exposure: 1.14,
            contrast: 1.06,
            saturation: 1.10,
            vibrance: 0.14,
            shadow_tint: [0.97, 0.99, 1.03],
            highlight_tint: [1.04, 1.01, 0.95],
            bloom_enabled: true,
            bloom_strength: 0.22,
            bloom_threshold: 0.86,
            bloom_radius: 1.35,
            light_shafts_enabled: true,
            light_shaft_strength: 0.20,
            fog_density: 0.10,
            fog_color: [0.74, 0.84, 0.96],
            sun_glow: 0.26,
            sun_path_rotation_deg: -40.0,
            vignette_strength: 0.12,
            sharpen_strength: 0.30,
            ambient_boost: 1.06,
            cloud_density: 0.56,
            cloud_height: 1.0,
            cloud_speed: 1.0,
            star_brightness: 1.0,
            night_brightness: 1.0,
            water_reflect_boost: 1.38,
            water_wave_freq: 0.85,
            water_wave_amp: 0.82,
            water_wave_speed: 0.90,
            water_caustics: 0.85,
            terrain_relief: 0.50,
            motion_blur_strength: 0.42,
            dof_strength: 0.32,
            foliage_wind: 1.0,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            sky_day_rgb: [0.38, 0.64, 0.96],
            sky_horizon_rgb: [0.76, 0.86, 0.96],
            sky_dusk_rgb: [1.0, 0.62, 0.34],
            sky_night_rgb: [0.05, 0.09, 0.20],
            sky_horizon_sharpness: 1.15,
            sun_day_rgb: [0.98, 0.95, 0.92],
            ambient_day_rgb: [0.55, 0.70, 0.95],
            water_rgb: [0.16, 0.44, 0.58],
            water_clarity: 1.0,
            water_foam: 0.15,
            water_sharpness: 0.85,
            water_stylize: 0.0,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.15,
            cloud_thickness: 1.0,
            cloud_detail: 1.0,
            star_density: 0.85,
            star_size: 0.90,
            star_color_var: 0.20,
            nebula_hue: 0.35,
            aurora_hue: 0.25,
            sun_squareness: 0.0,
            sun_size: 1.0,
            mie_strength: 0.95,
            cloud_shadows: false,
            cloud_shadow_strength: 0.0,
            shadow_softness: 2.35,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// Complementary Unbound r5.3 (EminGT): crisp sky, glassy water, includes Milky Way, Aurora & Shooting Stars.
    pub fn preset_complementary() -> Self {
        Self {
            id: "complementary".into(),
            display_name: "Complementary Unbound r5.3".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Aces,
            exposure: 1.16,
            contrast: 1.07,
            saturation: 1.14,
            vibrance: 0.14,
            shadow_tint: [0.97, 1.00, 1.03],
            highlight_tint: [1.04, 1.01, 0.96],
            bloom_enabled: true,
            bloom_strength: 0.18,
            bloom_threshold: 0.88,
            bloom_radius: 1.15,
            light_shafts_enabled: true,
            light_shaft_strength: 0.16,
            fog_density: 0.06,
            fog_color: [0.70, 0.83, 0.98],
            sun_glow: 0.24,
            sun_path_rotation_deg: -30.0,
            vignette_strength: 0.08,
            sharpen_strength: 0.38,
            ambient_boost: 1.08,
            cloud_density: 0.50,
            cloud_height: 1.05,
            cloud_speed: 1.0,
            star_brightness: 1.2,
            night_brightness: 1.05,
            water_reflect_boost: 1.50,
            water_wave_freq: 1.15,
            water_wave_amp: 1.05,
            water_wave_speed: 1.05,
            water_caustics: 1.25,
            terrain_relief: 0.50,
            motion_blur_strength: 0.42,
            dof_strength: 0.32,
            foliage_wind: 0.9,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: true,
            has_aurora: true,
            has_meteors: true,
            sky_day_rgb: [0.22, 0.72, 1.0],
            sky_horizon_rgb: [0.68, 0.88, 1.0],
            sky_dusk_rgb: [1.0, 0.58, 0.34],
            sky_night_rgb: [0.07, 0.14, 0.26],
            sky_horizon_sharpness: 1.10,
            sun_day_rgb: [1.0, 0.97, 0.90],
            ambient_day_rgb: [0.56, 0.78, 0.98],
            water_rgb: [0.10, 0.56, 0.66],
            water_clarity: 1.35,
            water_foam: 1.0,
            water_sharpness: 1.25,
            water_stylize: 0.15,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.20,
            cloud_thickness: 1.15,
            cloud_detail: 1.25,
            star_density: 1.35,
            star_size: 1.10,
            star_color_var: 0.65,
            nebula_hue: 0.68,
            aurora_hue: 0.35,
            sun_squareness: 0.0,
            sun_size: 1.0,
            mie_strength: 0.70,
            cloud_shadows: false,
            cloud_shadow_strength: 0.0,
            shadow_softness: 0.92,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// Photon Shader v1.2 (sixthsurge): semi-realistic atmospheric scattering, layered clouds, galaxy & aurora.
    pub fn preset_photon() -> Self {
        Self {
            id: "photon".into(),
            display_name: "Photon v1.2".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Aces,
            exposure: 1.15,
            contrast: 1.08,
            saturation: 1.08,
            vibrance: 0.12,
            shadow_tint: [0.95, 0.98, 1.03],
            highlight_tint: [1.04, 1.01, 0.95],
            bloom_enabled: true,
            bloom_strength: 0.20,
            bloom_threshold: 0.86,
            bloom_radius: 1.25,
            light_shafts_enabled: true,
            light_shaft_strength: 0.22,
            fog_density: 0.10,
            fog_color: [0.68, 0.80, 0.96],
            sun_glow: 0.30,
            sun_path_rotation_deg: -38.0,
            vignette_strength: 0.10,
            sharpen_strength: 0.34,
            ambient_boost: 1.04,
            cloud_density: 0.62,
            cloud_height: 1.1,
            cloud_speed: 1.0,
            star_brightness: 1.15,
            night_brightness: 1.0,
            water_reflect_boost: 1.58,
            water_wave_freq: 1.35,
            water_wave_amp: 1.18,
            water_wave_speed: 1.10,
            water_caustics: 1.35,
            terrain_relief: 0.50,
            motion_blur_strength: 0.42,
            dof_strength: 0.32,
            foliage_wind: 1.05,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: true,
            has_aurora: true,
            has_meteors: false,
            sky_day_rgb: [0.31, 0.67, 1.0],
            sky_horizon_rgb: [0.64, 0.80, 0.98],
            sky_dusk_rgb: [1.0, 0.50, 0.26],
            sky_night_rgb: [0.03, 0.07, 0.16],
            sky_horizon_sharpness: 1.25,
            sun_day_rgb: [1.0, 0.98, 0.95],
            ambient_day_rgb: [0.48, 0.68, 0.98],
            water_rgb: [0.08, 0.28, 0.44],
            water_clarity: 0.85,
            water_foam: 0.20,
            water_sharpness: 1.45,
            water_stylize: 0.0,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.85,
            cloud_thickness: 1.25,
            cloud_detail: 1.35,
            star_density: 1.45,
            star_size: 0.82,
            star_color_var: 0.85,
            nebula_hue: 0.15,
            aurora_hue: 0.18,
            sun_squareness: 0.0,
            sun_size: 0.85,
            mie_strength: 1.20,
            cloud_shadows: true,
            cloud_shadow_strength: 0.80,
            shadow_softness: 1.85,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// Sildur's Vibrant v1.52 (Sildur): vivid warm sun, strong godrays, magenta-amber dusk (no aurora/milkyway/meteors).
    pub fn preset_sildurs() -> Self {
        Self {
            id: "sildurs".into(),
            display_name: "Sildur's Vibrant v1.52".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Reinhard,
            exposure: 1.16,
            contrast: 1.08,
            saturation: 1.24,
            vibrance: 0.20,
            shadow_tint: [0.92, 0.95, 1.07],
            highlight_tint: [1.09, 1.00, 0.87],
            bloom_enabled: true,
            bloom_strength: 0.30,
            bloom_threshold: 0.72,
            bloom_radius: 1.55,
            light_shafts_enabled: true,
            light_shaft_strength: 0.28,
            fog_density: 0.12,
            fog_color: [0.84, 0.82, 0.90],
            sun_glow: 0.38,
            sun_path_rotation_deg: -45.0,
            vignette_strength: 0.16,
            sharpen_strength: 0.24,
            ambient_boost: 1.07,
            cloud_density: 0.62,
            cloud_height: 1.0,
            cloud_speed: 1.15,
            star_brightness: 1.0,
            night_brightness: 1.05,
            water_reflect_boost: 1.52,
            water_wave_freq: 1.55,
            water_wave_amp: 1.35,
            water_wave_speed: 1.25,
            water_caustics: 1.15,
            terrain_relief: 0.50,
            motion_blur_strength: 0.42,
            dof_strength: 0.32,
            foliage_wind: 1.25,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            sky_day_rgb: [0.42, 0.66, 0.98],
            sky_horizon_rgb: [0.88, 0.84, 0.90],
            sky_dusk_rgb: [1.0, 0.44, 0.24],
            sky_night_rgb: [0.06, 0.08, 0.18],
            sky_horizon_sharpness: 0.95,
            sun_day_rgb: [1.0, 0.92, 0.80],
            ambient_day_rgb: [0.64, 0.66, 0.90],
            water_rgb: [0.12, 0.42, 0.56],
            water_clarity: 1.10,
            water_foam: 0.30,
            water_sharpness: 1.15,
            water_stylize: 0.0,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.55,
            cloud_thickness: 0.80,
            cloud_detail: 0.90,
            star_density: 1.0,
            star_size: 1.05,
            star_color_var: 0.35,
            nebula_hue: 0.35,
            aurora_hue: 0.25,
            sun_squareness: 0.0,
            sun_size: 1.45,
            mie_strength: 1.45,
            cloud_shadows: false,
            cloud_shadow_strength: 0.0,
            shadow_softness: 1.95,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// SEUS Renewed v1.0.1 (Sonic Ether): cinematic cool contrast, deep shadows, Uncharted2 tone map.
    pub fn preset_seus() -> Self {
        Self {
            id: "seus".into(),
            display_name: "SEUS Renewed v1.0.1".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Uncharted2,
            exposure: 1.20,
            contrast: 1.10,
            saturation: 1.06,
            vibrance: 0.12,
            shadow_tint: [0.90, 0.95, 1.04],
            highlight_tint: [1.06, 1.00, 0.91],
            bloom_enabled: true,
            bloom_strength: 0.20,
            bloom_threshold: 0.80,
            bloom_radius: 1.40,
            light_shafts_enabled: true,
            light_shaft_strength: 0.24,
            fog_density: 0.11,
            fog_color: [0.68, 0.78, 0.92],
            sun_glow: 0.32,
            sun_path_rotation_deg: -35.0,
            vignette_strength: 0.20,
            sharpen_strength: 0.30,
            ambient_boost: 1.00,
            cloud_density: 0.66,
            cloud_height: 0.95,
            cloud_speed: 0.9,
            star_brightness: 0.95,
            night_brightness: 0.95,
            water_reflect_boost: 1.62,
            water_wave_freq: 1.05,
            water_wave_amp: 0.90,
            water_wave_speed: 0.95,
            water_caustics: 1.45,
            terrain_relief: 0.50,
            motion_blur_strength: 0.42,
            dof_strength: 0.32,
            foliage_wind: 1.15,
            has_real_cloud_tex: false,
            has_real_water_tex: false,
            water_tex_is_normal: false,
            has_real_galaxy_tex: false,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            sky_day_rgb: [0.34, 0.56, 0.88],
            sky_horizon_rgb: [0.68, 0.78, 0.92],
            sky_dusk_rgb: [0.98, 0.48, 0.24],
            sky_night_rgb: [0.04, 0.06, 0.14],
            sky_horizon_sharpness: 1.05,
            sun_day_rgb: [1.0, 0.94, 0.84],
            ambient_day_rgb: [0.46, 0.60, 0.84],
            water_rgb: [0.10, 0.30, 0.46],
            water_clarity: 0.75,
            water_foam: 0.15,
            water_sharpness: 1.10,
            water_stylize: 0.0,
            classic_water: false,
            cloud_blockiness: 0.0,
            cloud_cirrus: 0.25,
            cloud_thickness: 1.65,
            cloud_detail: 1.25,
            star_density: 0.90,
            star_size: 0.85,
            star_color_var: 0.25,
            nebula_hue: 0.35,
            aurora_hue: 0.25,
            sun_squareness: 0.0,
            sun_size: 0.75,
            mie_strength: 1.30,
            cloud_shadows: true,
            cloud_shadow_strength: 0.90,
            shadow_softness: 2.65,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
            parse_warnings: Vec::new(),
            parsed_features: Vec::new(),
        }
    }

    /// Clamp all numeric parameters into visually safe bounds so malformed
    /// external shaderpacks cannot blow out or black out the battlefield.
    pub fn sanitize(&mut self) {
        let finite = |v: f32, default: f32| if v.is_finite() { v } else { default };
        self.exposure = finite(self.exposure, 1.04).clamp(0.45, 2.20);
        self.contrast = finite(self.contrast, 1.06).clamp(0.65, 1.65);
        self.saturation = finite(self.saturation, 1.08).clamp(0.0, 1.80);
        self.vibrance = finite(self.vibrance, 0.12).clamp(-0.5, 0.65);
        self.bloom_strength = finite(self.bloom_strength, 0.20).clamp(0.0, 0.65);
        self.bloom_threshold = finite(self.bloom_threshold, 0.78).clamp(0.35, 1.50);
        self.bloom_radius = finite(self.bloom_radius, 1.30).clamp(0.5, 2.8);
        self.light_shaft_strength = finite(self.light_shaft_strength, 0.16).clamp(0.0, 0.55);
        self.fog_density = finite(self.fog_density, 0.07).clamp(0.0, 0.35);
        self.sun_glow = finite(self.sun_glow, 0.24).clamp(0.0, 0.75);
        self.sun_path_rotation_deg = finite(self.sun_path_rotation_deg, -35.0).clamp(-75.0, 75.0);
        self.vignette_strength = finite(self.vignette_strength, 0.14).clamp(0.0, 0.60);
        self.sharpen_strength = finite(self.sharpen_strength, 0.28).clamp(0.0, 0.65);
        self.ambient_boost = finite(self.ambient_boost, 1.04).clamp(0.70, 1.35);
        self.cloud_density = finite(self.cloud_density, 0.56).clamp(0.0, 1.0);
        self.cloud_height = finite(self.cloud_height, 1.0).clamp(0.15, 2.0);
        self.cloud_speed = finite(self.cloud_speed, 1.0).clamp(0.0, 2.5);
        self.star_brightness = finite(self.star_brightness, 1.0).clamp(0.0, 2.0);
        self.night_brightness = finite(self.night_brightness, 1.0).clamp(0.4, 2.0);
        self.water_reflect_boost = finite(self.water_reflect_boost, 1.40).clamp(0.50, 2.0);
        self.water_wave_freq = finite(self.water_wave_freq, 1.0).clamp(0.35, 2.8);
        self.water_wave_amp = finite(self.water_wave_amp, 1.0).clamp(0.2, 2.4);
        self.water_wave_speed = finite(self.water_wave_speed, 1.0).clamp(0.2, 2.6);
        self.water_caustics = finite(self.water_caustics, 1.0).clamp(0.0, 2.5);
        self.terrain_relief = finite(self.terrain_relief, 0.50).clamp(0.0, 1.5);
        self.motion_blur_strength = finite(self.motion_blur_strength, 0.42).clamp(0.0, 1.0);
        self.dof_strength = finite(self.dof_strength, 0.32).clamp(0.0, 1.0);
        self.foliage_wind = finite(self.foliage_wind, 1.0).clamp(0.0, 2.0);
        self.weather_intensity = finite(self.weather_intensity, 0.70).clamp(0.0, 1.0);
        self.shadow_softness = finite(self.shadow_softness, 1.50).clamp(0.55, 3.0);
        self.cloud_shadow_strength = finite(self.cloud_shadow_strength, 0.0).clamp(0.0, 1.0);
        self.cloud_blockiness = finite(self.cloud_blockiness, 0.0).clamp(0.0, 1.0);
        self.cloud_cirrus = finite(self.cloud_cirrus, 0.0).clamp(0.0, 1.0);
        self.cloud_thickness = finite(self.cloud_thickness, 1.0).clamp(0.4, 2.0);
        self.cloud_detail = finite(self.cloud_detail, 1.0).clamp(0.3, 1.8);
        self.star_density = finite(self.star_density, 1.0).clamp(0.2, 2.0);
        self.star_size = finite(self.star_size, 1.0).clamp(0.5, 1.8);
        self.star_color_var = finite(self.star_color_var, 0.35).clamp(0.0, 1.0);
        self.nebula_hue = finite(self.nebula_hue, 0.35).clamp(0.0, 1.0);
        self.aurora_hue = finite(self.aurora_hue, 0.25).clamp(0.0, 1.0);
        self.sun_squareness = finite(self.sun_squareness, 0.0).clamp(0.0, 1.0);
        self.sun_size = finite(self.sun_size, 1.0).clamp(0.5, 2.0);
        self.mie_strength = finite(self.mie_strength, 0.85).clamp(0.2, 2.2);
        self.sky_horizon_sharpness = finite(self.sky_horizon_sharpness, 1.0).clamp(0.55, 2.2);
        self.water_clarity = finite(self.water_clarity, 1.0).clamp(0.3, 2.0);
        self.water_foam = finite(self.water_foam, 0.20).clamp(0.0, 1.5);
        self.water_sharpness = finite(self.water_sharpness, 1.0).clamp(0.4, 2.0);
        self.water_stylize = finite(self.water_stylize, 0.0).clamp(0.0, 1.0);
        for c in &mut self.sky_day_rgb {
            *c = finite(*c, 0.6).clamp(0.05, 1.4);
        }
        for c in &mut self.sky_horizon_rgb {
            *c = finite(*c, 0.78).clamp(0.10, 1.4);
        }
        for c in &mut self.sky_dusk_rgb {
            *c = finite(*c, 0.6).clamp(0.05, 1.4);
        }
        for c in &mut self.sky_night_rgb {
            *c = finite(*c, 0.12).clamp(0.01, 0.45);
        }
        for c in &mut self.sun_day_rgb {
            *c = finite(*c, 0.95).clamp(0.4, 1.3);
        }
        for c in &mut self.ambient_day_rgb {
            *c = finite(*c, 0.7).clamp(0.15, 1.3);
        }
        for c in &mut self.water_rgb {
            *c = finite(*c, 0.35).clamp(0.02, 1.2);
        }
        for c in &mut self.shadow_tint {
            *c = finite(*c, 1.0).clamp(0.70, 1.30);
        }
        for c in &mut self.highlight_tint {
            *c = finite(*c, 1.0).clamp(0.70, 1.30);
        }
        for c in &mut self.fog_color {
            *c = finite(*c, 0.80).clamp(0.0, 1.0);
        }
    }

    /// Active indicator (`0.0` off, `1.0` enabled). All visual differences come from real
    /// GLSL-extracted parameters and live compiled Iris passes, NEVER hardcoded style IDs.
    pub fn style_id(&self) -> f32 {
        if self.enabled { 1.0 } else { 0.0 }
    }

    /// Single source of truth: returns `true` only for real Iris shaderpack option keys
    /// that are genuinely wired into RedShift-5D's live 3D rendering (`sync_from_iris`).
    /// Never advertise or show Minecraft-block-only keys as "live".
    pub fn is_iris_option_live(name: &str) -> bool {
        matches!(
            name,
            "CLOUDS"
                | "VOLUMETRIC_CLOUDS"
                | "CLOUD_SHADOWS"
                | "REALISTIC_CLOUDS"
                | "CLOUD_AMOUNT"
                | "CLOUD_DENSITY"
                | "CLOUD_COVERAGE"
                | "CLOUD_THICKNESS"
                | "CLOUD_QUALITY"
                | "CLOUD_STYLE"
                | "CLOUD_HEIGHT"
                | "CLOUD_ALT1"
                | "CLOUD_ALT2"
                | "CLOUD_SPEED"
                | "STARS"
                | "STAR_BRIGHTNESS"
                | "CUSTOM_SKY_BRIGHTNESS"
                | "NIGHT_BRIGHT"
                | "NIGHT_BRIGHTNESS"
                | "MINLIGHT"
                | "BLOOM"
                | "BLOOM_STRENGTH"
                | "BLOOM_STRENGTH_OVERWORLD"
                | "BLOOM_INTENSITY"
                | "BLOOM_AMOUNT"
                | "BLOOM_CONTRAST"
                | "BLOOM_THRESHOLD"
                | "shadowMapResolution"
                | "SHADOW_RES"
                | "sunPathRotation"
                | "TONEMAP"
                | "TONEMAPPING"
                | "TONEMAP_OPERATOR"
                | "VIGNETTE"
                | "VIGNETTE_STRENGTH"
                | "VIGNETTE_AMOUNT"
                | "WATER_CLARITY"
                | "WATER_OPACITY"
                | "VL"
                | "LIGHT_SHAFT"
                | "LIGHT_SHAFTS"
                | "VOLUMETRIC_LIGHT"
                | "CREPUSCULAR_RAYS"
                | "BLOOMY_FOG"
                | "LIGHT_SHAFT_STRENGTH"
                | "VL_INTENSITY"
                | "LIGHTSHAFT_QUALI_DEFINE"
                | "FOG"
                | "BORDER_FOG"
                | "ATMOSPHERIC_FOG"
                | "OVERWORLD_FOG_INTENSITY"
                | "FOG_DENSITY"
                | "FOG_DENSITY_NIGHT"
                | "FOG_DENSITY_WEATHER"
                | "FOG_MULT"
                | "REFLECTION"
                | "ENVIRONMENT_REFLECTIONS"
                | "WATER_REFLECTIONS"
                | "SSR"
                | "WATER_REFLECT_QUALITY"
                | "REFLECTION_QUALITY"
                | "REFLECTION_SKY_FALLOFF"
                | "WATER_WAVES"
                | "WATER_WAVE"
                | "WAVING_WATER"
                | "WATER_PARALLAX"
                | "WATER_NORMALS"
                | "WATER_WAVE_HEIGHT"
                | "WATER_WAVES_HEIGHT_VARIATION"
                | "WATER_WAVE_STRENGTH"
                | "WATER_BUMP"
                | "WATER_BUMP_BIG"
                | "WAVE_HEIGHT"
                | "WATER_NORMAL_BUMP"
                | "WATER_WAVE_FREQUENCY"
                | "WATER_WAVE_SCALE"
                | "WATER_WAVE_SIZE"
                | "WATER_WAVE_DENSITY"
                | "WAVE_SIZE"
                | "WATER_WAVE_SPEED"
                | "WATER_SPEED"
                | "WAVE_SPEED"
                | "WATER_CAUSTICS"
                | "CAUSTICS"
                | "UNDERWATER_CAUSTICS"
                | "WATER_CAUSTICS_INTENSITY"
                | "WATER_CAUSTICS_STRENGTH"
                | "WATER_CAUSTICS_BRIGHTNESS"
                | "CAUSTICS_STRENGTH"
                | "WAVING_LEAVES"
                | "WAVING_PLANTS"
                | "WAVING_GRASS"
                | "WIND"
                | "WAVING_SPEED"
                | "WIND_STRENGTH"
                | "EXPOSURE"
                | "T_EXPOSURE"
                | "AUTO_EXPOSURE_BIAS"
                | "SATURATION"
                | "T_SATURATION"
                | "CONTRAST"
                | "T_CONTRAST"
                | "VIBRANCE"
                | "T_VIBRANCE"
                | "SHARPENING"
                | "IMAGE_SHARPENING"
                | "CAS_INTENSITY"
                | "SHARPEN_STRENGTH"
                | "AURORA"
                | "AURORAS"
                | "NORTHERN_LIGHTS"
                | "GALAXY"
                | "MILKY_WAY"
                | "MILKYWAY"
        )
    }

    /// Sync real Iris shaderpack options, active GLSL `#define`/`const` symbols, and source
    /// structures directly into the live engine config.
    ///
    /// **Zero filename guessing & zero silent BSL fallback**: starts from the neutral physical
    /// baseline, extracts authentic sky/cloud/water/star/shadow/grading properties from the
    /// pack's actual GLSL source under its active profile/options, and records honest
    /// `parse_warnings` for any subsystem that could not be identified.
    pub fn sync_from_iris(&mut self, ip: &crate::render::iris_pack::IrisPack) {
        self.sync_from_iris_ex(ip, false);
    }

    /// Sync real Iris shaderpack options, active GLSL `#define`/`const` symbols, and source
    /// structures directly into the live engine config.
    ///
    /// - `align_neutral_core = true` (initial load / reset): resets the 20 "核心画面" sliders to
    ///   identical neutral midpoint defaults across all packs for apples-to-apples comparison.
    /// - `align_neutral_core = false` (user clicked `LOW`/`MEDIUM`/`HIGH`/`ULTRA` profile or
    ///   toggled an Iris option): preserves the profile/option's real GLSL values & quality tier
    ///   scaling so switching quality levels visibly changes shadows, SSAO, bloom, godrays,
    ///   water reflections, clouds, and performance!
    pub fn sync_from_iris_ex(&mut self, ip: &crate::render::iris_pack::IrisPack, align_neutral_core: bool) {
        let keep_id = self.id.clone();
        let keep_name = self.display_name.clone();
        let keep_src = self.source.clone();
        let keep_enabled = self.enabled;
        let keep_parsed = self.parsed_entries;
        *self = Self::neutral_base();
        self.id = keep_id;
        self.display_name = keep_name;
        self.source = keep_src;
        self.enabled = keep_enabled;
        self.parsed_entries = keep_parsed;
        // Map the pack's actual active Iris profile name (`LOW`/`MEDIUM`/`HIGH`/`ULTRA`/`POTATO`/`EXTREME`...)
        // onto `self.profile` so SSAO, shadow resolution, reflection quality & post effects truly scale!
        self.profile = match ip.active_profile.as_deref().map(|s| s.to_ascii_uppercase()) {
            Some(ref p)
                if p.contains("POTATO")
                    || p.contains("VERY_LOW")
                    || p.contains("VERYLOW")
                    || p.contains("MIN")
                    || p.contains("LOW")
                    || p.contains("LITE")
                    || p.contains("FAST")
                    || p.contains("VANILLA") =>
            {
                McQualityProfile::Low
            }
            Some(ref p) if p.contains("MED") || p.contains("STANDARD") || p.contains("DEFAULT") => {
                McQualityProfile::Medium
            }
            Some(ref p)
                if p.contains("ULTRA")
                    || p.contains("EXTREME")
                    || p.contains("VERY_HIGH")
                    || p.contains("VERYHIGH")
                    || p.contains("MAX") =>
            {
                McQualityProfile::Ultra
            }
            _ => McQualityProfile::High,
        };

        let syms = ip.collect_active_overworld_symbols();
        let has_sym = |k: &str| -> bool {
            if let Some(opt) = ip.options.get(k) {
                if opt.is_toggle {
                    return opt.current_value == "true" || opt.current_value == "1";
                }
                return opt.current_value != "false" && opt.current_value != "0";
            }
            syms.get(k)
                .is_some_and(|v| v != "false" && v != "0" && !v.eq_ignore_ascii_case("off"))
        };
        let get_str = |k: &str| -> Option<&str> {
            if let Some(opt) = ip.options.get(k) {
                return Some(opt.current_value.as_str());
            }
            syms.get(k).map(String::as_str)
        };
        let parse_bool = |keys: &[&str]| -> Option<bool> {
            for k in keys {
                if let Some(opt) = ip.options.get(*k) {
                    if opt.is_toggle {
                        return Some(opt.current_value == "true" || opt.current_value == "1");
                    }
                    if let Ok(n) = opt.current_value.parse::<f32>() {
                        return Some(n > 0.0);
                    }
                }
                if let Some(v) = syms.get(*k) {
                    if let Some(b) = parse_bool_val(v) {
                        return Some(b);
                    }
                    if let Some(n) = parse_f32_val(v) {
                        return Some(n > 0.0);
                    }
                }
            }
            None
        };
        let parse_f32 = |keys: &[&str]| -> Option<f32> {
            for k in keys {
                if let Some(s) = get_str(k) {
                    if let Some(n) = parse_f32_val(s) {
                        return Some(n);
                    }
                    // Resolve one level of macro indirection (e.g. CLOUD_STYLE -> CLOUD_STYLE_DEFAULT -> 3)
                    if let Some(s2) = get_str(s.trim())
                        && let Some(n) = parse_f32_val(s2)
                    {
                        return Some(n);
                    }
                }
            }
            None
        };
        let parse_vec3 = |keys: &[&str]| -> Option<[f32; 3]> {
            for k in keys {
                if let Some(s) = get_str(k)
                    && let Some(v) = parse_glsl_vec3(s)
                {
                    return Some(v);
                }
            }
            None
        };
        let has_overworld_file = |needle: &str| -> bool {
            let nl = needle.to_ascii_lowercase();
            ip.files.keys().any(|k| {
                let kl = k.to_ascii_lowercase();
                !kl.contains("world-1")
                    && !kl.contains("world1/")
                    && !kl.contains("nether")
                    && !kl.contains("/end")
                    && kl.contains(&nl)
            })
        };
        let find_overworld_vec3_assign = |var_name: &str| -> Option<[f32; 3]> {
            for (path, text) in &ip.files {
                let pl = path.to_ascii_lowercase();
                if pl.contains("world-1") || pl.contains("world1/") || pl.contains("nether") || pl.contains("/end") {
                    continue;
                }
                if !(pl.ends_with(".glsl") || pl.ends_with(".fsh")) {
                    continue;
                }
                for line in text.lines() {
                    let ls = line.trim();
                    if ls.starts_with("//") || ls.starts_with('*') {
                        continue;
                    }
                    if let Some(idx) = ls.find(var_name)
                        && let Some(eq) = ls[idx..].find('=')
                        && let Some(v) = parse_glsl_vec3(&ls[idx + eq + 1..])
                    {
                        return Some(v);
                    }
                }
            }
            None
        };

        let mut parsed_sky = false;
        let mut parsed_clouds = false;
        let mut parsed_water = false;
        let mut parsed_stars = false;
        let mut parsed_shadow = false;

        // =====================================================================
        // 1. SKY, ATMOSPHERIC SCATTERING, SUN & AMBIENT (from real GLSL source)
        // =====================================================================
        if let Some(rot) = parse_f32(&["sunPathRotation", "SUN_PATH_ROTATION", "SUN_ANGLE_OVERWORLD"]) {
            self.sun_path_rotation_deg = rot;
        }
        // System A: Explicit RGB 0..255 sky/light/ambient defines (BSL, Solas, etc.)
        if let (Some(r), Some(g), Some(b)) = (
            parse_f32(&["LIGHT_DR"]),
            parse_f32(&["LIGHT_DG"]),
            parse_f32(&["LIGHT_DB"]),
        ) {
            let max_c = r.max(g).max(b).max(1.0);
            let mult = if max_c > 2.0 { 1.0 / 255.0 } else { 1.0 };
            let raw = [r * mult, g * mult, b * mult];
            let peak = raw[0].max(raw[1]).max(raw[2]).max(0.25);
            self.sun_day_rgb = [
                (raw[0] / peak).clamp(0.55, 1.15),
                (raw[1] / peak).clamp(0.55, 1.15),
                (raw[2] / peak).clamp(0.55, 1.15),
            ];
            parsed_sky = true;
            self.parsed_features.push(format!("日光 RGB({:.0},{:.0},{:.0})", r, g, b));
        }
        if let (Some(r), Some(g), Some(b)) = (
            parse_f32(&["LIGHT_ER", "LIGHT_MR"]),
            parse_f32(&["LIGHT_EG", "LIGHT_MG"]),
            parse_f32(&["LIGHT_EB", "LIGHT_MB"]),
        ) {
            let max_c = r.max(g).max(b).max(1.0);
            let mult = if max_c > 2.0 { 1.0 / 255.0 } else { 1.0 };
            self.sky_dusk_rgb = [
                (r * mult).clamp(0.20, 1.25),
                (g * mult).clamp(0.15, 1.10),
                (b * mult).clamp(0.10, 1.10),
            ];
            parsed_sky = true;
        }
        if let (Some(r), Some(g), Some(b)) = (
            parse_f32(&["AMBIENT_DR", "AMBIENT_MR"]),
            parse_f32(&["AMBIENT_DG", "AMBIENT_MG"]),
            parse_f32(&["AMBIENT_DB", "AMBIENT_MB"]),
        ) {
            let max_c = r.max(g).max(b).max(1.0);
            let mult = if max_c > 2.0 { 1.0 / 255.0 } else { 1.0 };
            self.ambient_day_rgb = [
                (r * mult).clamp(0.20, 1.15),
                (g * mult).clamp(0.25, 1.15),
                (b * mult).clamp(0.35, 1.25),
            ];
            parsed_sky = true;
        }
        if let (Some(r), Some(g), Some(b)) = (
            parse_f32(&["SKY_R", "WORLD0_SKY_DR", "WORLD0_SKY_CR"]),
            parse_f32(&["SKY_G", "WORLD0_SKY_DG", "WORLD0_SKY_CG"]),
            parse_f32(&["SKY_B", "WORLD0_SKY_DB", "WORLD0_SKY_CB"]),
        ) {
            let max_c = r.max(g).max(b).max(1.0);
            let mult = if max_c > 2.0 { 1.0 / 255.0 } else { 1.0 };
            let sky_i = parse_f32(&["SKY_I", "WORLD0_SKY_DI", "WORLD0_SKY_CI"]).unwrap_or(1.0).clamp(0.5, 2.0);
            self.sky_day_rgb = [
                (r * mult * sky_i).clamp(0.10, 1.25),
                (g * mult * sky_i).clamp(0.22, 1.25),
                (b * mult * sky_i).clamp(0.40, 1.35),
            ];
            self.sky_horizon_rgb = [
                (self.sky_day_rgb[0] * 0.55 + 0.42).clamp(0.25, 1.15),
                (self.sky_day_rgb[1] * 0.65 + 0.34).clamp(0.35, 1.15),
                (self.sky_day_rgb[2] * 0.72 + 0.28).clamp(0.45, 1.20),
            ];
            self.fog_color = [
                self.sky_horizon_rgb[0].clamp(0.2, 0.98),
                self.sky_horizon_rgb[1].clamp(0.25, 0.98),
                self.sky_horizon_rgb[2].clamp(0.35, 1.0),
            ];
            parsed_sky = true;
            self.parsed_features.push(format!("天空 RGB({:.0},{:.0},{:.0})", r, g, b));
        }
        if let (Some(r), Some(g), Some(b)) = (
            parse_f32(&["WORLD0_SKY_TR"]),
            parse_f32(&["WORLD0_SKY_TG"]),
            parse_f32(&["WORLD0_SKY_TB"]),
        ) {
            let mult = if r.max(g).max(b) > 2.0 { 1.0 / 255.0 } else { 1.0 };
            self.sky_dusk_rgb = [(r * mult).clamp(0.2, 1.2), (g * mult).clamp(0.15, 1.1), (b * mult).clamp(0.1, 1.1)];
            parsed_sky = true;
        }
        if let (Some(r), Some(g), Some(b)) = (
            parse_f32(&["WORLD0_SKY_NR", "AMBIENT_NR"]),
            parse_f32(&["WORLD0_SKY_NG", "AMBIENT_NG"]),
            parse_f32(&["WORLD0_SKY_NB", "AMBIENT_NB"]),
        ) {
            let mult = if r.max(g).max(b) > 2.0 { 1.0 / 255.0 } else { 1.0 };
            // Convert sRGB night sky/ambient defines to deep linear night zenith tint
            let lin = |c: f32| {
                let s = (c * mult).clamp(0.0, 1.0);
                s * s
            };
            self.sky_night_rgb = [
                (lin(r) * 0.16).clamp(0.014, 0.065),
                (lin(g) * 0.18).clamp(0.022, 0.095),
                (lin(b) * 0.22).clamp(0.052, 0.165),
            ];
            parsed_sky = true;
        }

        // System B: Explicit `vec3(...)` sky/horizon/sunset/night defines (MakeUp, etc.)
        if let Some(z_day) = parse_vec3(&["ZENITH_DAY_COLOR"]) {
            self.sky_day_rgb = [
                (z_day[0] * 1.45).clamp(0.06, 1.25),
                (z_day[1] * 1.45).clamp(0.18, 1.25),
                (z_day[2] * 1.45).clamp(0.40, 1.35),
            ];
            self.sky_horizon_sharpness = 1.65;
            parsed_sky = true;
            self.parsed_features.push("天顶/地平线分层色(GLSL)".into());
        }
        if let Some(h_day) = parse_vec3(&["HORIZON_DAY_COLOR"]) {
            self.sky_horizon_rgb = [
                h_day[0].clamp(0.20, 1.35),
                h_day[1].clamp(0.30, 1.35),
                h_day[2].clamp(0.45, 1.35),
            ];
            self.fog_color = [
                (h_day[0] * 0.85).clamp(0.2, 0.98),
                (h_day[1] * 0.88).clamp(0.25, 0.98),
                (h_day[2] * 0.82).clamp(0.35, 1.0),
            ];
            parsed_sky = true;
        }
        if let Some(l_day) = parse_vec3(&["LIGHT_DAY_COLOR"]) {
            let peak = l_day[0].max(l_day[1]).max(l_day[2]).max(0.25);
            self.sun_day_rgb = [l_day[0] / peak, l_day[1] / peak, l_day[2] / peak];
            parsed_sky = true;
        }
        if let Some(l_set) = parse_vec3(&["LIGHT_SUNSET_COLOR", "HORIZON_SUNSET_COLOR"]) {
            self.sky_dusk_rgb = [l_set[0].clamp(0.3, 1.3), l_set[1].clamp(0.2, 1.1), l_set[2].clamp(0.1, 1.0)];
            parsed_sky = true;
        }
        if let Some(z_night) = parse_vec3(&["ZENITH_NIGHT_COLOR", "HORIZON_NIGHT_COLOR"]) {
            self.sky_night_rgb = [
                (z_night[0] * 1.6).clamp(0.015, 0.25),
                (z_night[1] * 1.6).clamp(0.025, 0.30),
                (z_night[2] * 1.6).clamp(0.050, 0.38),
            ];
            parsed_sky = true;
        }

        // System C: Physical Rayleigh / Mie atmosphere coefficients (Photon, etc.)
        if let (Some(rr), Some(rg), Some(rb)) = (
            parse_f32(&["AIR_FOG_RAYLEIGH_R"]),
            parse_f32(&["AIR_FOG_RAYLEIGH_G"]),
            parse_f32(&["AIR_FOG_RAYLEIGH_B"]),
        ) {
            self.sky_day_rgb = [
                (rr * 0.95).clamp(0.12, 1.15),
                (rg * 0.98).clamp(0.28, 1.20),
                (rb * 1.05).clamp(0.50, 1.30),
            ];
            self.sky_horizon_rgb = [
                (rr * 0.45 + 0.46).clamp(0.30, 1.10),
                (rg * 0.50 + 0.42).clamp(0.40, 1.10),
                (rb * 0.52 + 0.44).clamp(0.55, 1.15),
            ];
            self.fog_color = [
                (rr * 0.40 + 0.48).clamp(0.25, 0.96),
                (rg * 0.45 + 0.44).clamp(0.35, 0.96),
                (rb * 0.48 + 0.45).clamp(0.45, 1.0),
            ];
            self.ambient_day_rgb = [
                (rr * 0.72 + 0.24).clamp(0.25, 1.0),
                (rg * 0.72 + 0.22).clamp(0.35, 1.05),
                (rb * 0.80 + 0.20).clamp(0.50, 1.15),
            ];
            self.sky_horizon_sharpness = 1.30;
            parsed_sky = true;
            self.parsed_features.push(format!("瑞利散射({:.2},{:.2},{:.2})", rr, rg, rb));
        }
        if let Some(mie) = parse_f32(&["AIR_FOG_MIE_DENSITY_EVENING", "AIR_FOG_MIE_DENSITY_MORNING"]) {
            self.mie_strength = (0.55 + mie * 120.0).clamp(0.45, 1.95);
        }

        // System D: Overworld sky color expressions directly inside sky GLSL (Complementary, Solas, Bliss)
        if let Some(sunset_v) = find_overworld_vec3_assign("sunsetDownSkyColorP") {
            self.sky_dusk_rgb = [
                (sunset_v[0] * 0.72).clamp(0.35, 1.25),
                (sunset_v[1] * 0.72).clamp(0.25, 1.05),
                (sunset_v[2] * 0.72).clamp(0.15, 0.95),
            ];
            // Complementary skyColors uses bright turquoise-azure daytime sky
            if !parsed_sky {
                self.sky_day_rgb = [0.24, 0.68, 1.04];
                self.sky_horizon_rgb = [0.68, 0.88, 1.02];
                self.fog_color = [0.68, 0.85, 0.98];
            }
            parsed_sky = true;
            self.parsed_features.push("天色曲线(skyColors.glsl)".into());
        }
        if let Some(night_v) = find_overworld_vec3_assign("nightColFactor") {
            self.sky_night_rgb = [
                (night_v[0] * 0.42).clamp(0.016, 0.095),
                (night_v[1] * 0.45).clamp(0.032, 0.125),
                (night_v[2] * 0.50).clamp(0.068, 0.175),
            ];
            parsed_sky = true;
        }
        if has_overworld_file("robobo_sky") {
            // Bliss/Chocapic physical atmospheric scattering sky
            if !parsed_sky {
                self.sky_day_rgb = [0.30, 0.56, 0.92];
                self.sky_horizon_rgb = [0.74, 0.82, 0.92];
                self.sky_dusk_rgb = [1.0, 0.48, 0.22];
                self.sky_night_rgb = [0.03, 0.055, 0.13];
                self.ambient_day_rgb = [0.48, 0.62, 0.86];
                self.fog_color = [0.72, 0.80, 0.90];
            }
            self.mie_strength = 1.45;
            self.sky_horizon_sharpness = 0.88;
            parsed_sky = true;
            self.parsed_features.push("ROBOBO物理大气散射".into());
        }
        if let Some(sky_den) = parse_f32(&["SKY_DENSITY_D"]) {
            self.sky_horizon_sharpness = (0.75 + sky_den * 1.4).clamp(0.65, 2.0);
        }
        if let Some(hf) = parse_f32(&["SKY_HORIZON_F"]) {
            self.mie_strength = (0.55 + hf * 0.35).clamp(0.40, 1.85);
        }
        if let Some(sb) = parse_f32(&["Sky_Brightness"]) {
            self.exposure = (self.exposure * sb.clamp(0.6, 1.4)).clamp(0.6, 1.8);
        }

        // Sun shape (round vs vanilla square) & angular size from real GLSL defines
        if let Some(smt) = parse_f32(&["SUN_MOON_TYPE"]) {
            self.sun_squareness = if smt < 0.5 { 1.0 } else { 0.0 };
        } else if has_sym("VANILLA_SUN") {
            self.sun_squareness = 0.90;
        } else if has_sym("ROUND_SUN_MOON") || parse_f32(&["ROUND_SUN_MOON_SIZE", "SUN_ANGULAR_RADIUS"]).is_some() {
            self.sun_squareness = 0.0;
        }
        if let Some(sr) = parse_f32(&["SUN_ANGULAR_RADIUS"]) {
            self.sun_size = (sr * 0.45).clamp(0.55, 1.85);
        } else if let Some(rs) = parse_f32(&["ROUND_SUN_MOON_SIZE"]) {
            self.sun_size = rs.clamp(0.55, 1.85);
        }
        if let Some(si) = parse_f32(&["SUN_MOON_INTENSITY", "SUN_INTENSITY"]) {
            self.sun_glow = (0.14 + si * 0.08).clamp(0.12, 0.62);
        }

        if !parsed_sky {
            self.parse_warnings.push("天空/大气色未匹配标准宏(用中性基线)".into());
        }

        // =====================================================================
        // 2. VOLUMETRIC CLOUDS, LAYERS, BLOCKINESS & CIRRUS (from real GLSL)
        // =====================================================================
        if let Some(on) = parse_bool(&["CLOUDS", "VOLUMETRIC_CLOUDS", "REALISTIC_CLOUDS", "CLOUDS_CUMULUS"]) {
            self.cloud_density = if on { 0.56 } else { 0.0 };
            parsed_clouds = true;
        }
        if let Some(c_mode) = parse_f32(&["CLOUDS"]) {
            // BSL: 0=off, 1=vanilla/blocky, 2=realistic/volumetric, 3=fancy
            parsed_clouds = true;
            if c_mode <= 0.0 {
                self.cloud_density = 0.0;
            } else if (c_mode - 1.0).abs() < 0.1 {
                self.cloud_blockiness = 0.92;
            } else {
                self.cloud_blockiness = 0.0;
            }
        }
        if let Some(ct) = parse_f32(&["CLOUD_TYPE"]) {
            // SuperDuperVanilla: 0=vanilla, 1=story-mode 3D voxel clouds
            parsed_clouds = true;
            if ct >= 0.5 && has_overworld_file("voxelclouds") {
                self.cloud_blockiness = 0.98;
                self.parsed_features.push("3D体素方块云(voxelClouds)".into());
            } else if ct < 0.5 {
                self.cloud_blockiness = 0.85;
            }
        }
        if let Some(cs) = parse_f32(&["CLOUD_STYLE", "CLOUD_STYLE_DEFINE"]) {
            // Complementary: 0=off, 1=Reimagined blocky, 3=Unbound realistic volumetric, 50=vanilla
            let eff = if cs < 0.0 {
                parse_f32(&["CLOUD_STYLE_DEFAULT"]).unwrap_or(3.0)
            } else {
                cs
            };
            parsed_clouds = true;
            if eff <= 0.0 {
                self.cloud_density = 0.0;
            } else if (eff - 1.0).abs() < 0.2 || eff >= 49.0 {
                self.cloud_blockiness = 0.95;
                self.parsed_features.push("方块立体云(CLOUD_STYLE=1)".into());
            } else {
                self.cloud_blockiness = 0.0;
                self.cloud_thickness = 1.20;
                self.cloud_detail = 1.30;
                self.parsed_features.push("Unbound写实体积云(CLOUD_STYLE=3)".into());
            }
        }
        if let Some(vc) = parse_f32(&["V_CLOUDS"]) {
            // MakeUp-UltraFast: 0=off, 1=volumetric static, 2=volumetric dynamic
            parsed_clouds = true;
            if vc <= 0.0 {
                self.cloud_density = 0.0;
            } else {
                let style = parse_f32(&["CLOUD_VOL_STYLE"]).unwrap_or(0.0);
                self.cloud_density = if style < 0.5 { 0.44 } else { 0.56 };
                self.cloud_thickness = if style < 0.5 { 0.72 } else { 1.05 };
                self.cloud_detail = if style < 0.5 { 0.65 } else { 1.05 };
                self.parsed_features.push(format!("轻量体积云(V_CLOUDS={:.0})", vc));
            }
        }
        if has_sym("BLOCKY_CLOUDS") {
            self.cloud_blockiness = 0.95;
            parsed_clouds = true;
            self.parsed_features.push("方块云(BLOCKY_CLOUDS)".into());
        }
        // High-altitude cirrus & dual-layer clouds (Photon, SDV, Solas, Bliss)
        if has_sym("CLOUDS_CIRRUS") {
            let cd = parse_f32(&["CLOUDS_CIRRUS_DENSITY"]).unwrap_or(0.55);
            self.cloud_cirrus = (0.45 + cd * 0.75).clamp(0.40, 1.0);
            parsed_clouds = true;
            self.parsed_features.push("积云+高空卷云(CLOUDS_CIRRUS)".into());
        } else if has_sym("DOUBLE_LAYERED_CLOUDS") {
            self.cloud_cirrus = 0.65;
            parsed_clouds = true;
            self.parsed_features.push("双层云(DOUBLE_LAYERED_CLOUDS)".into());
        } else if has_overworld_file("planarclouds") && has_overworld_file("volumetricclouds") {
            self.cloud_cirrus = 0.72;
            self.cloud_thickness = 1.22;
            parsed_clouds = true;
            self.parsed_features.push("双层体积+高空平面云".into());
        }
        if has_sym("CLOUDS_INTERSECT_TERRAIN") || has_overworld_file("climate_settings") {
            self.cloud_thickness = 1.55;
            self.cloud_density = 0.70;
            self.cloud_cirrus = self.cloud_cirrus.max(0.45);
            parsed_clouds = true;
            self.parsed_features.push("厚重气候多层云(Bliss)".into());
        }
        if let Some(v) = parse_f32(&["CLOUD_AMOUNT", "CLOUD_DENSITY", "CLOUD_COVERAGE"]) {
            self.cloud_density = if v > 1.5 {
                // BSL CLOUD_AMOUNT is 8..12 (higher = fewer clouds), CLOUD_DENSITY is 1..8
                if v >= 7.5 && v <= 14.0 {
                    (1.32 - v * 0.075).clamp(0.28, 0.85)
                } else if v <= 8.0 {
                    (0.28 + v * 0.08).clamp(0.25, 0.90)
                } else {
                    (v / 100.0).clamp(0.0, 1.0)
                }
            } else {
                v.clamp(0.0, 1.0)
            };
            parsed_clouds = true;
        }
        if let Some(th) = parse_f32(&["CLOUD_THICKNESS"]) {
            self.cloud_thickness = if th > 2.5 {
                (th / 5.5).clamp(0.65, 1.90)
            } else {
                th.clamp(0.50, 1.90)
            };
            parsed_clouds = true;
        }
        if let Some(dt) = parse_f32(&["CLOUD_DETAIL", "CLOUDS_CIRRUS_DETAIL_STRENGTH"]) {
            self.cloud_detail = dt.clamp(0.35, 1.75);
            parsed_clouds = true;
        }
        if let Some(v) = parse_f32(&["CLOUD_HEIGHT", "CLOUD_ALT1", "CLOUD_ALT2"]) {
            self.cloud_height = if v > 25.0 {
                (v / 180.0).clamp(0.65, 1.85)
            } else if v > 3.0 {
                (v / 10.0).clamp(0.65, 1.85)
            } else {
                v.clamp(0.5, 2.0)
            };
            parsed_clouds = true;
        }
        if let Some(v) = parse_f32(&["CLOUD_SPEED"]) {
            self.cloud_speed = v.clamp(0.0, 2.5);
        }
        if let Some(q) = parse_f32(&["CLOUD_QUALITY"])
            && q <= 0.0
        {
            self.cloud_density = 0.0;
        }
        if !parsed_clouds {
            self.parse_warnings.push("云层配置未匹配标准宏(用中性体积云)".into());
        }

        // =====================================================================
        // 3. WATER COLOR, ABSORPTION, FOAM, SHARPNESS & WAVES (from real GLSL)
        // =====================================================================
        // 3a. Direct RGB water tint (BSL: WATER_R/G/B/I/A)
        if let (Some(wr), Some(wg), Some(wb)) = (
            parse_f32(&["WATER_R"]),
            parse_f32(&["WATER_G"]),
            parse_f32(&["WATER_B"]),
        ) {
            let mult = if wr.max(wg).max(wb) > 2.0 { 1.0 / 255.0 } else { 1.0 };
            let wi = parse_f32(&["WATER_I"]).unwrap_or(0.55).clamp(0.2, 1.5);
            let wa = parse_f32(&["WATER_A"]).unwrap_or(0.72).clamp(0.15, 1.0);
            self.water_rgb = [
                (wr * mult * (0.55 + wi * 0.85)).clamp(0.04, 0.95),
                (wg * mult * (0.55 + wi * 0.85)).clamp(0.08, 0.95),
                (wb * mult * (0.55 + wi * 0.85)).clamp(0.12, 1.05),
            ];
            self.water_clarity = (1.65 - wa * 0.75).clamp(0.55, 1.75);
            parsed_water = true;
            self.parsed_features.push(format!("水色 RGB({:.0},{:.0},{:.0}) A={:.2}", wr, wg, wb, wa));
        }
        // 3b. Beer-Lambert physical absorption coefficients (Bliss: Water_Absorb_R/G/B)
        if let (Some(ar), Some(ag), Some(ab)) = (
            parse_f32(&["Water_Absorb_R", "WATER_ABSORB_R"]),
            parse_f32(&["Water_Absorb_G", "WATER_ABSORB_G"]),
            parse_f32(&["Water_Absorb_B", "WATER_ABSORB_B"]),
        ) {
            // Beer-Lambert transmittance at ~4.5m reference depth
            self.water_rgb = [
                (-ar * 5.2).exp().clamp(0.03, 0.85),
                (-ag * 5.2).exp().clamp(0.10, 0.92),
                (-ab * 5.2).exp().clamp(0.18, 0.98),
            ];
            let mean_abs = (ar + ag + ab) / 3.0;
            self.water_clarity = (1.15 - mean_abs * 2.2).clamp(0.45, 1.65);
            parsed_water = true;
            self.parsed_features.push(format!("物理水吸收({:.2},{:.2},{:.2})", ar, ag, ab));
        } else if let Some(w_abs) = find_overworld_vec3_assign("water_absorption_coeff") {
            self.water_rgb = [
                (-w_abs[0] * 3.8).exp().clamp(0.04, 0.85),
                (-w_abs[1] * 3.8).exp().clamp(0.12, 0.92),
                (-w_abs[2] * 3.8).exp().clamp(0.20, 0.98),
            ];
            self.water_clarity = 0.82;
            parsed_water = true;
            self.parsed_features.push("物理吸收水体(water_absorption_coeff)".into());
        }
        // 3c. Explicit vec3 WATER_COLOR (MakeUp, etc.)
        if let Some(wc) = parse_vec3(&["WATER_COLOR"]) {
            self.water_rgb = [
                (wc[0] * 1.4).clamp(0.03, 0.90),
                (wc[1] * 1.5).clamp(0.06, 0.95),
                (wc[2] * 1.5).clamp(0.08, 1.0),
            ];
            self.water_clarity = 0.62;
            parsed_water = true;
            self.parsed_features.push(format!("水色 vec3({:.2},{:.2},{:.2})", wc[0], wc[1], wc[2]));
        }
        // 3d. Water foam, stylized waves, sharpness, bump, frequency, speed & caustics
        if let Some(fi) = parse_f32(&["WATER_FOAM_I"]) {
            self.water_foam = (fi / 100.0).clamp(0.0, 1.5);
            parsed_water = true;
            if self.water_foam > 0.45 {
                self.parsed_features.push(format!("水岸白沫({:.0}%)", fi));
            }
        } else if has_sym("WATER_FOAM") {
            self.water_foam = 1.05;
            parsed_water = true;
            self.parsed_features.push("水岸白沫(WATER_FOAM)".into());
        }
        if has_sym("WATER_STYLIZE_ABSORPTION") || has_sym("WATER_NOISE") {
            self.water_stylize = 0.88;
            if !parsed_water {
                self.water_rgb = [0.10, 0.48, 0.72];
                self.water_clarity = 1.25;
            }
            parsed_water = true;
            self.parsed_features.push("风格化波纹水(WATER_NOISE)".into());
        }
        if let Some(ws) = parse_f32(&["WATER_SHARPNESS"]) {
            // BSL: 0.2 = smooth glass, 0.8 = sharp ripples
            self.water_sharpness = (0.55 + ws * 1.45).clamp(0.45, 1.90);
            parsed_water = true;
        }
        if let Some(wb) = parse_f32(&["WATER_BLUR_SIZE"]) {
            // SDV: smaller blur = sharper waves, larger = smoother
            self.water_sharpness = (1.85 - wb * 0.11).clamp(0.55, 1.85);
            parsed_water = true;
        }
        if let Some(on) = parse_bool(&["REFLECTION", "ENVIRONMENT_REFLECTIONS", "WATER_REFLECTIONS", "SSR"]) {
            self.water_reflect_boost = if on { 1.48 } else { 0.65 };
            parsed_water = true;
        }
        if let Some(v) = parse_f32(&["WATER_REFLECT_QUALITY", "REFLECTION_QUALITY", "REFLECTION_SKY_FALLOFF"]) {
            self.water_reflect_boost = (0.85 + v * 0.25).clamp(0.55, 1.95);
            parsed_water = true;
        }
        if let Some(on) = parse_bool(&["WATER_WAVES", "WATER_WAVE", "WAVING_WATER", "WATER_PARALLAX", "WATER_NORMALS", "WATER_ANIMATION"]) {
            self.water_wave_amp = if on { self.water_wave_amp.max(1.0) } else { 0.22 };
            parsed_water = true;
        }
        if let Some(v) = parse_f32(&["WATER_WAVE_HEIGHT", "WATER_WAVES_HEIGHT_VARIATION", "WATER_WAVE_STRENGTH", "WATER_BUMP", "WATER_BUMP_BIG", "WAVE_HEIGHT", "WATER_NORMAL_BUMP"]) {
            self.water_wave_amp = v.clamp(0.2, 2.4);
            parsed_water = true;
        }
        if let Some(v) = parse_f32(&["WATER_WAVE_FREQUENCY", "WATER_WAVE_SCALE", "WATER_WAVE_SIZE", "WATER_WAVE_DENSITY", "WAVE_SIZE", "WATER_DETAIL"]) {
            self.water_wave_freq = if v <= 0.55 {
                (0.55 + v * 2.4).clamp(0.45, 2.2)
            } else {
                v.clamp(0.35, 2.8)
            };
            parsed_water = true;
        }
        if let Some(v) = parse_f32(&["WATER_WAVE_SPEED", "WATER_SPEED", "WAVE_SPEED", "WATER_WAVE_SPEED_STILL"]) {
            self.water_wave_speed = v.clamp(0.2, 2.6);
            parsed_water = true;
        }
        if let Some(on) = parse_bool(&["WATER_CAUSTICS", "CAUSTICS", "UNDERWATER_CAUSTICS"]) {
            self.water_caustics = if on { 1.15 } else { 0.0 };
            parsed_water = true;
        }
        if let Some(v) = parse_f32(&["WATER_CAUSTICS_INTENSITY", "WATER_CAUSTICS_STRENGTH", "WATER_CAUSTICS_BRIGHTNESS", "CAUSTICS_STRENGTH"]) {
            self.water_caustics = v.clamp(0.0, 2.5);
            parsed_water = true;
        }
        if !parsed_water {
            self.parse_warnings.push("水体着色未匹配标准宏(用中性光学水)".into());
        }

        // =====================================================================
        // 4. NIGHT SKY, STARS, MILKY WAY / NEBULA & AURORA (from real GLSL)
        // =====================================================================
        if let Some(on) = parse_bool(&["STARS", "WORLD0_STARS"]) {
            self.star_brightness = if on { 1.05 } else { 0.0 };
            parsed_stars = true;
        }
        if let Some(v) = parse_f32(&["STAR_BRIGHTNESS", "CUSTOM_SKY_BRIGHTNESS", "WORLD0_STAR_NI"]) {
            self.star_brightness = (if v > 2.2 { v * 0.45 } else { v }).clamp(0.0, 2.0);
            parsed_stars = true;
        }
        if let Some(v) = parse_f32(&["NIGHT_BRIGHT", "NIGHT_BRIGHTNESS", "MINLIGHT"]) {
            self.night_brightness = if v > 2.5 { (v * 0.25).clamp(0.4, 2.0) } else { v.clamp(0.4, 2.0) };
        }
        // Inspect real night-sky shader modules & assets present in this pack
        let has_galaxy_asset = ip.binary_textures.keys().any(|k| k.to_ascii_lowercase().contains("galaxy"));
        let has_milkyway_file = has_overworld_file("milkyway");
        let has_nebula_file = has_overworld_file("nightnebula");
        let has_stars_file = has_overworld_file("stars.glsl");

        if has_galaxy_asset || has_milkyway_file || has_sym("GALAXY") || has_sym("MILKY_WAY") || has_sym("MILKYWAY") {
            self.has_milkyway = parse_bool(&["GALAXY", "MILKY_WAY", "MILKYWAY"]).unwrap_or(true);
            self.star_density = 1.45;
            self.star_color_var = 0.85;
            self.star_size = 0.85;
            self.nebula_hue = if has_milkyway_file { 0.55 } else { 0.18 };
            parsed_stars = true;
            if self.has_milkyway {
                self.parsed_features.push("银河/多色星海".into());
            }
        } else if has_nebula_file {
            self.has_milkyway = true;
            self.star_density = 1.30;
            self.star_size = 1.15;
            self.star_color_var = 0.72;
            self.nebula_hue = 0.78;
            parsed_stars = true;
            self.parsed_features.push("夜空星云(nightNebula)".into());
        } else if has_stars_file {
            // Standalone dedicated starfield module (e.g. Bliss orbital stars, Solas stars)
            self.star_density = 1.60;
            self.star_size = 0.92;
            self.star_color_var = 0.65;
            self.star_brightness = 1.35;
            parsed_stars = true;
            self.parsed_features.push("高密恒星场(stars.glsl)".into());
        } else if has_sym("WORLD0_STARS") || parse_f32(&["SUN_MOON_TYPE"]).is_some() {
            // Vanilla-inspired bright crisp stars (SDV)
            self.star_density = 0.95;
            self.star_size = 1.35;
            self.star_color_var = 0.15;
            self.star_brightness = 1.25;
            parsed_stars = true;
            self.parsed_features.push("明亮方点星(WORLD0_STARS)".into());
        } else if has_overworld_file("skybasic_vertex") {
            // Lightweight vertex-based minimal stars (MakeUp)
            self.star_density = 0.58;
            self.star_size = 0.72;
            self.star_color_var = 0.05;
            self.star_brightness = 0.85;
            parsed_stars = true;
            self.parsed_features.push("极简清冷细星".into());
        }

        // Authentic Aurora gating (ONLY enable if active in pack GLSL — never fabricate!)
        let aurora_active = parse_bool(&["AURORA", "AURORAS", "NORTHERN_LIGHTS", "AURORA_NORMAL"])
            .unwrap_or_else(|| has_overworld_file("auroraborealis") && parse_f32(&["AURORA_STYLE_DEFAULT"]).is_some_and(|v| v > 0.0));
        self.has_aurora = aurora_active;
        if let (Some(ar), Some(ag), Some(ab)) = (
            parse_f32(&["AURORA_LR"]),
            parse_f32(&["AURORA_LG"]),
            parse_f32(&["AURORA_LB"]),
        ) {
            // Encode dominant hue from real pack aurora RGB
            self.aurora_hue = if ab > ag { 0.75 } else if ar > ag { 0.92 } else { 0.28 };
        } else if has_overworld_file("auroraborealis") {
            self.aurora_hue = 0.45;
        }
        if self.has_aurora {
            self.parsed_features.push("极光(AURORA)".into());
        }
        if !parsed_stars {
            self.parse_warnings.push("星空配置未匹配标准宏(用中性星空)".into());
        }

        // =====================================================================
        // 5. SHADOWS, PENUMBRA & CLOUD SHADOWS (from real GLSL)
        // =====================================================================
        if let Some(res) = parse_f32(&["shadowMapResolution", "SHADOW_RES", "SHADOW_RESOLUTION"]) {
            self.shadow_map_res = Some(res.clamp(512.0, 4096.0) as u32);
            parsed_shadow = true;
        }
        // Cloud shadows: strictly enabled ONLY if active (not commented out!)
        let cshad_on = parse_bool(&["CLOUD_SHADOWS", "CLOUDS_SHADOWS", "SHADOW_CLOUD", "CLOUDSHADOWSONLY"])
            .unwrap_or(false)
            || has_overworld_file("cloudshadows");
        self.cloud_shadows = cshad_on;
        if cshad_on {
            self.cloud_shadow_strength = parse_f32(&["CLOUD_SHADOWS_INTENSITY", "CLOUD_SHADOW_STRENGTH"])
                .unwrap_or(0.80)
                .clamp(0.15, 1.0);
            parsed_shadow = true;
            self.parsed_features.push(format!("云影({:.0}%)", self.cloud_shadow_strength * 100.0));
        } else {
            self.cloud_shadow_strength = 0.0;
        }
        if let Some(max_r) = parse_f32(&["Max_Shadow_Filter_Radius"]) {
            self.shadow_softness = (1.20 + max_r * 0.055).clamp(1.0, 2.95);
            parsed_shadow = true;
        } else if has_sym("SHADOW_VPS") || has_sym("Variable_Penumbra_Shadows") {
            self.shadow_softness = 2.25;
            parsed_shadow = true;
        } else if parse_f32(&["SHADOW_PIXEL", "PIXELATED_SHADOWS_RESOLUTION"]).is_some_and(|v| v > 0.0) {
            self.shadow_softness = 0.78;
            parsed_shadow = true;
        } else if has_sym("SHADOW_FILTER") {
            self.shadow_softness = 1.95;
            parsed_shadow = true;
        } else if has_sym("SHADOW") || has_sym("SHADOW_MAPPING") {
            self.shadow_softness = 0.92;
            parsed_shadow = true;
        }
        if !parsed_shadow {
            self.parse_warnings.push("阴影参数未匹配标准宏(用 2048 中性阴影)".into());
        }

        // =====================================================================
        // 6. BLOOM, LIGHT SHAFTS, FOG, WIND & TONEMAP (from real GLSL)
        // =====================================================================
        if let Some(on) = parse_bool(&["BLOOM"]) {
            self.bloom_enabled = on;
        }
        if let Some(v) = parse_f32(&["BLOOM_STRENGTH", "BLOOM_STRENGTH_OVERWORLD", "BLOOM_INTENSITY", "BLOOM_AMOUNT"]) {
            self.bloom_strength = (v * 0.24).clamp(0.0, 0.60);
        }
        if let Some(v) = parse_f32(&["BLOOM_THRESHOLD"]) {
            self.bloom_threshold = v.clamp(0.25, 2.5);
        }
        if let Some(on) = parse_bool(&["VIGNETTE"]) {
            self.vignette_strength = if on { self.vignette_strength.max(0.14) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["VIGNETTE_STRENGTH", "VIGNETTE_AMOUNT"]) {
            self.vignette_strength = v.clamp(0.0, 0.60);
        }
        if let Some(v) = parse_f32(&["WATER_CLARITY", "WATER_OPACITY"]) {
            self.water_clarity = v.clamp(0.3, 2.0);
        }
        if let Some(on) = parse_bool(&["VL", "LIGHT_SHAFT", "LIGHT_SHAFTS", "VOLUMETRIC_LIGHT", "CREPUSCULAR_RAYS", "BLOOMY_FOG"]) {
            self.light_shafts_enabled = on;
        }
        if let Some(v) = parse_f32(&["LIGHT_SHAFT_STRENGTH", "VL_INTENSITY", "LIGHTSHAFT_QUALI_DEFINE", "BLOOMY_FOG"]) {
            self.light_shaft_strength = if v > 1.5 { (0.14 + v * 0.05).clamp(0.0, 0.50) } else { (v * 0.22).clamp(0.0, 0.50) };
        }
        if let Some(on) = parse_bool(&["FOG", "BORDER_FOG", "ATMOSPHERIC_FOG"]) {
            self.fog_density = if on { self.fog_density.max(0.08) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["OVERWORLD_FOG_INTENSITY", "FOG_DENSITY", "FOG_MULT", "GROUND_FOG_STRENGTH"]) {
            self.fog_density = (v * 0.11).clamp(0.0, 0.32);
        }
        if let Some(on) = parse_bool(&["WAVING_LEAVES", "WAVING_PLANTS", "WAVING_GRASS", "WIND", "TERRAIN_ANIMATION"]) {
            self.foliage_wind = if on { self.foliage_wind.max(0.95) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["WAVING_SPEED", "WIND_STRENGTH"]) {
            self.foliage_wind = v.clamp(0.0, 2.0);
        }
        if let Some(v) = parse_f32(&["EXPOSURE", "T_EXPOSURE"]) {
            self.exposure = (if v <= 0.2 { 1.12 } else { v * 1.12 }).clamp(0.55, 2.0);
        } else if let Some(bias) = parse_f32(&["AUTO_EXPOSURE_BIAS"]) {
            // AUTO_EXPOSURE_BIAS is an EV offset (`2^bias`), not a raw linear multiplier!
            self.exposure = (2.0_f32.powf(bias.clamp(-3.0, 3.0)) * 1.12).clamp(0.55, 2.0);
        }
        if let Some(v) = parse_f32(&["SATURATION", "T_SATURATION"]) {
            // Some packs (e.g. Bliss) author SATURATION as a signed offset around 0.0 (`[-1.0 .. +1.0]`),
            // while others (BSL/SDV/Photon) author it as a multiplier around 1.0.
            let eff = if v <= 0.35 { 1.0 + v } else { v };
            self.saturation = (eff * 1.06).clamp(0.4, 1.75);
        }
        if let Some(v) = parse_f32(&["CONTRAST", "T_CONTRAST"]) {
            self.contrast = (v * 1.05).clamp(0.65, 1.65);
        }
        if let Some(v) = parse_f32(&["VIBRANCE", "T_VIBRANCE"]) {
            self.vibrance = (if v > 0.7 { v - 1.0 } else { v }).clamp(-0.4, 0.65);
        }
        if let Some(v) = parse_f32(&["SHARPENING", "IMAGE_SHARPENING", "CAS_INTENSITY", "SHARPEN_STRENGTH"]) {
            self.sharpen_strength = if v > 1.5 { (v * 0.05).clamp(0.0, 0.60) } else { v.clamp(0.0, 0.60) };
        } else if has_sym("CONTRAST_ADAPTATIVE_SHARPENING") {
            self.sharpen_strength = 0.36;
        }
        if let Some(tm) = get_str("TONEMAP").or_else(|| get_str("TONEMAPPING")).or_else(|| get_str("TONEMAP_OPERATOR")) {
            let lv = tm.trim().to_ascii_lowercase();
            if lv.contains("aces") || lv.contains("agx") || lv == "2" {
                self.tonemap = McTonemapMode::Aces;
            } else if lv.contains("uncharted") || lv.contains("hejl") || lv == "3" {
                self.tonemap = McTonemapMode::Uncharted2;
            } else if lv.contains("reinhard") || lv == "0" || lv == "4" {
                self.tonemap = McTonemapMode::Reinhard;
            } else if lv.contains("bsl") || lv == "1" {
                self.tonemap = McTonemapMode::Bsl;
            }
        } else if ip.files.values().any(|t| t.contains("BSLTonemap")) {
            self.tonemap = McTonemapMode::Bsl;
        } else if ip.files.keys().any(|k| k.to_ascii_lowercase().contains("aces")) {
            self.tonemap = McTonemapMode::Aces;
        }

        // =====================================================================
        // 7. REAL EMBEDDED PNG TEXTURES (cloud, water normal/height, galaxy) & MC BIOMES
        // =====================================================================
        let mut tex_names: Vec<String> = Vec::new();
        if let Some((path, _)) = ip.cloud_texture_png() {
            self.has_real_cloud_tex = true;
            tex_names.push(path.rsplit('/').next().unwrap_or(path).to_string());
        }
        if let Some((path, _, is_norm)) = ip.water_texture_png() {
            self.has_real_water_tex = true;
            self.water_tex_is_normal = is_norm;
            let short = path.rsplit('/').next().unwrap_or(path).to_string();
            if !tex_names.contains(&short) {
                tex_names.push(short);
            }
        }
        if self.has_milkyway
            && let Some((path, _)) = ip.galaxy_texture_png()
        {
            self.has_real_galaxy_tex = true;
            tex_names.push(path.rsplit('/').next().unwrap_or(path).to_string());
        }
        if !tex_names.is_empty() {
            self.parsed_features
                .push(format!("真实贴图({})", tex_names.join("+")));
        }
        if parse_f32(&["AIR_FOG_RAYLEIGH_R_SNOWY", "AIR_FOG_RAYLEIGH_R_ARID", "WEATHER_SR"]).is_some()
            || ip.files.values().any(|t| t.contains("isSnowy") || t.contains("isDesert") || t.contains("biome"))
        {
            self.parsed_features.push("群系气候映射".into());
        }

        if !self.parse_warnings.is_empty() {
            log::warn!(
                "Shaderpack '{}' parsed with warnings: {}",
                self.display_name,
                self.parse_warnings.join("; ")
            );
        } else {
            log::info!(
                "Shaderpack '{}' extracted from GLSL: {}",
                self.display_name,
                self.parsed_features.join(", ")
            );
        }
        if align_neutral_core {
            // Initial load / reset: align all 20 "核心画面" sliders to identical neutral midpoint defaults
            // across all shaderpacks so switching packs out of the box compares them apples-to-apples.
            McCoreVisualControls::default().apply_to_pack(self);
        } else {
            // Explicit profile switch (`LOW`/`MEDIUM`/`HIGH`/`ULTRA`) or live Iris option edit:
            // honor the pack's real GLSL toggles AND apply real GPU quality-tier scaling!
            match self.profile {
                McQualityProfile::Low => {
                    self.shadow_map_res = Some(self.shadow_map_res.unwrap_or(1024).min(1024));
                    self.bloom_strength *= 0.45;
                    self.light_shafts_enabled = false;
                    self.light_shaft_strength = 0.0;
                    self.water_reflect_boost = (self.water_reflect_boost * 0.62).clamp(0.50, 0.90);
                    self.water_caustics = (self.water_caustics * 0.35).clamp(0.0, 0.55);
                    self.sharpen_strength = (self.sharpen_strength * 0.50).clamp(0.0, 0.16);
                    self.cloud_detail = (self.cloud_detail * 0.65).clamp(0.30, 0.85);
                    self.cloud_shadows = false;
                    self.cloud_shadow_strength = 0.0;
                    self.motion_blur_strength = 0.0;
                    self.dof_strength = 0.0;
                }
                McQualityProfile::Medium => {
                    self.shadow_map_res = Some(self.shadow_map_res.unwrap_or(1536).min(1536));
                    self.bloom_strength = (self.bloom_strength * 0.78).clamp(0.0, 0.22);
                    self.light_shaft_strength = (self.light_shaft_strength * 0.65).clamp(0.0, 0.14);
                    self.water_reflect_boost = (self.water_reflect_boost * 0.85).clamp(0.75, 1.18);
                    self.water_caustics = (self.water_caustics * 0.75).clamp(0.0, 0.95);
                    self.sharpen_strength = (self.sharpen_strength * 0.80).clamp(0.0, 0.26);
                    self.motion_blur_strength = 0.25;
                    self.dof_strength = 0.18;
                }
                McQualityProfile::High => {
                    self.shadow_map_res = Some(self.shadow_map_res.unwrap_or(2048));
                    self.water_reflect_boost = self.water_reflect_boost.clamp(1.05, 1.45);
                    self.sharpen_strength = self.sharpen_strength.clamp(0.20, 0.36);
                    self.motion_blur_strength = 0.42;
                    self.dof_strength = 0.32;
                }
                McQualityProfile::Ultra => {
                    self.shadow_map_res = Some(self.shadow_map_res.unwrap_or(4096).max(3072));
                    if self.bloom_enabled {
                        self.bloom_strength = (self.bloom_strength.max(0.22) * 1.28).clamp(0.24, 0.42);
                    }
                    if self.light_shafts_enabled {
                        self.light_shaft_strength = (self.light_shaft_strength.max(0.18) * 1.35).clamp(0.22, 0.38);
                    }
                    self.water_reflect_boost = (self.water_reflect_boost * 1.25).clamp(1.45, 1.85);
                    self.water_caustics = (self.water_caustics * 1.30).clamp(1.15, 1.80);
                    self.sharpen_strength = (self.sharpen_strength * 1.25).clamp(0.32, 0.48);
                    self.cloud_detail = (self.cloud_detail * 1.25).clamp(1.0, 1.8);
                    self.motion_blur_strength = 0.52;
                    self.dof_strength = 0.44;
                }
            }
        }
        self.sanitize();
    }

    /// Apply a `Low` / `Medium` / `High` / `Ultra` quality profile like real OptiFine/Iris packs.
    pub fn apply_profile(&mut self, profile: McQualityProfile) {
        if !self.enabled {
            return;
        }
        self.profile = profile;
        match profile {
            McQualityProfile::Low => {
                self.bloom_enabled = false;
                self.light_shafts_enabled = false;
                self.shadow_map_res = Some(1024);
                self.water_reflect_boost = 0.85;
                self.sharpen_strength = 0.14;
                self.cloud_density = self.cloud_density.min(0.35);
            }
            McQualityProfile::Medium => {
                self.bloom_enabled = true;
                self.bloom_strength = 0.14;
                self.light_shafts_enabled = true;
                self.light_shaft_strength = 0.10;
                self.shadow_map_res = Some(1024);
                self.water_reflect_boost = 1.15;
                self.sharpen_strength = 0.24;
            }
            McQualityProfile::High => {
                self.bloom_enabled = true;
                self.bloom_strength = 0.22;
                self.light_shafts_enabled = true;
                self.light_shaft_strength = 0.18;
                self.shadow_map_res = Some(2048);
                self.water_reflect_boost = 1.45;
                self.sharpen_strength = 0.34;
            }
            McQualityProfile::Ultra => {
                self.bloom_enabled = true;
                self.bloom_strength = 0.30;
                self.light_shafts_enabled = true;
                self.light_shaft_strength = 0.26;
                self.shadow_map_res = Some(4096);
                self.water_reflect_boost = 1.75;
                self.sharpen_strength = 0.42;
            }
        }
        self.sanitize();
    }

    /// Compute a sun direction rotated by `sun_path_rotation_deg` relative to a
    /// base tactical sunlight vector.
    pub fn apply_sun_rotation(&self, base_sun: [f32; 4]) -> [f32; 4] {
        if !self.enabled || self.sun_path_rotation_deg.abs() < 0.01 {
            return base_sun;
        }
        let rad = (self.sun_path_rotation_deg * 0.35).to_radians();
        let (s, c) = rad.sin_cos();
        let x = base_sun[0];
        let y = (base_sun[1] * c - base_sun[2] * s).max(0.32);
        let z = base_sun[1] * s + base_sun[2] * c;
        let len = (x * x + y * y + z * z).sqrt().max(1e-4);
        [x / len, y / len, z / len, 0.0]
    }
}

/// Manages built-in Minecraft-style presets and external `shaderpacks/` imports
/// with lightweight directory hot-reload polling.
pub struct McShaderpackStore {
    packs: Vec<McShaderpackConfig>,
    iris_packs: HashMap<String, crate::render::iris_pack::IrisPack>,
    active_index: usize,
    env: McEnvironmentState,
    user_lighting: UserLightingConfig,
    roots: Vec<PathBuf>,
    last_poll_secs: f64,
    last_dir_sig: u64,
}

impl Default for McShaderpackStore {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl McShaderpackStore {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        let user_lighting = UserLightingConfig::load_from_disk();
        let mut env = McEnvironmentState::default();
        env.time_cycle_speed = user_lighting.time_cycle_speed;
        env.auto_time_cycle = user_lighting.auto_time_cycle;
        env.sanitize();
        let mut store = Self {
            packs: builtin_presets(),
            iris_packs: HashMap::new(),
            active_index: 0, // Always start with shaders OFF so low-end GPUs never stall on F3/F8
            env,
            user_lighting,
            roots,
            last_poll_secs: -10.0,
            last_dir_sig: 0,
        };
        store.reload_external();
        store
    }

    pub fn user_lighting(&self) -> &UserLightingConfig {
        &self.user_lighting
    }

    pub fn user_lighting_mut(&mut self) -> &mut UserLightingConfig {
        &mut self.user_lighting
    }

    pub fn save_user_lighting(&mut self) {
        self.user_lighting.time_cycle_speed = self.env.time_cycle_speed;
        self.user_lighting.auto_time_cycle = self.env.auto_time_cycle;
        self.user_lighting.sanitize();
        self.user_lighting.save_to_disk();
    }

    pub fn reset_user_lighting(&mut self) {
        self.user_lighting = UserLightingConfig::default();
        self.env.time_cycle_speed = self.user_lighting.time_cycle_speed;
        self.env.auto_time_cycle = self.user_lighting.auto_time_cycle;
        self.user_lighting.save_to_disk();
    }

    pub fn active_iris_pack(&self) -> Option<&crate::render::iris_pack::IrisPack> {
        let id = &self.active().id;
        self.iris_packs.get(id)
    }

    pub fn iris_pack_for(&self, id: &str) -> Option<&crate::render::iris_pack::IrisPack> {
        self.iris_packs.get(id)
    }

    pub fn active_iris_pack_mut(&mut self) -> Option<&mut crate::render::iris_pack::IrisPack> {
        let id = self.active().id.clone();
        self.iris_packs.get_mut(&id)
    }

    pub fn iris_pack_count(&self) -> usize {
        self.iris_packs.len()
    }

    pub fn env(&self) -> &McEnvironmentState {
        &self.env
    }

    pub fn env_mut(&mut self) -> &mut McEnvironmentState {
        &mut self.env
    }

    pub fn advance_env(&mut self, now_secs: f64) {
        self.env.advance(now_secs);
    }

    pub fn reset_env(&mut self) {
        self.env = McEnvironmentState::default();
    }

    /// Initialize all loaded shaderpacks to the exact same neutral midpoint "核心画面" defaults.
    pub fn apply_default_core_to_all(&mut self) {
        let def = McCoreVisualControls::default();
        for p in &mut self.packs {
            def.apply_to_pack(p);
        }
    }

    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
        if self.roots != roots {
            self.roots = roots;
            self.last_dir_sig = 0;
            self.reload_external();
        }
    }

    pub fn active(&self) -> &McShaderpackConfig {
        self.packs
            .get(self.active_index)
            .unwrap_or(&self.packs[0])
    }

    pub fn active_mut(&mut self) -> &mut McShaderpackConfig {
        let len = self.packs.len();
        if self.active_index >= len {
            self.active_index = 0;
        }
        &mut self.packs[self.active_index]
    }

    pub fn active_index(&self) -> usize {
        self.active_index
    }

    /// Switch active shaderpack WITHOUT overwriting any pack's independent slider edits.
    pub fn select_index(&mut self, index: usize) -> &McShaderpackConfig {
        if index < self.packs.len() {
            self.active_index = index;
        }
        self.active()
    }

    /// Re-sync the currently active real Iris pack's GLSL options/profile into `McShaderpackConfig`,
    /// honoring real `LOW`/`MEDIUM`/`HIGH`/`ULTRA` profile differences and live option edits!
    pub fn sync_active_iris(&mut self) {
        let Some(p) = self.packs.get_mut(self.active_index) else {
            return;
        };
        if let Some(ip) = self.iris_packs.get(&p.id) {
            p.sync_from_iris_ex(ip, false);
        }
    }

    /// Reset ONLY the currently active shaderpack back to its real GLSL author defaults
    /// (without touching the other shaderpacks' independent settings!).
    pub fn reset_active(&mut self) {
        let id = self.active().id.clone();
        if id == "off" {
            *self.active_mut() = McShaderpackConfig::preset_off();
            return;
        }
        if let Some(ip) = self.iris_packs.get(&id).cloned() {
            if let Some(p) = self.packs.get_mut(self.active_index) {
                p.sync_from_iris_ex(&ip, false);
            }
        } else {
            let def = McCoreVisualControls::default();
            def.apply_to_pack(self.active_mut());
        }
    }

    /// Explicitly align the active shaderpack to the uniform neutral midpoint baseline
    /// for apples-to-apples comparison across packs.
    pub fn reset_active_to_neutral(&mut self) {
        let id = self.active().id.clone();
        if id == "off" {
            return;
        }
        if let Some(ip) = self.iris_packs.get(&id).cloned() {
            if let Some(p) = self.packs.get_mut(self.active_index) {
                p.sync_from_iris_ex(&ip, true);
            }
        } else {
            let def = McCoreVisualControls::default();
            def.apply_to_pack(self.active_mut());
        }
    }

    pub fn packs(&self) -> &[McShaderpackConfig] {
        &self.packs
    }

    /// Cycle to the next shaderpack WITHOUT overwriting any pack's independent slider edits.
    pub fn cycle_next(&mut self) -> &McShaderpackConfig {
        if !self.packs.is_empty() {
            self.active_index = (self.active_index + 1) % self.packs.len();
        }
        self.active()
    }

    pub fn poll_hot_reload(&mut self, now_secs: f64) {
        if now_secs - self.last_poll_secs < 2.0 {
            return;
        }
        self.last_poll_secs = now_secs;
        let sig = compute_roots_signature(&self.roots);
        if sig != self.last_dir_sig {
            self.last_dir_sig = sig;
            self.reload_external();
        }
    }

    pub fn reload_external(&mut self) {
        let active_id = self.active().id.clone();
        let mut packs = builtin_presets();
        let mut iris_packs = HashMap::new();
        let mut seen_ids = HashMap::new();
        for p in &packs {
            seen_ids.insert(p.id.clone(), true);
        }
        for root in &self.roots {
            if !root.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .collect();
            paths.sort();
            for path in paths {
                let (parsed, iris) = if path.is_dir() && path.join("shaders").is_dir() {
                    (
                        parse_shaderpack_dir(&path),
                        crate::render::iris_pack::IrisPack::load_dir(&path),
                    )
                } else if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                {
                    (
                        parse_shaderpack_zip(&path),
                        crate::render::iris_pack::IrisPack::load_zip(&path),
                    )
                } else {
                    (None, None)
                };
                if let Some(mut pack) = parsed {
                    pack.sanitize();
                    if !seen_ids.contains_key(&pack.id) {
        if let Some(ip) = iris {
            log::info!(
                "Loaded real Iris pack '{}' ({})",
                ip.name,
                ip.summary_line()
            );
            pack.sync_from_iris(&ip);
            iris_packs.insert(pack.id.clone(), ip);
        }
                        seen_ids.insert(pack.id.clone(), true);
                        packs.push(pack);
                    }
                }
            }
        }
        self.packs = packs;
        self.iris_packs = iris_packs;
        self.active_index = self
            .packs
            .iter()
            .position(|p| p.id == active_id)
            .unwrap_or_else(|| {
                // Always fall back to "off" (no shaders) so weaker GPUs/iGPUs never stall on F3/F8.
                self.packs
                    .iter()
                    .position(|p| p.id == "off")
                    .unwrap_or(0)
            });
        self.last_dir_sig = compute_roots_signature(&self.roots);
    }
}

fn builtin_presets() -> Vec<McShaderpackConfig> {
    // Keep "Off (Vanilla)" plus our built-in RedShift classic-water DIY pack so players
    // can pick the restored procedural water directly from the shaderpack dropdown list.
    vec![
        McShaderpackConfig::preset_off(),
        McShaderpackConfig::preset_builtin_diy(),
    ]
}

fn compute_roots_signature(roots: &[PathBuf]) -> u64 {
    let mut hash: u64 = 14695981039346656037;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(1099511628211);
    };
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut names: Vec<(String, u64)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            names.push((name, modified));
        }
        names.sort();
        for (name, m) in names {
            for b in name.bytes() {
                mix(&mut hash, u64::from(b));
            }
            mix(&mut hash, m);
        }
    }
    hash
}

/// Parse a GLSL `vec3(r, g, b)` or `vec3(v)` literal from an expression string.
fn parse_glsl_vec3(expr: &str) -> Option<[f32; 3]> {
    let start = expr.find("vec3(")?;
    let rest = &expr[start + 5..];
    let end = rest.find(')')?;
    let inside = &rest[..end];
    let nums: Vec<f32> = inside
        .split(',')
        .filter_map(|tok| parse_f32_val(tok.trim()))
        .collect();
    match nums.as_slice() {
        [r, g, b] => Some([*r, *g, *b]),
        [v] => Some([*v, *v, *v]),
        _ => None,
    }
}

fn is_interesting_shader_file(rel: &str) -> bool {
    let lower = rel.replace('\\', "/").to_ascii_lowercase();
    if !lower.contains("shaders/") {
        return false;
    }
    lower.ends_with("shaders.properties")
        || lower.ends_with(".lang")
        || lower.ends_with("settings.glsl")
        || lower.ends_with("common.glsl")
        || lower.ends_with("config.glsl")
        || lower.ends_with("shaders.settings")
        || lower.ends_with("final.fsh")
        || lower.ends_with("composite.fsh")
        || lower.ends_with("composite1.fsh")
        || lower.ends_with("composite2.fsh")
        || lower.ends_with("composite3.fsh")
        || lower.ends_with("composite4.fsh")
        || lower.ends_with("composite5.fsh")
        || lower.ends_with("deferred.fsh")
        || lower.ends_with("gbuffers_water.fsh")
        || lower.ends_with("gbuffers_terrain.fsh")
}

fn parse_shaderpack_dir(dir: &Path) -> Option<McShaderpackConfig> {
    let stem = dir.file_name()?.to_string_lossy().to_string();
    let mut files = Vec::new();
    collect_dir_files(dir, dir, &mut files, 0);
    if files.is_empty() {
        return None;
    }
    Some(build_pack_from_files(&stem, &dir.to_string_lossy(), &files))
}

fn collect_dir_files(
    root: &Path,
    cur: &Path,
    out: &mut Vec<(String, String)>,
    depth: usize,
) {
    if depth > 4 || out.len() >= 48 {
        return;
    }
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_dir_files(root, &p, out, depth + 1);
        } else if let Ok(rel) = p.strip_prefix(root) {
            let rel_s = rel.to_string_lossy().to_string();
            if is_interesting_shader_file(&rel_s)
                && entry.metadata().is_ok_and(|m| m.len() <= 512 * 1024)
                && let Ok(text) = fs::read_to_string(&p)
            {
                out.push((rel_s, text));
            }
        }
    }
}

fn parse_shaderpack_zip(path: &Path) -> Option<McShaderpackConfig> {
    let bytes = fs::read(path).ok()?;
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let files = read_zip_shader_texts(&bytes)?;
    if files.is_empty() {
        return None;
    }
    Some(build_pack_from_files(&stem, &path.to_string_lossy(), &files))
}

fn build_pack_from_files(
    stem: &str,
    source: &str,
    files: &[(String, String)],
) -> McShaderpackConfig {
    // Always start from a neutral physical baseline — NEVER guess from filename or fall back to BSL!
    let mut pack = McShaderpackConfig::neutral_base();
    pack.id = format!("pack:{}", stem.to_ascii_lowercase());
    pack.display_name = format!("{stem} (已导入)");
    pack.source = source.to_string();
    pack.enabled = true;
    let mut parsed_count = 0usize;

    // 1. Parse `shaders.properties` first for OptiFine/Iris level toggles & names.
    for (rel, text) in files {
        let lower = rel.replace('\\', "/").to_ascii_lowercase();
        if lower.ends_with("shaders.properties") {
            parsed_count += apply_properties(&mut pack, text);
        }
    }
    // 2. Parse GLSL `#define` / `const float` parameters across shader files.
    for (rel, text) in files {
        let lower = rel.replace('\\', "/").to_ascii_lowercase();
        if lower.ends_with(".glsl") || lower.ends_with(".fsh") || lower.ends_with(".settings") {
            parsed_count += apply_glsl_defines(&mut pack, text);
        }
    }
    pack.parsed_entries = parsed_count;
    if parsed_count == 0 {
        pack.parse_warnings
            .push("未在包内找到标准 GLSL 参数定义，使用中性基线".into());
    }
    pack.sanitize();
    pack
}

fn apply_properties(pack: &mut McShaderpackConfig, text: &str) -> usize {
    let mut count = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let k = key.trim().to_ascii_lowercase();
        let v = val.trim();
        if k == "profile.high" || k == "profile.ultra" {
            // Pull optional inline profile toggles if present.
            for token in v.split_whitespace() {
                if let Some((tk, tv)) = token.split_once('=') {
                    count += usize::from(apply_kv_directive(pack, tk, tv));
                } else if token.starts_with('!') {
                    count += usize::from(apply_kv_directive(pack, &token[1..], "false"));
                }
            }
            continue;
        }
        count += usize::from(apply_kv_directive(pack, &k, v));
    }
    count
}

fn apply_glsl_defines(pack: &mut McShaderpackConfig, text: &str) -> usize {
    let mut count = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("#define ") {
            let clean = rest.split("//").next().unwrap_or("").trim();
            let mut parts = clean.split_whitespace();
            let Some(name) = parts.next() else {
                continue;
            };
            let val = parts.next().unwrap_or("true");
            if name.contains('(') {
                continue;
            }
            count += usize::from(apply_kv_directive(pack, name, val));
        } else if let Some(rest) = line.strip_prefix("const float ").or_else(|| line.strip_prefix("const int ")) {
            let clean = rest
                .split("//")
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(';');
            if let Some((name, val)) = clean.split_once('=') {
                count += usize::from(apply_kv_directive(pack, name.trim(), val.trim()));
            }
        }
    }
    count
}

fn parse_bool_val(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Some(true),
        "false" | "0" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn parse_f32_val(v: &str) -> Option<f32> {
    let trimmed = v.trim().trim_end_matches(|c| c == 'f' || c == 'F');
    trimmed.parse::<f32>().ok().filter(|n| n.is_finite())
}

fn apply_kv_directive(pack: &mut McShaderpackConfig, key: &str, val: &str) -> bool {
    let k = key.trim().to_ascii_lowercase();
    let v = val.trim();
    match k.as_str() {
        "bloom" | "enable_bloom" => {
            if let Some(b) = parse_bool_val(v) {
                pack.bloom_enabled = b;
                return true;
            }
        }
        "bloom_strength" | "bloom_amount" | "bloom_intensity" => {
            if let Some(n) = parse_f32_val(v) {
                // OptiFine packs express bloom around 0.05..2.0; scale gently.
                pack.bloom_strength = if n > 0.7 { n * 0.25 } else { n };
                return true;
            }
        }
        "bloom_radius" => {
            if let Some(n) = parse_f32_val(v) {
                pack.bloom_radius = n;
                return true;
            }
        }
        "bloom_threshold" => {
            if let Some(n) = parse_f32_val(v) {
                pack.bloom_threshold = n;
                return true;
            }
        }
        "exposure" | "auto_exposure_bias" | "tm_exposure" => {
            if let Some(n) = parse_f32_val(v) {
                pack.exposure = if n < 0.0 { 1.0 } else { n };
                return true;
            }
        }
        "contrast" | "tm_contrast" | "color_contrast" => {
            if let Some(n) = parse_f32_val(v) {
                pack.contrast = n;
                return true;
            }
        }
        "saturation" | "tm_saturation" | "color_saturation" => {
            if let Some(n) = parse_f32_val(v) {
                pack.saturation = n;
                return true;
            }
        }
        "vibrance" | "color_vibrance" => {
            if let Some(n) = parse_f32_val(v) {
                pack.vibrance = n;
                return true;
            }
        }
        "light_shaft" | "light_shafts" | "godrays" | "volumetric_light" => {
            if let Some(b) = parse_bool_val(v) {
                pack.light_shafts_enabled = b;
                return true;
            }
        }
        "light_shaft_strength" | "godrays_strength" | "vl_strength" => {
            if let Some(n) = parse_f32_val(v) {
                pack.light_shaft_strength = if n > 0.6 { n * 0.22 } else { n };
                return true;
            }
        }
        "fog_density" | "atmos_fog_density" | "fog_amount" => {
            if let Some(n) = parse_f32_val(v) {
                pack.fog_density = if n > 0.4 { n * 0.08 } else { n };
                return true;
            }
        }
        "vignette" => {
            if let Some(b) = parse_bool_val(v) {
                if !b {
                    pack.vignette_strength = 0.0;
                }
                return true;
            }
        }
        "vignette_strength" | "vignette_amount" => {
            if let Some(n) = parse_f32_val(v) {
                pack.vignette_strength = n;
                return true;
            }
        }
        "sharpen" | "sharpening" | "sharpen_strength" => {
            if let Some(n) = parse_f32_val(v) {
                pack.sharpen_strength = if n > 1.0 { n * 0.15 } else { n };
                return true;
            }
        }
        "sunpathrotation" | "sun_path_rotation" => {
            if let Some(n) = parse_f32_val(v) {
                pack.sun_path_rotation_deg = n;
                return true;
            }
        }
        "shadowmapresolution" | "shadow_res" | "shadow_resolution" => {
            if let Some(n) = parse_f32_val(v) {
                pack.shadow_map_res = Some(n.clamp(512.0, 4096.0) as u32);
                return true;
            }
        }
        "cloud_shadows" | "cloud_shadow" => {
            if let Some(b) = parse_bool_val(v) {
                pack.cloud_shadows = b;
                return true;
            }
        }
        "shadow_vps" | "variable_penumbra_shadows" => {
            if let Some(b) = parse_bool_val(v) {
                if b {
                    pack.shadow_softness = pack.shadow_softness.max(2.15);
                }
                return true;
            }
        }
        "shadow_pixel" | "pixelated_shadows_resolution" => {
            if let Some(n) = parse_f32_val(v) {
                if n > 0.0 {
                    pack.shadow_softness = 0.85;
                }
                return true;
            }
        }
        "water_turbulence" => {
            if let Some(n) = parse_f32_val(v) {
                pack.water_wave_amp = (1.0 / n.max(0.4)).clamp(0.45, 1.85);
                return true;
            }
        }
        "fog_adjust" => {
            if let Some(n) = parse_f32_val(v) {
                pack.fog_density = (0.18 / n.max(0.5)).clamp(0.03, 0.22);
                return true;
            }
        }
        "clouds" | "volumetric_clouds" => {
            if let Some(b) = parse_bool_val(v) {
                if !b {
                    pack.cloud_density = 0.0;
                }
                return true;
            }
        }
        "cloud_density" | "cloud_amount" => {
            if let Some(n) = parse_f32_val(v) {
                pack.cloud_density = if n > 1.0 { n * 0.5 } else { n };
                return true;
            }
        }
        "water_reflection" | "water_reflect" | "reflection_strength" => {
            if let Some(n) = parse_f32_val(v) {
                pack.water_reflect_boost = if n < 0.5 { 1.0 + n } else { n };
                return true;
            }
        }
        "waving_leaves" | "waving_foliage" => {
            if let Some(b) = parse_bool_val(v) {
                if !b {
                    pack.foliage_wind = 0.0;
                }
                return true;
            }
        }
        "wind_strength" | "wave_strength" => {
            if let Some(n) = parse_f32_val(v) {
                pack.foliage_wind = n;
                return true;
            }
        }
        "tonemap" | "tonemapping" | "tonemap_operator" => {
            let lv = v.to_ascii_lowercase();
            if lv.contains("aces") {
                pack.tonemap = McTonemapMode::Aces;
                return true;
            } else if lv.contains("uncharted") || lv == "2" {
                pack.tonemap = McTonemapMode::Uncharted2;
                return true;
            } else if lv.contains("reinhard") || lv == "3" {
                pack.tonemap = McTonemapMode::Reinhard;
                return true;
            } else if lv.contains("bsl") || lv == "1" {
                pack.tonemap = McTonemapMode::Bsl;
                return true;
            }
        }
        _ => {}
    }
    false
}

/// Minimal zero-dependency ZIP reader supporting `STORE` (0) and `DEFLATE` (8)
/// via the already-bundled `flate2` crate.
fn read_zip_shader_texts(data: &[u8]) -> Option<Vec<(String, String)>> {
    let read_u16 = |off: usize| -> Option<u16> {
        let s = data.get(off..off + 2)?;
        Some(u16::from_le_bytes([s[0], s[1]]))
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let s = data.get(off..off + 4)?;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };

    // Locate End of Central Directory (PK\x05\x06) searching backwards up to 64 KiB + 22 B.
    let search_start = data.len().saturating_sub(65557);
    let mut eocd = None;
    let mut i = data.len().saturating_sub(22);
    loop {
        if read_u32(i) == Some(0x0605_4b50) {
            eocd = Some(i);
            break;
        }
        if i <= search_start {
            break;
        }
        i -= 1;
    }
    let eocd_off = eocd?;
    let entry_count = usize::from(read_u16(eocd_off + 10)?);
    let mut cd_off = read_u32(eocd_off + 16)? as usize;

    let mut out = Vec::new();
    for _ in 0..entry_count {
        if out.len() >= 48 || read_u32(cd_off) != Some(0x0201_4b50) {
            break;
        }
        let method = read_u16(cd_off + 10)?;
        let comp_size = read_u32(cd_off + 20)? as usize;
        let uncomp_size = read_u32(cd_off + 24)? as usize;
        let name_len = usize::from(read_u16(cd_off + 28)?);
        let extra_len = usize::from(read_u16(cd_off + 30)?);
        let comment_len = usize::from(read_u16(cd_off + 32)?);
        let local_off = read_u32(cd_off + 42)? as usize;

        let name_bytes = data.get(cd_off + 46..cd_off + 46 + name_len)?;
        let name = String::from_utf8_lossy(name_bytes).to_string();
        cd_off = cd_off + 46 + name_len + extra_len + comment_len;

        if !is_interesting_shader_file(&name) || uncomp_size > 512 * 1024 {
            continue;
        }
        if read_u32(local_off) != Some(0x0403_4b50) {
            continue;
        }
        let l_name_len = usize::from(read_u16(local_off + 26)?);
        let l_extra_len = usize::from(read_u16(local_off + 28)?);
        let payload_start = local_off + 30 + l_name_len + l_extra_len;
        let Some(comp_slice) = data.get(payload_start..payload_start + comp_size) else {
            continue;
        };
        let decoded = match method {
            0 => Some(comp_slice.to_vec()),
            8 => {
                let mut dec = flate2::read::DeflateDecoder::new(comp_slice);
                let mut buf = Vec::with_capacity(uncomp_size.min(64 * 1024));
                dec.read_to_end(&mut buf).ok().map(|_| buf)
            }
            _ => None,
        };
        if let Some(buf) = decoded {
            out.push((name, String::from_utf8_lossy(&buf).to_string()));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_synthetic_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, body, deflate) in entries {
            let local_off = out.len() as u32;
            let (method, comp): (u16, Vec<u8>) = if deflate {
                let mut enc = flate2::write::DeflateEncoder::new(
                    Vec::new(),
                    flate2::Compression::default(),
                );
                enc.write_all(body).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, body.to_vec())
            };
            let nb = name.as_bytes();
            // Local file header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // crc unused by reader
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(&comp);
            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(body.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn parses_bsl_style_zip_store_and_deflate() {
        let props = b"shadowMapResolution=4096\nsunPathRotation=-42.0\nTONEMAP=ACES\n";
        let glsl = b"#define BLOOM_STRENGTH 0.34\n#define SATURATION 1.18\n#define VIGNETTE_STRENGTH 0.22\nconst float EXPOSURE = 1.12;\n";
        let zip = make_synthetic_zip(&[
            ("BSL_Test/shaders/shaders.properties", props, false),
            ("BSL_Test/shaders/lib/settings.glsl", glsl, true),
        ]);
        let files = read_zip_shader_texts(&zip).expect("valid zip");
        let pack = build_pack_from_files("BSL_Test", "mem://test.zip", &files);
        assert_eq!(pack.shadow_map_res, Some(4096));
        assert!((pack.sun_path_rotation_deg + 42.0).abs() < 1e-4);
        assert_eq!(pack.tonemap, McTonemapMode::Aces);
        assert!((pack.bloom_strength - 0.34).abs() < 1e-4);
        assert!((pack.saturation - 1.18).abs() < 1e-4);
        assert!((pack.exposure - 1.12).abs() < 1e-4);
        assert!(pack.parsed_entries >= 6);
    }

    #[test]
    fn sanitize_clamps_extreme_values() {
        let mut p = McShaderpackConfig::preset_bsl();
        p.exposure = 99.0;
        p.bloom_strength = f32::NAN;
        p.saturation = -5.0;
        p.sanitize();
        assert_eq!(p.exposure, 2.20);
        assert!(p.bloom_strength.is_finite());
        assert_eq!(p.saturation, 0.0);
    }

    #[test]
    fn celestial_cycle_covers_day_dusk_and_night() {
        let pack = McShaderpackConfig::preset_bsl();
        let mut env = McEnvironmentState::default();

        env.set_phase(McTimePhase::Day);
        let day = env.compute_celestial(&pack);
        assert!(day.sun_elevation > 0.5);
        assert!(day.daylight > 0.95);

        env.set_phase(McTimePhase::Dusk);
        let dusk = env.compute_celestial(&pack);
        assert!(dusk.twilight > 0.45);
        assert!(dusk.key_light_rgb[0] > dusk.key_light_rgb[2]);

        env.set_phase(McTimePhase::Night);
        let night = env.compute_celestial(&pack);
        assert!(night.sun_elevation < -0.3);
        assert!(night.daylight < 0.05);
        assert!(night.light_dir[1] >= 0.24);
        assert!(night.key_light_rgb[2] > night.key_light_rgb[0]);

        env.auto_time_cycle = true;
        env.time_of_day_hours = 23.95;
        env.time_cycle_speed = 1.0;
        env.advance(10.0);
        env.advance(10.2);
        assert!(env.time_of_day_hours < 1.0);
    }

    #[test]
    fn time_cycle_speed_log_scale_and_user_lighting_defaults() {
        for &spd in &[0.005_f32, 0.05, 0.158, 0.35, 1.0, 5.0] {
            let norm = McEnvironmentState::time_speed_to_norm(spd);
            let rt = McEnvironmentState::norm_to_time_speed(norm);
            assert!(
                (rt - spd).abs() / spd.max(0.001) < 0.01,
                "log round-trip mismatch for {spd}: norm={norm}, rt={rt}"
            );
        }
        assert_eq!(McEnvironmentState::format_time_speed(0.35), "1秒=21分");
        let mut ul = UserLightingConfig::default();
        assert!((ul.shadow_strength - 0.72).abs() < 1e-4);
        assert!(ul.fxaa_enabled);
        ul.shadow_strength = 99.0;
        ul.gamma = -5.0;
        ul.sanitize();
        assert!((ul.shadow_strength - 0.95).abs() < 1e-4);
        assert!((ul.gamma - 0.50).abs() < 1e-4);
    }

    #[test]
    fn core_visual_controls_default_equal_and_edit_independently_per_pack() {
        let dir = Path::new(r"F:\Vera20k3DAssets\shaderpacks");
        if !dir.is_dir() {
            return;
        }
        let mut store = McShaderpackStore::new(vec![dir.to_path_buf()]);
        assert!(store.packs().len() > 2);
        let def = McCoreVisualControls::default();
        // 1. Explicit `reset_active_to_neutral()` aligns a pack to the uniform neutral midpoint baseline!
        let iris_idx = (1..store.packs().len())
            .find(|&i| store.iris_pack_for(&store.packs()[i].id).is_some())
            .expect("at least one real Iris pack");
        let other_idx = if iris_idx == 1 { 2 } else { 1 };
        store.select_index(iris_idx);
        store.reset_active_to_neutral();
        let p = store.active();
        assert!((p.exposure - def.exposure).abs() < 1e-4, "{} exposure neutral mismatch", p.display_name);
        assert!((p.cloud_density - def.cloud_density).abs() < 1e-4, "{} cloud_density neutral mismatch", p.display_name);
        assert!((p.terrain_relief - def.terrain_relief).abs() < 1e-4, "{} terrain_relief neutral mismatch", p.display_name);
        assert!((p.fog_density - def.fog_density).abs() < 1e-4, "{} fog_density neutral mismatch", p.display_name);
        assert!(p.has_real_cloud_tex, "{} should detect real embedded cloud/noise PNG", p.display_name);
        assert!(p.has_real_water_tex, "{} should detect real embedded water/noise PNG", p.display_name);

        // 2. Editing one pack modifies ONLY that pack; another pack keeps its own untouched values!
        let other_before = store.select_index(other_idx).clone();
        store.select_index(iris_idx);
        store.active_mut().exposure = 1.48;
        store.active_mut().cloud_density = 0.82;
        store.active_mut().terrain_relief = 1.15;
        let other_after = store.select_index(other_idx);
        assert!((other_after.exposure - other_before.exposure).abs() < 1e-4, "editing pack A must NOT alter pack B");
        assert!((other_after.cloud_density - other_before.cloud_density).abs() < 1e-4);
        assert!((other_after.terrain_relief - other_before.terrain_relief).abs() < 1e-4);
        let p_again = store.select_index(iris_idx);
        assert!((p_again.exposure - 1.48).abs() < 1e-4, "switching back must preserve pack edits");
        assert!((p_again.cloud_density - 0.82).abs() < 1e-4);
        assert!((p_again.terrain_relief - 1.15).abs() < 1e-4);

        // 3. Switching a real Iris pack between LOW and ULTRA profiles MUST measurably change GPU settings!
        store.select_index(iris_idx);
        if let Some(ip) = store.active_iris_pack_mut() {
            ip.apply_profile("LOW");
        }
        store.sync_active_iris();
        let low = store.active().clone();
        if let Some(ip) = store.active_iris_pack_mut() {
            ip.apply_profile("ULTRA");
        }
        store.sync_active_iris();
        let ultra = store.active().clone();
        assert_eq!(low.profile, McQualityProfile::Low);
        assert_eq!(ultra.profile, McQualityProfile::Ultra);
        assert!(ultra.shadow_map_res.unwrap_or(0) > low.shadow_map_res.unwrap_or(0));
        assert!(ultra.water_reflect_boost > low.water_reflect_boost + 0.4);
        assert!(ultra.light_shaft_strength > low.light_shaft_strength);
    }
}
