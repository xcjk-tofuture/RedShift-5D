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
    /// Enhanced water Fresnel / planar mirror reflection multiplier (`0.5..=2.0`).
    pub water_reflect_boost: f32,
    /// Foliage / tree leaf wind sway multiplier (`0.0..=2.0`).
    pub foliage_wind: f32,
    /// Weather system mode (Clear / Rain / Storm / Snow).
    pub weather: McWeatherKind,
    /// Weather intensity (`0.0..=1.0`).
    pub weather_intensity: f32,
    /// Metadata extracted from the pack (e.g. shadow map resolution).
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
            water_reflect_boost: 1.0,
            foliage_wind: 0.0,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.0,
            shadow_map_res: None,
            parsed_entries: 0,
        }
    }

    /// BSL v8.x style: HD crisp daylight, volumetric clouds, glassy water, cool shadows & warm sun.
    pub fn preset_bsl() -> Self {
        Self {
            id: "bsl".into(),
            display_name: "BSL v8.x (柔光通透)".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Bsl,
            exposure: 1.12,
            contrast: 1.12,
            saturation: 1.14,
            vibrance: 0.18,
            shadow_tint: [0.94, 0.98, 1.06],
            highlight_tint: [1.05, 1.01, 0.94],
            bloom_enabled: true,
            bloom_strength: 0.24,
            bloom_threshold: 0.76,
            bloom_radius: 1.35,
            light_shafts_enabled: true,
            light_shaft_strength: 0.20,
            fog_density: 0.10,
            fog_color: [0.74, 0.84, 0.96],
            sun_glow: 0.28,
            sun_path_rotation_deg: -40.0,
            vignette_strength: 0.14,
            sharpen_strength: 0.34,
            ambient_boost: 1.06,
            cloud_density: 0.58,
            water_reflect_boost: 1.40,
            foliage_wind: 1.0,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.70,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
        }
    }

    /// Complementary style: ultra-crisp HD readability, clean ACES curve, glassy water.
    pub fn preset_complementary() -> Self {
        Self {
            id: "complementary".into(),
            display_name: "Complementary (高清锐利)".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Aces,
            exposure: 1.18,
            contrast: 1.16,
            saturation: 1.16,
            vibrance: 0.14,
            shadow_tint: [0.95, 0.99, 1.04],
            highlight_tint: [1.04, 1.01, 0.96],
            bloom_enabled: true,
            bloom_strength: 0.18,
            bloom_threshold: 0.82,
            bloom_radius: 1.15,
            light_shafts_enabled: true,
            light_shaft_strength: 0.16,
            fog_density: 0.06,
            fog_color: [0.70, 0.83, 0.98],
            sun_glow: 0.24,
            sun_path_rotation_deg: -30.0,
            vignette_strength: 0.09,
            sharpen_strength: 0.42,
            ambient_boost: 1.08,
            cloud_density: 0.50,
            water_reflect_boost: 1.50,
            foliage_wind: 0.9,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.70,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
        }
    }

    /// Sildur's Vibrant style: warm golden sun, rich saturation, strong godrays.
    pub fn preset_sildurs() -> Self {
        Self {
            id: "sildurs".into(),
            display_name: "Sildur's Vibrant (浓郁鲜艳)".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Reinhard,
            exposure: 1.18,
            contrast: 1.14,
            saturation: 1.30,
            vibrance: 0.26,
            shadow_tint: [0.92, 0.95, 1.07],
            highlight_tint: [1.09, 1.00, 0.87],
            bloom_enabled: true,
            bloom_strength: 0.34,
            bloom_threshold: 0.70,
            bloom_radius: 1.60,
            light_shafts_enabled: true,
            light_shaft_strength: 0.30,
            fog_density: 0.13,
            fog_color: [0.84, 0.82, 0.90],
            sun_glow: 0.40,
            sun_path_rotation_deg: -45.0,
            vignette_strength: 0.18,
            sharpen_strength: 0.24,
            ambient_boost: 1.07,
            cloud_density: 0.64,
            water_reflect_boost: 1.55,
            foliage_wind: 1.25,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.70,
            shadow_map_res: Some(2048),
            parsed_entries: 0,
        }
    }

    /// SEUS Renewed style: cinematic contrast, deep shadows, Uncharted2 tone map.
    pub fn preset_seus() -> Self {
        Self {
            id: "seus".into(),
            display_name: "SEUS Renewed (电影写实)".into(),
            source: "builtin".into(),
            enabled: true,
            tonemap: McTonemapMode::Uncharted2,
            exposure: 1.24,
            contrast: 1.22,
            saturation: 1.08,
            vibrance: 0.14,
            shadow_tint: [0.90, 0.95, 1.04],
            highlight_tint: [1.06, 1.00, 0.91],
            bloom_enabled: true,
            bloom_strength: 0.22,
            bloom_threshold: 0.78,
            bloom_radius: 1.45,
            light_shafts_enabled: true,
            light_shaft_strength: 0.26,
            fog_density: 0.11,
            fog_color: [0.68, 0.78, 0.92],
            sun_glow: 0.34,
            sun_path_rotation_deg: -35.0,
            vignette_strength: 0.22,
            sharpen_strength: 0.32,
            ambient_boost: 1.00,
            cloud_density: 0.68,
            water_reflect_boost: 1.65,
            foliage_wind: 1.15,
            weather: McWeatherKind::Clear,
            weather_intensity: 0.75,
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
        self.water_reflect_boost = finite(self.water_reflect_boost, 1.40).clamp(0.50, 2.0);
        self.foliage_wind = finite(self.foliage_wind, 1.0).clamp(0.0, 2.0);
        self.weather_intensity = finite(self.weather_intensity, 0.70).clamp(0.0, 1.0);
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
    active_index: usize,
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
            active_index: 1, // Default: BSL v8.x
            roots,
            last_poll_secs: -10.0,
            last_dir_sig: 0,
        };
        store.reload_external();
        store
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
        }
        self.active()
    }

    pub fn reset_active(&mut self) {
        let id = self.active().id.clone();
        match id.as_str() {
            "off" => *self.active_mut() = McShaderpackConfig::preset_off(),
            "bsl" => *self.active_mut() = McShaderpackConfig::preset_bsl(),
            "complementary" => *self.active_mut() = McShaderpackConfig::preset_complementary(),
            "sildurs" => *self.active_mut() = McShaderpackConfig::preset_sildurs(),
            "seus" => *self.active_mut() = McShaderpackConfig::preset_seus(),
            _ => self.reload_external(),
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
                let parsed = if path.is_dir() && path.join("shaders").is_dir() {
                    parse_shaderpack_dir(&path)
                } else if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                {
                    parse_shaderpack_zip(&path)
                } else {
                    None
                };
                if let Some(mut pack) = parsed {
                    pack.sanitize();
                    if !seen_ids.contains_key(&pack.id) {
                        log::info!(
                            "Imported MC shaderpack '{}' from {} ({} directives, tonemap={})",
                            pack.display_name,
                            pack.source,
                            pack.parsed_entries,
                            pack.tonemap.label()
                        );
                        seen_ids.insert(pack.id.clone(), true);
                        packs.push(pack);
                    }
                }
            }
        }
        self.packs = packs;
        self.active_index = self
            .packs
            .iter()
            .position(|p| p.id == active_id)
            .unwrap_or(1.min(self.packs.len().saturating_sub(1)));
        self.last_dir_sig = compute_roots_signature(&self.roots);
    }
}

fn builtin_presets() -> Vec<McShaderpackConfig> {
    vec![
        McShaderpackConfig::preset_off(),
        McShaderpackConfig::preset_bsl(),
        McShaderpackConfig::preset_complementary(),
        McShaderpackConfig::preset_sildurs(),
        McShaderpackConfig::preset_seus(),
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

fn infer_base_preset(name_hint: &str) -> McShaderpackConfig {
    let lower = name_hint.to_ascii_lowercase();
    if lower.contains("complementary") || lower.contains("reimagined") || lower.contains("unbound") {
        McShaderpackConfig::preset_complementary()
    } else if lower.contains("sildur") || lower.contains("vibrant") {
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
        } else if let Some(rest) = line.strip_prefix("const float ") {
            let clean = rest.split("//").next().unwrap_or("").trim().trim_end_matches(';');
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
                pack.shadow_map_res = Some(n.clamp(256.0, 8192.0) as u32);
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
}
