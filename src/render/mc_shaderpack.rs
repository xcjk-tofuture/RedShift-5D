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
            Self::Storm => Self::Snow,
            Self::Snow => Self::Clear,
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
            terrain_relief: 0.45,
            last_advance_secs: None,
        }
    }
}

impl McEnvironmentState {
    pub fn sanitize(&mut self) {
        let finite = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.time_of_day_hours = finite(self.time_of_day_hours, 10.6).rem_euclid(24.0);
        self.time_cycle_speed = finite(self.time_cycle_speed, 0.35).clamp(0.05, 2.5);
        self.weather_intensity = finite(self.weather_intensity, 0.72).clamp(0.0, 1.0);
        self.puddle_strength = finite(self.puddle_strength, 0.88).clamp(0.0, 1.0);
        self.aurora_strength = finite(self.aurora_strength, 0.85).clamp(0.0, 1.0);
        self.milkyway_strength = finite(self.milkyway_strength, 0.90).clamp(0.0, 1.0);
        self.terrain_relief = finite(self.terrain_relief, 0.95).clamp(0.0, 1.5);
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

        // Color temperature progression (balanced moonlit silver-blue, never neon cobalt)
        let day_col = [1.0, 0.96, 0.90];
        let dusk_col = [1.0, 0.56, 0.28];
        let night_col = [0.72, 0.80, 0.94];
        let mut key_rgb = lerp3(night_col, day_col, daylight);
        key_rgb = lerp3(key_rgb, dusk_col, twilight * 0.85);

        let rain_dim = if matches!(self.weather, McWeatherKind::Rain | McWeatherKind::Storm) {
            self.weather_intensity
                * if self.weather == McWeatherKind::Storm {
                    0.56
                } else {
                    0.34
                }
        } else {
            0.0
        };
        let overcast_col = lerp3([0.36, 0.44, 0.58], [0.68, 0.75, 0.86], daylight);
        key_rgb = lerp3(key_rgb, overcast_col, rain_dim * 0.72);

        let night_lift = pack.night_brightness.clamp(0.4, 2.0);
        let key_strength = lerp(0.58 * night_lift, 1.18, daylight) * (1.0 - rain_dim * 0.42);
        let sky_ambient = lerp(0.40 * night_lift, 0.96, daylight) * pack.ambient_boost;

        // Atmospheric fog tint shifts vividly with time of day and weather
        let day_fog = pack.fog_color;
        let dusk_fog = [0.92, 0.58, 0.42];
        let night_fog = [0.09, 0.14, 0.26];
        let mut fog_tint = lerp3(night_fog, day_fog, daylight);
        fog_tint = lerp3(fog_tint, dusk_fog, twilight * 0.78);
        let storm_fog = lerp3([0.075, 0.105, 0.175], [0.28, 0.34, 0.44], daylight);
        fog_tint = lerp3(fog_tint, storm_fog, rain_dim * 0.85);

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
    /// Volumetric cloud layer altitude scale (`0.5..=2.0`).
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
    /// Foliage / tree leaf wind sway multiplier (`0.0..=2.0`).
    pub foliage_wind: f32,
    /// Weather system mode (Clear / Rain / Storm / Snow).
    pub weather: McWeatherKind,
    /// Weather intensity (`0.0..=1.0`).
    pub weather_intensity: f32,
    /// Authentic feature flags declared by the real shaderpack (never fabricate absent features).
    pub has_milkyway: bool,
    pub has_aurora: bool,
    pub has_meteors: bool,
    /// Distinct algorithmic rendering style ID (`0=off, 1=BSL, 2=Complementary, 3=Sildur/SDV, 4=SEUS/Bliss, 5=Photon, 6=Solas, 7=MakeUp`).
    pub style_code: u8,
    /// Moving 3D cloud shadows projected onto terrain, buildings & units (Photon / Bliss / SEUS / Solas / `#define CLOUD_SHADOWS`).
    pub cloud_shadows: bool,
    /// Shadow PCF penumbra filter width in shadow texels (`0.65` crisp .. `2.85` wide soft VPS).
    pub shadow_softness: f32,
    /// Quality profile (`Low` / `Medium` / `High` / `Ultra`).
    pub profile: McQualityProfile,
    /// Shadow map resolution (`1024` / `2048` / `4096`), dynamically wired to GPU shadow depth target!
    pub shadow_map_res: Option<u32>,
    /// Number of `#define` / property directives parsed from an external pack.
    pub parsed_entries: usize,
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
            foliage_wind: 0.0,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.0,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            style_code: 0,
            cloud_shadows: false,
            shadow_softness: 1.15,
            profile: McQualityProfile::High,
            shadow_map_res: None,
            parsed_entries: 0,
        }
    }

    /// BSL Shaders v8.2.09 (Capt Tatsu): soft warm daylight, glassy water, clean sky (no default milkyway/aurora/meteors).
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
            foliage_wind: 1.0,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            style_code: 1,
            cloud_shadows: false,
            shadow_softness: 2.35,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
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
            foliage_wind: 0.9,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: true,
            has_aurora: true,
            has_meteors: true,
            style_code: 2,
            cloud_shadows: false,
            shadow_softness: 0.92,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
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
            foliage_wind: 1.05,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: true,
            has_aurora: true,
            has_meteors: false,
            style_code: 5,
            cloud_shadows: true,
            shadow_softness: 1.48,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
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
            foliage_wind: 1.25,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            style_code: 3,
            cloud_shadows: false,
            shadow_softness: 1.95,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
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
            foliage_wind: 1.15,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.65,
            has_milkyway: false,
            has_aurora: false,
            has_meteors: false,
            style_code: 4,
            cloud_shadows: true,
            shadow_softness: 2.65,
            profile: McQualityProfile::High,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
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
        self.cloud_height = finite(self.cloud_height, 1.0).clamp(0.5, 2.0);
        self.cloud_speed = finite(self.cloud_speed, 1.0).clamp(0.0, 2.5);
        self.star_brightness = finite(self.star_brightness, 1.0).clamp(0.0, 2.0);
        self.night_brightness = finite(self.night_brightness, 1.0).clamp(0.4, 2.0);
        self.water_reflect_boost = finite(self.water_reflect_boost, 1.40).clamp(0.50, 2.0);
        self.water_wave_freq = finite(self.water_wave_freq, 1.0).clamp(0.35, 2.8);
        self.water_wave_amp = finite(self.water_wave_amp, 1.0).clamp(0.2, 2.4);
        self.water_wave_speed = finite(self.water_wave_speed, 1.0).clamp(0.2, 2.6);
        self.water_caustics = finite(self.water_caustics, 1.0).clamp(0.0, 2.5);
        self.foliage_wind = finite(self.foliage_wind, 1.0).clamp(0.0, 2.0);
        self.weather_intensity = finite(self.weather_intensity, 0.70).clamp(0.0, 1.0);
        self.shadow_softness = finite(self.shadow_softness, 1.70).clamp(0.55, 3.0);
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

    /// Pack algorithmic style ID passed to WGSL shaders:
    /// `0=off, 1=BSL, 2=Complementary, 3=Sildur/SDV, 4=SEUS/Bliss, 5=Photon, 6=Solas, 7=MakeUp`.
    /// Uses `self.style_code` directly so imported `.zip` packs NEVER fall back to BSL!
    pub fn style_id(&self) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        if self.style_code > 0 {
            return f32::from(self.style_code);
        }
        match self.id.as_str() {
            "bsl" => 1.0,
            "complementary" => 2.0,
            "sildurs" => 3.0,
            "seus" => 4.0,
            "photon" => 5.0,
            _ => 1.0,
        }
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

    /// Sync real Iris shaderpack options (`profile.*` + user toggles/sliders) into the
    /// live engine config so every change inside `F8` immediately drives 3D clouds, water
    /// wave count/height/reflections/caustics, bloom, fog, light shafts, wind, and grading.
    pub fn sync_from_iris(&mut self, ip: &crate::render::iris_pack::IrisPack) {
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
            }
            None
        };
        let parse_f32 = |keys: &[&str]| -> Option<f32> {
            for k in keys {
                if let Some(opt) = ip.options.get(*k)
                    && let Ok(n) = opt.current_value.parse::<f32>()
                {
                    return Some(n);
                }
            }
            None
        };

        // Sky, clouds, stars & night brightness
        if let Some(on) = parse_bool(&["CLOUDS", "VOLUMETRIC_CLOUDS", "CLOUD_SHADOWS", "REALISTIC_CLOUDS"]) {
            self.cloud_density = if on { self.cloud_density.max(0.55) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["CLOUD_AMOUNT", "CLOUD_DENSITY", "CLOUD_COVERAGE", "CLOUD_THICKNESS"]) {
            self.cloud_density = if v > 1.5 { (v / 100.0).clamp(0.0, 1.0) } else { v.clamp(0.0, 1.0) };
        }
        if let Some(q) = parse_f32(&["CLOUD_QUALITY", "CLOUD_STYLE"]) {
            if q <= 0.0 && ip.options.contains_key("CLOUD_QUALITY") {
                self.cloud_density = 0.0;
            } else if q > 0.0 {
                self.cloud_density = (0.35 + q * 0.18).clamp(0.35, 0.95);
            }
        }
        if let Some(v) = parse_f32(&["CLOUD_HEIGHT", "CLOUD_ALT1", "CLOUD_ALT2"]) {
            self.cloud_height = if v > 10.0 { (v / 180.0).clamp(0.5, 2.0) } else { v.clamp(0.5, 2.0) };
        }
        if let Some(v) = parse_f32(&["CLOUD_SPEED"]) {
            self.cloud_speed = v.clamp(0.0, 2.5);
        }
        if let Some(on) = parse_bool(&["STARS"]) {
            self.star_brightness = if on { self.star_brightness.max(1.0) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["STAR_BRIGHTNESS", "CUSTOM_SKY_BRIGHTNESS"]) {
            self.star_brightness = v.clamp(0.0, 2.0);
        }
        if let Some(v) = parse_f32(&["NIGHT_BRIGHT", "NIGHT_BRIGHTNESS", "MINLIGHT"]) {
            self.night_brightness = if v > 2.5 { (v * 0.25).clamp(0.4, 2.0) } else { v.clamp(0.4, 2.0) };
        }

        // Bloom & Light Shafts / VL
        if let Some(on) = parse_bool(&["BLOOM"]) {
            self.bloom_enabled = on;
        }
        if let Some(v) = parse_f32(&["BLOOM_STRENGTH", "BLOOM_STRENGTH_OVERWORLD", "BLOOM_INTENSITY", "BLOOM_AMOUNT", "BLOOM_CONTRAST"]) {
            self.bloom_strength = (v * 0.35).clamp(0.0, 0.65);
        }
        if let Some(on) = parse_bool(&["VL", "LIGHT_SHAFT", "LIGHT_SHAFTS", "VOLUMETRIC_LIGHT", "CREPUSCULAR_RAYS", "BLOOMY_FOG"]) {
            self.light_shafts_enabled = on;
        }
        if let Some(v) = parse_f32(&["LIGHT_SHAFT_STRENGTH", "VL_INTENSITY", "LIGHTSHAFT_QUALI_DEFINE"]) {
            self.light_shaft_strength = if v > 1.5 { (0.14 + v * 0.06).clamp(0.0, 0.55) } else { v.clamp(0.0, 0.55) };
        }

        // Atmosphere / Fog
        if let Some(on) = parse_bool(&["FOG", "BORDER_FOG", "ATMOSPHERIC_FOG"]) {
            self.fog_density = if on { self.fog_density.max(0.08) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["OVERWORLD_FOG_INTENSITY", "FOG_DENSITY", "FOG_DENSITY_NIGHT", "FOG_DENSITY_WEATHER", "FOG_MULT"]) {
            self.fog_density = (v * 0.12).clamp(0.0, 0.35);
        }

        // Water reflection, waves, ripple frequency & caustics
        if let Some(on) = parse_bool(&["REFLECTION", "ENVIRONMENT_REFLECTIONS", "WATER_REFLECTIONS", "SSR"]) {
            self.water_reflect_boost = if on { self.water_reflect_boost.max(1.38) } else { 0.62 };
        }
        if let Some(v) = parse_f32(&["WATER_REFLECT_QUALITY", "REFLECTION_QUALITY", "REFLECTION_SKY_FALLOFF"]) {
            self.water_reflect_boost = (0.72 + v * 0.28).clamp(0.5, 2.0);
        }
        if let Some(on) = parse_bool(&["WATER_WAVES", "WATER_WAVE", "WAVING_WATER", "WATER_PARALLAX", "WATER_NORMALS"]) {
            self.water_wave_amp = if on { self.water_wave_amp.max(1.0) } else { 0.22 };
        }
        if let Some(v) = parse_f32(&["WATER_WAVE_HEIGHT", "WATER_WAVES_HEIGHT_VARIATION", "WATER_WAVE_STRENGTH", "WATER_BUMP", "WATER_BUMP_BIG", "WAVE_HEIGHT", "WATER_NORMAL_BUMP"]) {
            self.water_wave_amp = v.clamp(0.2, 2.4);
        }
        if let Some(v) = parse_f32(&["WATER_WAVE_FREQUENCY", "WATER_WAVE_SCALE", "WATER_WAVE_SIZE", "WATER_WAVE_DENSITY", "WAVE_SIZE"]) {
            self.water_wave_freq = v.clamp(0.35, 2.8);
        }
        if let Some(v) = parse_f32(&["WATER_WAVE_SPEED", "WATER_SPEED", "WAVE_SPEED"]) {
            self.water_wave_speed = v.clamp(0.2, 2.6);
        }
        if let Some(on) = parse_bool(&["WATER_CAUSTICS", "CAUSTICS", "UNDERWATER_CAUSTICS"]) {
            self.water_caustics = if on { self.water_caustics.max(1.1) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["WATER_CAUSTICS_INTENSITY", "WATER_CAUSTICS_STRENGTH", "WATER_CAUSTICS_BRIGHTNESS", "CAUSTICS_STRENGTH"]) {
            self.water_caustics = v.clamp(0.0, 2.5);
        }

        // Foliage wind
        if let Some(on) = parse_bool(&["WAVING_LEAVES", "WAVING_PLANTS", "WAVING_GRASS", "WIND"]) {
            self.foliage_wind = if on { self.foliage_wind.max(0.95) } else { 0.0 };
        }
        if let Some(v) = parse_f32(&["WAVING_SPEED", "WIND_STRENGTH"]) {
            self.foliage_wind = v.clamp(0.0, 2.0);
        }

        // Grading & sharpen
        if let Some(v) = parse_f32(&["EXPOSURE", "T_EXPOSURE", "AUTO_EXPOSURE_BIAS"]) {
            self.exposure = v.clamp(0.45, 2.2);
        }
        if let Some(v) = parse_f32(&["SATURATION", "T_SATURATION"]) {
            self.saturation = v.clamp(0.4, 1.8);
        }
        if let Some(v) = parse_f32(&["CONTRAST", "T_CONTRAST"]) {
            self.contrast = v.clamp(0.65, 1.65);
        }
        if let Some(v) = parse_f32(&["VIBRANCE", "T_VIBRANCE"]) {
            self.vibrance = (v - 1.0).clamp(-0.5, 0.65);
        }
        if let Some(v) = parse_f32(&["SHARPENING", "IMAGE_SHARPENING", "CAS_INTENSITY", "SHARPEN_STRENGTH"]) {
            self.sharpen_strength = if v > 1.5 { (v * 0.05).clamp(0.0, 0.65) } else { v.clamp(0.0, 0.65) };
        }

        // Authentic sky wonder gating: ONLY enable what the real pack actually defines!
        if let Some(on) = parse_bool(&["AURORA", "AURORAS", "NORTHERN_LIGHTS"]) {
            self.has_aurora = on;
        }
        if let Some(on) = parse_bool(&["GALAXY", "MILKY_WAY", "MILKYWAY"]) {
            self.has_milkyway = on;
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
        let mut store = Self {
            packs: builtin_presets(),
            iris_packs: HashMap::new(),
            active_index: 1, // Default: BSL v8.2.09
            env: McEnvironmentState::default(),
            roots,
            last_poll_secs: -10.0,
            last_dir_sig: 0,
        };
        store.reload_external();
        store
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

    pub fn select_index(&mut self, index: usize) -> &McShaderpackConfig {
        if index < self.packs.len() {
            self.active_index = index;
            self.sync_active_iris();
        }
        self.active()
    }

    /// Pull the currently selected real Iris pack's options into the live `McShaderpackConfig`.
    pub fn sync_active_iris(&mut self) {
        let Some(p) = self.packs.get_mut(self.active_index) else {
            return;
        };
        if let Some(ip) = self.iris_packs.get(&p.id) {
            p.sync_from_iris(ip);
        }
    }

    pub fn reset_active(&mut self) {
        let id = self.active().id.clone();
        if id == "off" {
            *self.active_mut() = McShaderpackConfig::preset_off();
        } else {
            self.reload_external();
        }
    }

    pub fn packs(&self) -> &[McShaderpackConfig] {
        &self.packs
    }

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
                // Prefer the first real localized (`zh_CN.lang`) pack if present, else first loaded pack.
                self.packs
                    .iter()
                    .position(|p| {
                        self.iris_packs
                            .get(&p.id)
                            .is_some_and(|ip| ip.has_zh_cn())
                    })
                    .unwrap_or(1.min(self.packs.len().saturating_sub(1)))
            });
        self.last_dir_sig = compute_roots_signature(&self.roots);
    }
}

fn builtin_presets() -> Vec<McShaderpackConfig> {
    // Only keep "Off (Vanilla)" as built-in; all shaderpacks must be real `.zip` / folder
    // packs loaded from `shaderpacks/` (with no fabricated fake presets).
    vec![McShaderpackConfig::preset_off()]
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

fn infer_base_preset(name_hint: &str) -> McShaderpackConfig {
    let lower = name_hint.to_ascii_lowercase();
    if lower.contains("photon") {
        McShaderpackConfig::preset_photon()
    } else if lower.contains("complementary") || lower.contains("reimagined") || lower.contains("unbound") {
        McShaderpackConfig::preset_complementary()
    } else if lower.contains("solas") {
        let mut p = McShaderpackConfig::preset_photon();
        p.style_code = 6;
        p.cloud_shadows = true;
        p.shadow_softness = 2.05;
        p.has_aurora = true;
        p.has_milkyway = true;
        p.has_meteors = true;
        p.saturation = 1.18;
        p.light_shaft_strength = 0.28;
        p.fog_density = 0.11;
        p.fog_color = [0.64, 0.78, 0.96];
        p
    } else if lower.contains("bliss") {
        let mut p = McShaderpackConfig::preset_seus();
        p.style_code = 4;
        p.cloud_shadows = true;
        p.shadow_softness = 2.75;
        p.fog_density = 0.14;
        p.fog_color = [0.74, 0.82, 0.92];
        p.cloud_density = 0.70;
        p
    } else if lower.contains("makeup") || lower.contains("ultrafast") {
        let mut p = McShaderpackConfig::preset_complementary();
        p.style_code = 7;
        p.cloud_shadows = false;
        p.shadow_softness = 0.78;
        p.has_aurora = false;
        p.has_milkyway = false;
        p.has_meteors = false;
        p.fog_density = 0.05;
        p.sharpen_strength = 0.40;
        p
    } else if lower.contains("sildur") || lower.contains("vibrant") || lower.contains("superduper") {
        McShaderpackConfig::preset_sildurs()
    } else if lower.contains("seus") || lower.contains("ptgi") || lower.contains("renewed") {
        McShaderpackConfig::preset_seus()
    } else {
        McShaderpackConfig::preset_bsl()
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
    let mut pack = infer_base_preset(stem);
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
}
