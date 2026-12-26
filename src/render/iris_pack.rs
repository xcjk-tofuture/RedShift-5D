//! Real Iris / OptiFine shaderpack archive loader, `shaders.properties` menu
//! builder, `lang/*.lang` localizer, recursive GLSL preprocessor, pass
//! discoverer, and standard Iris uniform ABI (`Project Viewpoint`-style bridge).
//!
//! Unlike hardcoded preset approximations, this module reads the *actual* files
//! inside an unmodified `.zip` or extracted folder under `shaderpacks/`:
//!   - `shaders/shaders.properties` (profiles, screens, sliders, buffer flags)
//!   - `shaders/lang/zh_CN.lang` & `shaders/lang/en_US.lang` (real labels)
//!   - `shaders/*.vsh`, `*.fsh`, `*.glsl` (`#include`, `#define`, options,
//!     `DRAWBUFFERS` / `RENDERTARGETS` declarations)
//!
//! No invented options or fabricated visual features are added for a loaded pack.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use bytemuck::{Pod, Zeroable};

/// Exact Iris / OptiFine standard uniform block ready to bind for compiled passes.
/// All matrices are column-major 4x4 `f32` arrays, 16-byte aligned.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct IrisUniforms {
    /// x = viewWidth, y = viewHeight, z = aspectRatio, w = near
    pub viewport: [f32; 4],
    /// x = far, y = frameTime, z = frameTimeCounter, w = frameCounter (f32)
    pub timing: [f32; 4],
    /// x = worldTime (0..24000), y = worldDay, z = sunAngle (0..1), w = shadowAngle (0..1)
    pub world_clock: [f32; 4],
    /// x = moonPhase (0..7), y = rainStrength (0..1), z = wetness (0..1), w = thunderStrength (0..1)
    pub climate: [f32; 4],
    /// View-space sun position vector.
    pub sun_position: [f32; 4],
    /// View-space moon position vector.
    pub moon_position: [f32; 4],
    /// View-space shadow light position vector.
    pub shadow_light_position: [f32; 4],
    /// View-space up vector.
    pub up_position: [f32; 4],
    /// World camera position.
    pub camera_position: [f32; 4],
    /// Previous frame world camera position.
    pub previous_camera_position: [f32; 4],
    pub gbuffer_model_view: [[f32; 4]; 4],
    pub gbuffer_model_view_inverse: [[f32; 4]; 4],
    pub gbuffer_projection: [[f32; 4]; 4],
    pub gbuffer_projection_inverse: [[f32; 4]; 4],
    pub gbuffer_previous_model_view: [[f32; 4]; 4],
    pub gbuffer_previous_projection: [[f32; 4]; 4],
    pub shadow_model_view: [[f32; 4]; 4],
    pub shadow_projection: [[f32; 4]; 4],
}

impl Default for IrisUniforms {
    fn default() -> Self {
        let id = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        Self {
            viewport: [1280.0, 720.0, 16.0 / 9.0, 0.05],
            timing: [256.0, 0.016, 0.0, 0.0],
            world_clock: [6000.0, 0.0, 0.25, 0.25],
            climate: [0.0, 0.0, 0.0, 0.0],
            sun_position: [0.0, 100.0, 0.0, 1.0],
            moon_position: [0.0, -100.0, 0.0, 1.0],
            shadow_light_position: [0.0, 100.0, 0.0, 1.0],
            up_position: [0.0, 1.0, 0.0, 0.0],
            camera_position: [0.0, 0.0, 0.0, 1.0],
            previous_camera_position: [0.0, 0.0, 0.0, 1.0],
            gbuffer_model_view: id,
            gbuffer_model_view_inverse: id,
            gbuffer_projection: id,
            gbuffer_projection_inverse: id,
            gbuffer_previous_model_view: id,
            gbuffer_previous_projection: id,
            shadow_model_view: id,
            shadow_projection: id,
        }
    }
}

/// Real option discovered directly in a pack's GLSL `#define` / `const` declarations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrisOptionDef {
    pub name: String,
    pub label: String,
    pub comment: Option<String>,
    pub default_value: String,
    pub current_value: String,
    pub allowed_values: Vec<String>,
    pub is_toggle: bool,
    pub is_slider: bool,
}

impl IrisOptionDef {
    pub fn display_value(&self, lang: &HashMap<String, String>) -> String {
        let key = format!("value.{}.{}", self.name, self.current_value);
        if let Some(lbl) = lang.get(&key) {
            return lbl.clone();
        }
        if self.is_toggle {
            return if self.current_value == "true" || self.current_value == "1" {
                "开".to_string()
            } else {
                "关".to_string()
            };
        }
        self.current_value.clone()
    }

    pub fn cycle_next(&mut self) {
        if self.is_toggle {
            self.current_value = if self.current_value == "true" || self.current_value == "1" {
                "false".to_string()
            } else {
                "true".to_string()
            };
            return;
        }
        if self.allowed_values.len() > 1 {
            let idx = self
                .allowed_values
                .iter()
                .position(|v| v == &self.current_value)
                .unwrap_or(0);
            self.current_value = self.allowed_values[(idx + 1) % self.allowed_values.len()].clone();
        }
    }

    pub fn cycle_prev(&mut self) {
        if self.is_toggle {
            self.cycle_next();
            return;
        }
        if self.allowed_values.len() > 1 {
            let idx = self
                .allowed_values
                .iter()
                .position(|v| v == &self.current_value)
                .unwrap_or(0);
            let prev = if idx == 0 {
                self.allowed_values.len() - 1
            } else {
                idx - 1
            };
            self.current_value = self.allowed_values[prev].clone();
        }
    }

    /// Snap an option with discrete `allowed_values` to normalized slider progress `[0, 1]`.
    pub fn set_by_norm(&mut self, norm: f32) {
        if self.allowed_values.len() <= 1 {
            return;
        }
        let max_idx = self.allowed_values.len() - 1;
        let idx = (norm.clamp(0.0, 1.0) * max_idx as f32).round() as usize;
        self.current_value = self.allowed_values[idx.min(max_idx)].clone();
    }

    /// Normalized position `[0, 1]` inside `allowed_values` for slider rendering.
    pub fn norm_pos(&self) -> f32 {
        if self.allowed_values.len() <= 1 {
            return 0.0;
        }
        let idx = self
            .allowed_values
            .iter()
            .position(|v| v == &self.current_value)
            .unwrap_or(0);
        idx as f32 / (self.allowed_values.len() - 1) as f32
    }
}

/// Real profile defined inside `shaders.properties` (`profile.LOW`, `profile.HIGH`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrisProfile {
    pub name: String,
    pub label: String,
    pub overrides: BTreeMap<String, String>,
}

/// Real menu screen/category parsed from `screen` / `screen.<NAME>` entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrisScreen {
    pub name: String,
    pub label: String,
    /// Items may be option names, `[SUBSCREEN]`, or `<profile>` / `<empty>`.
    pub entries: Vec<String>,
}

/// Stage kind for a discovered shader program pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrisPassKind {
    Setup,
    Prepare,
    Shadow,
    GBuffers,
    Deferred,
    Composite,
    Final,
}

/// Single discovered program pass inside an unmodified Iris `.zip` / folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrisProgramPass {
    pub name: String,
    pub kind: IrisPassKind,
    pub vsh_path: Option<String>,
    pub fsh_path: Option<String>,
    pub draw_buffers: Vec<u8>,
    pub glsl_version: Option<u32>,
    /// Exact legacy/unsupported GLSL constructs detected in preprocessed source.
    pub compat_notes: Vec<String>,
}

/// Parsed, self-contained representation of a real unmodified Iris/OptiFine shaderpack.
#[derive(Debug, Clone)]
pub struct IrisPack {
    pub id: String,
    pub name: String,
    pub source_path: String,
    /// Normalized virtual paths relative to `shaders/` (e.g. `composite.fsh`, `lib/settings.glsl`).
    pub files: BTreeMap<String, String>,
    pub lang: HashMap<String, String>,
    pub profiles: Vec<IrisProfile>,
    pub active_profile: Option<String>,
    pub screens: BTreeMap<String, IrisScreen>,
    pub root_screen_entries: Vec<String>,
    pub sliders: HashSet<String>,
    pub options: BTreeMap<String, IrisOptionDef>,
    pub passes: Vec<IrisProgramPass>,
    pub colortex_formats: BTreeMap<u8, String>,
    /// `texture.*` entries declared in `shaders.properties` (e.g. `texture.noise -> tex/noise.png`).
    pub custom_textures: BTreeMap<String, String>,
    /// Binary `.png` texture assets embedded under `shaders/` (e.g. `tex/noise.png`, `textures/clouds.png`).
    pub binary_textures: BTreeMap<String, Vec<u8>>,
    /// `variable.*` custom uniform declarations declared in `shaders.properties`.
    pub custom_variables: Vec<(String, String)>,
}

/// Entry displayed inside a real `shaders.properties` screen / subscreen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrisMenuEntry {
    /// Subscreen button (`[SKY]` -> `screen_name = "SKY"`, `label = lang["screen.SKY"]`).
    Subscreen { name: String, label: String },
    /// Real option defined in the pack's GLSL files (`#define NAME ...`).
    Option(String),
}

impl IrisPack {
    /// Load a real unmodified `.zip` shaderpack file.
    pub fn load_zip(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let stem = path.file_stem()?.to_string_lossy().to_string();
        let (files, binary_textures) = read_zip_all_shader_assets(&bytes)?;
        if files.is_empty() {
            return None;
        }
        let mut pack = Self::from_virtual_files(&stem, &path.to_string_lossy(), files);
        pack.binary_textures = binary_textures;
        Some(pack)
    }

    /// Load an extracted shaderpack folder containing `shaders/`.
    pub fn load_dir(dir: &Path) -> Option<Self> {
        let shaders_dir = dir.join("shaders");
        if !shaders_dir.is_dir() {
            return None;
        }
        let stem = dir.file_name()?.to_string_lossy().to_string();
        let mut files = BTreeMap::new();
        let mut binary_textures = BTreeMap::new();
        collect_shader_dir(&shaders_dir, &shaders_dir, &mut files, &mut binary_textures, 0);
        if files.is_empty() {
            return None;
        }
        let mut pack = Self::from_virtual_files(&stem, &dir.to_string_lossy(), files);
        pack.binary_textures = binary_textures;
        Some(pack)
    }

    /// Construct a full `IrisPack` from normalized virtual files under `shaders/`.
    pub fn from_virtual_files(
        name: &str,
        source_path: &str,
        files: BTreeMap<String, String>,
    ) -> Self {
        let mut lang = HashMap::new();
        // Load English first, then overlay Simplified Chinese if the pack provides it.
        if let Some(en) = find_file_ci(&files, "lang/en_us.lang") {
            parse_lang_file(en, &mut lang);
        }
        if let Some(zh) = find_file_ci(&files, "lang/zh_cn.lang") {
            parse_lang_file(zh, &mut lang);
        }

        let mut options = BTreeMap::new();
        let mut colortex_formats = BTreeMap::new();
        for (rel, text) in &files {
            let lower = rel.to_ascii_lowercase();
            if lower.ends_with(".glsl")
                || lower.ends_with(".fsh")
                || lower.ends_with(".vsh")
                || lower.ends_with(".settings")
            {
                extract_glsl_options(text, &lang, &mut options, &mut colortex_formats);
            }
        }

        let mut profiles = Vec::new();
        let mut screens = BTreeMap::new();
        let mut root_screen_entries = Vec::new();
        let mut sliders = HashSet::new();
        let mut custom_textures = BTreeMap::new();
        let mut custom_variables = Vec::new();
        if let Some(props) = find_file_ci(&files, "shaders.properties") {
            parse_shaders_properties(
                props,
                &lang,
                &mut profiles,
                &mut screens,
                &mut root_screen_entries,
                &mut sliders,
                &mut custom_textures,
                &mut custom_variables,
            );
        }
        for (k, opt) in &mut options {
            if sliders.contains(k) {
                opt.is_slider = true;
            }
        }

        let mut pack = Self {
            id: format!("iris:{}", name.to_ascii_lowercase()),
            name: name.to_string(),
            source_path: source_path.to_string(),
            files,
            lang,
            profiles,
            active_profile: None,
            screens,
            root_screen_entries,
            sliders,
            options,
            passes: Vec::new(),
            colortex_formats,
            custom_textures,
            binary_textures: BTreeMap::new(),
            custom_variables,
        };

        // Pick default profile (`HIGH` if present, else first defined).
        if let Some(default_prof) = pack
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case("HIGH"))
            .or_else(|| pack.profiles.first())
            .map(|p| p.name.clone())
        {
            pack.apply_profile(&default_prof);
        }
        pack.discover_and_audit_passes();
        pack
    }

    /// Return raw PNG bytes of the pack's own noise texture declared by `texture.noise`
    /// in `shaders.properties` (or any embedded `noise*.png` under `shaders/`).
    pub fn noise_texture_png(&self) -> Option<&[u8]> {
        if let Some(decl) = self.custom_textures.get("noise") {
            let rel = normalize_virtual_path(decl.split_whitespace().next().unwrap_or(decl));
            if let Some(bytes) = self.binary_textures.get(&rel) {
                return Some(bytes.as_slice());
            }
            for (k, v) in &self.binary_textures {
                if k.eq_ignore_ascii_case(&rel) || k.to_ascii_lowercase().ends_with(&rel.to_ascii_lowercase()) {
                    return Some(v.as_slice());
                }
            }
        }
        self.binary_textures
            .iter()
            .find(|(k, _)| {
                let kl = k.to_ascii_lowercase();
                kl.contains("noise") && !kl.contains("blue")
            })
            .map(|(_, v)| v.as_slice())
    }

    /// Return the pack's real cloud texture PNG (`clouds_natural*.png`, `clouds.png`,
    /// `cloud-water.png`, or fallback to the pack's own `noise.png`/`noises.png`).
    pub fn cloud_texture_png(&self) -> Option<(&str, &[u8])> {
        let pick = |pred: fn(&str) -> bool| -> Option<(&str, &[u8])> {
            self.binary_textures
                .iter()
                .find(|(k, _)| pred(&k.to_ascii_lowercase()))
                .map(|(k, v)| (k.as_str(), v.as_slice()))
        };
        pick(|k| k.contains("clouds_natural"))
            .or_else(|| pick(|k| k.ends_with("/clouds.png") || k == "clouds.png"))
            .or_else(|| pick(|k| k.contains("cloud-water") || k.contains("cloud_water")))
            .or_else(|| pick(|k| k.contains("cloud") && !k.contains("blocky")))
            .or_else(|| pick(|k| k.contains("cloud")))
            .or_else(|| pick(|k| k.contains("noise") && !k.contains("blue")))
    }

    /// Return the pack's real water texture PNG (`water_*_RG*.png` normal map, `cloud-water.png`,
    /// or the pack's own `noise.png`/`noises.png`), plus `is_rg_normal = true` when the PNG
    /// encodes a two-channel tangent-space wave normal map.
    pub fn water_texture_png(&self) -> Option<(&str, &[u8], bool)> {
        let pick = |pred: fn(&str) -> bool| -> Option<(&str, &[u8])> {
            self.binary_textures
                .iter()
                .find(|(k, _)| pred(&k.to_ascii_lowercase()))
                .map(|(k, v)| (k.as_str(), v.as_slice()))
        };
        if let Some((k, b)) = pick(|k| k.contains("water") && (k.contains("_rg_") || k.contains("normal"))) {
            return Some((k, b, true));
        }
        if let Some((k, b)) = pick(|k| k.contains("cloud-water") || k.contains("cloud_water") || k.contains("water")) {
            return Some((k, b, false));
        }
        pick(|k| k.contains("noise") && !k.contains("blue")).map(|(k, b)| (k, b, false))
    }

    /// Return the pack's real night-sky galaxy / Milky Way PNG (`milkyWay.png`, `galaxy.png`, etc.).
    pub fn galaxy_texture_png(&self) -> Option<(&str, &[u8])> {
        self.binary_textures
            .iter()
            .find(|(k, _)| {
                let kl = k.to_ascii_lowercase();
                kl.contains("milkyway") || kl.contains("milky_way") || kl.contains("galaxy") || kl.contains("nebula")
            })
            .map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    /// Evaluate `#if`/`#ifdef`/`#elif`/`#else`/`#endif` across the pack's overworld
    /// configuration & color GLSL files using the currently active profile/options,
    /// returning every active `#define` and `const` value directly from the pack's own code.
    pub fn collect_active_overworld_symbols(&self) -> HashMap<String, String> {
        let mut syms = self.active_defines();
        syms.insert("OVERWORLD".into(), "1".into());
        let locked: HashSet<String> = self.options.keys().cloned().collect();

        // Sort deterministic: settings/config/world0 first, then color/sky/cloud/water/shadow files.
        let mut paths: Vec<&String> = self
            .files
            .keys()
            .filter(|rel| {
                let low = rel.to_ascii_lowercase();
                if !(low.ends_with(".glsl") || low.ends_with(".fsh") || low.ends_with(".settings")) {
                    return false;
                }
                if low.contains("world-1")
                    || low.contains("world1/")
                    || low.contains("nether")
                    || low.contains("/end")
                    || low.contains("_end")
                {
                    return false;
                }
                low.contains("setting")
                    || low.contains("config")
                    || low.contains("common")
                    || low.contains("world0/world")
                    || low.contains("color")
                    || low.contains("sky")
                    || low.contains("cloud")
                    || low.contains("water")
                    || low.contains("shadow")
                    || low.contains("fog")
                    || low.contains("tonemap")
                    || low.contains("atmosphere")
            })
            .collect();
        paths.sort_by_key(|p| {
            let low = p.to_ascii_lowercase();
            let prio = if low.contains("setting") || low.contains("config") || low.contains("world0/world") {
                0
            } else if low.contains("common") {
                1
            } else {
                2
            };
            (prio, low)
        });

        for rel in paths {
            let Some(text) = self.files.get(rel) else {
                continue;
            };
            let mut cond_stack: Vec<(bool, bool, bool)> = Vec::new();
            let is_active = |s: &Vec<(bool, bool, bool)>| s.iter().all(|x| x.1);
            for raw_line in text.lines() {
                let trimmed = raw_line.trim();
                let pp_head = trimmed.split("//").next().unwrap_or("").trim();
                if let Some(rest) = pp_head
                    .strip_prefix("#ifdef")
                    .filter(|r| r.starts_with(char::is_whitespace))
                {
                    let sym = rest.split_whitespace().next().unwrap_or("");
                    let parent = is_active(&cond_stack);
                    let taken = parent && syms.contains_key(sym);
                    cond_stack.push((parent, taken, taken));
                    continue;
                }
                if let Some(rest) = pp_head
                    .strip_prefix("#ifndef")
                    .filter(|r| r.starts_with(char::is_whitespace))
                {
                    let sym = rest.split_whitespace().next().unwrap_or("");
                    let parent = is_active(&cond_stack);
                    let taken = parent && !syms.contains_key(sym);
                    cond_stack.push((parent, taken, taken));
                    continue;
                }
                if let Some(rest) = pp_head
                    .strip_prefix("#if")
                    .filter(|r| r.starts_with(char::is_whitespace) || r.starts_with('('))
                {
                    let parent = is_active(&cond_stack);
                    let taken = parent && eval_pp_expr(rest, &syms);
                    cond_stack.push((parent, taken, taken));
                    continue;
                }
                if let Some(rest) = pp_head
                    .strip_prefix("#elif")
                    .filter(|r| r.starts_with(char::is_whitespace) || r.starts_with('('))
                {
                    if let Some(top) = cond_stack.last_mut() {
                        if top.0 && !top.2 {
                            let taken = eval_pp_expr(rest, &syms);
                            top.1 = taken;
                            top.2 = taken;
                        } else {
                            top.1 = false;
                        }
                    }
                    continue;
                }
                if pp_head == "#else" {
                    if let Some(top) = cond_stack.last_mut() {
                        if top.0 && !top.2 {
                            top.1 = true;
                            top.2 = true;
                        } else {
                            top.1 = false;
                        }
                    }
                    continue;
                }
                if pp_head == "#endif" {
                    cond_stack.pop();
                    continue;
                }
                if !is_active(&cond_stack) {
                    continue;
                }
                if let Some(rest) = pp_head.strip_prefix("#define ") {
                    let rest = rest.trim();
                    let mut it = rest.splitn(2, char::is_whitespace);
                    let Some(k) = it.next() else {
                        continue;
                    };
                    if k.is_empty() || k.contains('(') || locked.contains(k) {
                        continue;
                    }
                    let v = it.next().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("1");
                    syms.entry(k.to_string()).or_insert_with(|| v.to_string());
                } else if let Some(rest) = pp_head
                    .strip_prefix("const float ")
                    .or_else(|| pp_head.strip_prefix("const int "))
                    .or_else(|| pp_head.strip_prefix("const vec3 "))
                {
                    let clean = rest.trim_end_matches(';').trim();
                    if let Some((name, val)) = clean.split_once('=') {
                        let k = name.trim();
                        if !k.is_empty() && !locked.contains(k) {
                            syms.entry(k.to_string()).or_insert_with(|| val.trim().to_string());
                        }
                    }
                }
            }
        }
        syms
    }

    /// Apply one of the pack's real `profile.*` entries from `shaders.properties`.
    pub fn apply_profile(&mut self, profile_name: &str) -> bool {
        let Some(prof) = self
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(profile_name))
            .cloned()
        else {
            return false;
        };
        for opt in self.options.values_mut() {
            opt.current_value = opt.default_value.clone();
        }
        for (k, v) in &prof.overrides {
            if let Some(opt) = self.options.get_mut(k) {
                opt.current_value = v.clone();
            } else {
                self.options.insert(
                    k.clone(),
                    IrisOptionDef {
                        name: k.clone(),
                        label: self
                            .lang
                            .get(&format!("option.{k}"))
                            .cloned()
                            .unwrap_or_else(|| k.clone()),
                        comment: self.lang.get(&format!("option.{k}.comment")).cloned(),
                        default_value: v.clone(),
                        current_value: v.clone(),
                        allowed_values: Vec::new(),
                        is_toggle: v == "true" || v == "false",
                        is_slider: self.sliders.contains(k),
                    },
                );
            }
        }
        self.active_profile = Some(prof.name);
        true
    }

    /// Cycle to the next real profile defined by `shaders.properties`.
    pub fn cycle_profile(&mut self) -> Option<String> {
        if self.profiles.is_empty() {
            return None;
        }
        let next_idx = self
            .active_profile
            .as_deref()
            .and_then(|cur| self.profiles.iter().position(|p| p.name == cur))
            .map_or(0, |i| (i + 1) % self.profiles.len());
        let name = self.profiles[next_idx].name.clone();
        self.apply_profile(&name);
        Some(name)
    }

    /// Active define table injected into GLSL preprocessing.
    pub fn active_defines(&self) -> HashMap<String, String> {
        let mut defs = HashMap::new();
        // Standard Iris / OptiFine environment defines
        defs.insert("MC_VERSION".into(), "12101".into());
        defs.insert("MC_OS_WINDOWS".into(), "1".into());
        defs.insert("IS_IRIS".into(), "1".into());
        defs.insert("MC_NORMAL_MAP".into(), "1".into());
        defs.insert("MC_SPECULAR_MAP".into(), "1".into());
        for (k, opt) in &self.options {
            if opt.is_toggle {
                if opt.current_value == "true" || opt.current_value == "1" {
                    defs.insert(k.clone(), "1".into());
                }
            } else {
                defs.insert(k.clone(), opt.current_value.clone());
            }
        }
        defs
    }

    /// Preprocess a shader file with recursive `#include`, `#define`, `#if`/`#ifdef`/`#else`/`#endif`.
    pub fn preprocess_shader(&self, rel_path: &str) -> Option<String> {
        let mut active_defs = self.active_defines();
        // Options managed by `self.options` / active `profile.*` must not be clobbered
        // when `#include`d settings files contain default `#define` lines.
        let locked: HashSet<String> = self.options.keys().cloned().collect();
        let mut visited = HashSet::new();
        let mut out = String::new();
        self.preprocess_recursive(rel_path, &mut active_defs, &locked, &mut visited, &mut out, 0)?;
        Some(out)
    }

    fn preprocess_recursive(
        &self,
        rel_path: &str,
        defs: &mut HashMap<String, String>,
        locked: &HashSet<String>,
        visited: &mut HashSet<String>,
        out: &mut String,
        depth: usize,
    ) -> Option<()> {
        if depth > 24 {
            return Some(());
        }
        let norm = normalize_virtual_path(rel_path);
        let text = find_file_ci(&self.files, &norm)?;
        if !visited.insert(norm.clone()) {
            return Some(());
        }
        let dir = norm.rsplit_once('/').map_or("", |(d, _)| d);
        // Stack of (parent_active, branch_active, branch_already_taken)
        let mut cond_stack: Vec<(bool, bool, bool)> = Vec::new();
        let is_active = |s: &Vec<(bool, bool, bool)>| s.iter().all(|x| x.1);

        for line in text.lines() {
            let trimmed = line.trim();
            // Strip inline `//` comments when checking preprocessor control keywords
            // so `#else // foo` and `#endif // bar` are matched cleanly.
            let pp_head = trimmed.split("//").next().unwrap_or("").trim();
            if let Some(rest) = pp_head.strip_prefix("#ifdef").filter(|r| r.starts_with(char::is_whitespace)) {
                let sym = rest.split_whitespace().next().unwrap_or("");
                let parent = is_active(&cond_stack);
                let taken = parent && defs.contains_key(sym);
                cond_stack.push((parent, taken, taken));
                continue;
            }
            if let Some(rest) = pp_head.strip_prefix("#ifndef").filter(|r| r.starts_with(char::is_whitespace)) {
                let sym = rest.split_whitespace().next().unwrap_or("");
                let parent = is_active(&cond_stack);
                let taken = parent && !defs.contains_key(sym);
                cond_stack.push((parent, taken, taken));
                continue;
            }
            if let Some(rest) = pp_head.strip_prefix("#if").filter(|r| {
                r.starts_with(char::is_whitespace) || r.starts_with('(')
            }) {
                let parent = is_active(&cond_stack);
                let taken = parent && eval_pp_expr(rest, defs);
                cond_stack.push((parent, taken, taken));
                continue;
            }
            if let Some(rest) = pp_head.strip_prefix("#elif").filter(|r| {
                r.starts_with(char::is_whitespace) || r.starts_with('(')
            }) {
                if let Some(top) = cond_stack.last_mut() {
                    if top.0 && !top.2 {
                        let taken = eval_pp_expr(rest, defs);
                        top.1 = taken;
                        top.2 = taken;
                    } else {
                        top.1 = false;
                    }
                }
                continue;
            }
            if pp_head == "#else" {
                if let Some(top) = cond_stack.last_mut() {
                    if top.0 && !top.2 {
                        top.1 = true;
                        top.2 = true;
                    } else {
                        top.1 = false;
                    }
                }
                continue;
            }
            if pp_head == "#endif" {
                cond_stack.pop();
                continue;
            }
            if !is_active(&cond_stack) {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#include ") {
                let inc = rest
                    .split("//")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim_matches('<')
                    .trim_matches('>');
                let target = if let Some(abs) = inc.strip_prefix('/') {
                    abs.strip_prefix("shaders/").unwrap_or(abs).to_string()
                } else if dir.is_empty() {
                    inc.to_string()
                } else {
                    format!("{dir}/{inc}")
                };
                self.preprocess_recursive(&target, defs, locked, visited, out, depth + 1);
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#define ") {
                let clean = rest.split("//").next().unwrap_or("").trim();
                let mut parts = clean.splitn(2, char::is_whitespace);
                let key = parts.next().unwrap_or("");
                if !key.is_empty() && !key.contains('(') && !locked.contains(key) {
                    let val = parts.next().unwrap_or("1").trim();
                    defs.insert(key.to_string(), val.to_string());
                }
            } else if let Some(rest) = trimmed.strip_prefix("#undef ") {
                let key = rest.split_whitespace().next().unwrap_or("");
                if !locked.contains(key) {
                    defs.remove(key);
                }
            }
            out.push_str(line);
            out.push('\n');
        }
        visited.remove(&norm);
        Some(())
    }

    /// Discover all real Overworld passes (`shaders/` root and `shaders/world0/`)
    /// and honestly record any legacy/OpenGL-only constructs needing translation.
    pub fn discover_and_audit_passes(&mut self) {
        let mut by_name: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
        for rel in self.files.keys() {
            let lower = rel.to_ascii_lowercase();
            // Accept both root-level `shaders/<pass>.{vsh,fsh}` and Overworld `shaders/world0/<pass>.{vsh,fsh}`.
            let file_name = if !lower.contains('/') {
                lower.as_str()
            } else if let Some(rest) = lower.strip_prefix("world0/")
                && !rest.contains('/')
            {
                rest
            } else {
                continue;
            };
            let (stem, is_vsh) = if let Some(s) = file_name.strip_suffix(".vsh") {
                (s, true)
            } else if let Some(s) = file_name.strip_suffix(".fsh") {
                (s, false)
            } else {
                continue;
            };
            if classify_pass(stem).is_none() {
                continue;
            }
            let entry = by_name.entry(stem.to_string()).or_insert((None, None));
            let is_world0 = lower.starts_with("world0/");
            if is_vsh {
                if entry.0.is_none() || is_world0 {
                    entry.0 = Some(rel.clone());
                }
            } else if entry.1.is_none() || is_world0 {
                entry.1 = Some(rel.clone());
            }
        }
        let mut passes = Vec::new();
        for (name, (vsh_path, fsh_path)) in by_name {
            let Some(kind) = classify_pass(&name) else {
                continue;
            };
            let mut draw_buffers = Vec::new();
            let mut glsl_version = None;
            let mut compat_notes = BTreeSet::new();
            if let Some(ref fsh) = fsh_path
                && let Some(src) = self.preprocess_shader(fsh)
            {
                draw_buffers = parse_draw_buffers(&src);
                glsl_version = parse_glsl_version(&src);
                audit_glsl_compat(&src, &mut compat_notes);
            }
            if let Some(ref vsh) = vsh_path
                && let Some(src) = self.preprocess_shader(vsh)
            {
                if glsl_version.is_none() {
                    glsl_version = parse_glsl_version(&src);
                }
                audit_glsl_compat(&src, &mut compat_notes);
            }
            passes.push(IrisProgramPass {
                name,
                kind,
                vsh_path,
                fsh_path,
                draw_buffers,
                glsl_version,
                compat_notes: compat_notes.into_iter().collect(),
            });
        }
        self.passes = passes;
    }

    /// Return ordered interactive entries (subscreens + real options) for a screen.
    pub fn visible_entries(&self, screen_name: Option<&str>) -> Vec<IrisMenuEntry> {
        let entries = match screen_name {
            None => &self.root_screen_entries,
            Some(s) => match self.screens.get(s) {
                Some(scr) => &scr.entries,
                None => &self.root_screen_entries,
            },
        };
        let mut out = Vec::new();
        for e in entries {
            if e == "<empty>" || e == "<profile>" {
                continue;
            }
            if let Some(sub) = e.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                let label = self
                    .screens
                    .get(sub)
                    .map(|s| s.label.clone())
                    .or_else(|| self.lang.get(&format!("screen.{sub}")).cloned())
                    .unwrap_or_else(|| sub.to_string());
                out.push(IrisMenuEntry::Subscreen {
                    name: sub.to_string(),
                    label,
                });
                continue;
            }
            if self.options.contains_key(e) {
                out.push(IrisMenuEntry::Option(e.clone()));
            }
        }
        if out.is_empty() && screen_name.is_none() {
            out.extend(self.options.keys().take(48).cloned().map(IrisMenuEntry::Option));
        }
        out
    }

    /// Return ordered visible option names for the root screen (or a named subscreen).
    pub fn visible_options(&self, screen_name: Option<&str>) -> Vec<String> {
        let entries = match screen_name {
            None => &self.root_screen_entries,
            Some(s) => match self.screens.get(s) {
                Some(scr) => &scr.entries,
                None => &self.root_screen_entries,
            },
        };
        let mut out = Vec::new();
        for e in entries {
            if e == "<empty>" || e == "<profile>" || e.starts_with('[') {
                continue;
            }
            if self.options.contains_key(e) {
                out.push(e.clone());
            }
        }
        if out.is_empty() && screen_name.is_none() {
            // Fall back to alphabetical discovered options so packs without `screen=` still work.
            out.extend(self.options.keys().take(24).cloned());
        }
        out
    }

    /// Return `true` if this real pack ships an official Simplified Chinese `zh_CN.lang`.
    pub fn has_zh_cn(&self) -> bool {
        self.files
            .keys()
            .any(|k| k.to_ascii_lowercase().ends_with("zh_cn.lang"))
    }

    /// Human-readable one-line summary for the `F8` panel header.
    pub fn summary_line(&self) -> String {
        let prof = self.active_profile.as_deref().unwrap_or("默认");
        format!(
            "{} 文件 · {} pass · {} 选项 · 档位 {}",
            self.files.len(),
            self.passes.len(),
            self.options.len(),
            prof
        )
    }
}

fn classify_pass(stem: &str) -> Option<IrisPassKind> {
    if stem.starts_with("setup") {
        Some(IrisPassKind::Setup)
    } else if stem.starts_with("prepare") {
        Some(IrisPassKind::Prepare)
    } else if stem == "shadow" || stem.starts_with("shadow_") || stem.starts_with("shadowcomp") {
        Some(IrisPassKind::Shadow)
    } else if stem.starts_with("gbuffers_") || stem.starts_with("dh_") {
        Some(IrisPassKind::GBuffers)
    } else if stem.starts_with("deferred") {
        Some(IrisPassKind::Deferred)
    } else if stem.starts_with("composite") {
        Some(IrisPassKind::Composite)
    } else if stem == "final" {
        Some(IrisPassKind::Final)
    } else {
        None
    }
}

fn normalize_virtual_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn find_file_ci<'a>(files: &'a BTreeMap<String, String>, target: &str) -> Option<&'a str> {
    if let Some(v) = files.get(target) {
        return Some(v.as_str());
    }
    let lower = target.to_ascii_lowercase();
    files
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase() == lower)
        .map(|(_, v)| v.as_str())
}

fn parse_lang_file(text: &str, out: &mut HashMap<String, String>) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
}

fn parse_shaders_properties(
    text: &str,
    lang: &HashMap<String, String>,
    profiles: &mut Vec<IrisProfile>,
    screens: &mut BTreeMap<String, IrisScreen>,
    root_entries: &mut Vec<String>,
    sliders: &mut HashSet<String>,
    custom_textures: &mut BTreeMap<String, String>,
    custom_variables: &mut Vec<(String, String)>,
) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Store raw profile token lists first so `profile.LOW=profile.MINIMUM ...` inheritance resolves in order.
    let mut raw_profiles: Vec<(String, Vec<String>)> = Vec::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let k = key.trim();
        let v = val.trim();
        if let Some(prof_name) = k.strip_prefix("profile.") {
            raw_profiles.push((
                prof_name.to_string(),
                v.split_whitespace().map(String::from).collect(),
            ));
        } else if k == "screen" {
            *root_entries = v.split_whitespace().map(String::from).collect();
        } else if let Some(scr_name) = k.strip_prefix("screen.") {
            if scr_name.contains('.') {
                continue;
            }
            let label = lang
                .get(&format!("screen.{scr_name}"))
                .cloned()
                .unwrap_or_else(|| scr_name.to_string());
            screens.insert(
                scr_name.to_string(),
                IrisScreen {
                    name: scr_name.to_string(),
                    label,
                    entries: v.split_whitespace().map(String::from).collect(),
                },
            );
        } else if k == "sliders" {
            for tok in v.split_whitespace() {
                sliders.insert(tok.to_string());
            }
        } else if let Some(tex_key) = k.strip_prefix("texture.") {
            if !v.is_empty() {
                custom_textures.insert(tex_key.to_string(), v.to_string());
            }
        } else if k.starts_with("variable.") {
            custom_variables.push((k.to_string(), v.to_string()));
        }
    }

    let raw_map: HashMap<String, Vec<String>> = raw_profiles
        .iter()
        .map(|(n, toks)| (n.to_ascii_lowercase(), toks.clone()))
        .collect();
    for (prof_name, _) in raw_profiles {
        let mut overrides = BTreeMap::new();
        let mut visiting = HashSet::new();
        resolve_profile_tokens(&prof_name, &raw_map, &mut visiting, &mut overrides);
        let label = lang
            .get(&format!("profile.{prof_name}"))
            .cloned()
            .unwrap_or_else(|| prof_name.clone());
        profiles.push(IrisProfile {
            name: prof_name,
            label,
            overrides,
        });
    }
}

fn resolve_profile_tokens(
    prof_name: &str,
    raw_map: &HashMap<String, Vec<String>>,
    visiting: &mut HashSet<String>,
    overrides: &mut BTreeMap<String, String>,
) {
    let key = prof_name.to_ascii_lowercase();
    if !visiting.insert(key.clone()) {
        return;
    }
    if let Some(tokens) = raw_map.get(&key) {
        for tok in tokens {
            if let Some(parent) = tok.strip_prefix("profile.") {
                resolve_profile_tokens(parent, raw_map, visiting, overrides);
            } else if let Some((ok, ov)) = tok.split_once('=') {
                overrides.insert(ok.trim().to_string(), ov.trim().to_string());
            } else if let Some(disabled) = tok.strip_prefix('!') {
                overrides.insert(disabled.trim().to_string(), "false".to_string());
            } else {
                overrides.insert(tok.trim().to_string(), "true".to_string());
            }
        }
    }
    visiting.remove(&key);
}

fn extract_glsl_options(
    text: &str,
    lang: &HashMap<String, String>,
    options: &mut BTreeMap<String, IrisOptionDef>,
    colortex_formats: &mut BTreeMap<u8, String>,
) {
    for raw in text.lines() {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("#define ") {
            let (code, comment) = match rest.split_once("//") {
                Some((c, cm)) => (c.trim(), Some(cm.trim())),
                None => (rest.trim(), None),
            };
            let mut parts = code.split_whitespace();
            let Some(name) = parts.next() else {
                continue;
            };
            if name.contains('(') || !is_option_ident(name) {
                continue;
            }
            let val_opt = parts.next();
            let allowed = comment
                .and_then(parse_bracket_values)
                .unwrap_or_default();
            if allowed.is_empty() && !lang.contains_key(&format!("option.{name}")) {
                continue;
            }
            let (default_value, is_toggle) = match val_opt {
                None => ("true".to_string(), true),
                Some(v) => (v.to_string(), allowed.is_empty() && (v == "true" || v == "false")),
            };
            options.entry(name.to_string()).or_insert_with(|| IrisOptionDef {
                name: name.to_string(),
                label: lang
                    .get(&format!("option.{name}"))
                    .cloned()
                    .unwrap_or_else(|| name.to_string()),
                comment: lang.get(&format!("option.{name}.comment")).cloned(),
                current_value: default_value.clone(),
                default_value,
                allowed_values: allowed,
                is_toggle,
                is_slider: false,
            });
        } else if let Some(rest) = trimmed.strip_prefix("const int colortex") {
            // e.g. `const int colortex0Format = RGBA16F;`
            let clean = rest.split("//").next().unwrap_or("").trim().trim_end_matches(';');
            if let Some((lhs, rhs)) = clean.split_once('=')
                && let Some(idx_str) = lhs.trim().strip_suffix("Format")
                && let Ok(idx) = idx_str.parse::<u8>()
            {
                colortex_formats.insert(idx, rhs.trim().to_string());
            }
        }
    }
}

fn is_option_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !s.starts_with("MC_")
        && !s.starts_with("IS_")
        && !s.starts_with("GL_")
}

fn parse_bracket_values(comment: &str) -> Option<Vec<String>> {
    let start = comment.find('[')?;
    let end = comment[start + 1..].find(']')?;
    let inner = &comment[start + 1..start + 1 + end];
    let vals: Vec<String> = inner.split_whitespace().map(String::from).collect();
    (!vals.is_empty()).then_some(vals)
}

fn eval_pp_expr(expr: &str, defs: &HashMap<String, String>) -> bool {
    let e = expr.split("//").next().unwrap_or("").trim();
    let mut parser = PpExprParser {
        src: e.as_bytes(),
        pos: 0,
        defs,
    };
    parser.parse_or() != 0
}

struct PpExprParser<'a> {
    src: &'a [u8],
    pos: usize,
    defs: &'a HashMap<String, String>,
}

impl<'a> PpExprParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn consume(&mut self, s: &str) -> bool {
        self.skip_ws();
        if self.src[self.pos..].starts_with(s.as_bytes()) {
            self.pos += s.len();
            true
        } else {
            false
        }
    }

    fn parse_ident(&mut self) -> String {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.src.len()
            && (self.src[self.pos].is_ascii_alphanumeric() || self.src[self.pos] == b'_')
        {
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.src[start..self.pos]).into_owned()
    }

    fn parse_or(&mut self) -> i64 {
        let mut lhs = self.parse_and();
        while self.consume("||") {
            let rhs = self.parse_and();
            lhs = i64::from(lhs != 0 || rhs != 0);
        }
        lhs
    }

    fn parse_and(&mut self) -> i64 {
        let mut lhs = self.parse_eq();
        while self.consume("&&") {
            let rhs = self.parse_eq();
            lhs = i64::from(lhs != 0 && rhs != 0);
        }
        lhs
    }

    fn parse_eq(&mut self) -> i64 {
        let mut lhs = self.parse_cmp();
        loop {
            if self.consume("==") {
                let rhs = self.parse_cmp();
                lhs = i64::from(lhs == rhs);
            } else if self.consume("!=") {
                let rhs = self.parse_cmp();
                lhs = i64::from(lhs != rhs);
            } else {
                break;
            }
        }
        lhs
    }

    fn parse_cmp(&mut self) -> i64 {
        let mut lhs = self.parse_add();
        loop {
            if self.consume(">=") {
                let rhs = self.parse_add();
                lhs = i64::from(lhs >= rhs);
            } else if self.consume("<=") {
                let rhs = self.parse_add();
                lhs = i64::from(lhs <= rhs);
            } else if self.consume(">") {
                let rhs = self.parse_add();
                lhs = i64::from(lhs > rhs);
            } else if self.consume("<") {
                let rhs = self.parse_add();
                lhs = i64::from(lhs < rhs);
            } else {
                break;
            }
        }
        lhs
    }

    fn parse_add(&mut self) -> i64 {
        let mut lhs = self.parse_mul();
        loop {
            if self.consume("+") {
                lhs = lhs.saturating_add(self.parse_mul());
            } else if self.consume("-") {
                lhs = lhs.saturating_sub(self.parse_mul());
            } else {
                break;
            }
        }
        lhs
    }

    fn parse_mul(&mut self) -> i64 {
        let mut lhs = self.parse_unary();
        loop {
            if self.consume("*") {
                lhs = lhs.saturating_mul(self.parse_unary());
            } else if self.consume("/") {
                let rhs = self.parse_unary();
                lhs = if rhs != 0 { lhs / rhs } else { 0 };
            } else {
                break;
            }
        }
        lhs
    }

    fn parse_unary(&mut self) -> i64 {
        self.skip_ws();
        if self.src.get(self.pos) == Some(&b'!')
            && self.src.get(self.pos + 1) != Some(&b'=')
        {
            self.pos += 1;
            return i64::from(self.parse_unary() == 0);
        }
        if self.consume("-") {
            return -self.parse_unary();
        }
        if self.consume("+") {
            return self.parse_unary();
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> i64 {
        self.skip_ws();
        if self.consume("(") {
            let v = self.parse_or();
            let _ = self.consume(")");
            return v;
        }
        let ident = self.parse_ident();
        if ident.is_empty() {
            // Skip unexpected character to guarantee progress.
            if self.pos < self.src.len() {
                self.pos += 1;
            }
            return 0;
        }
        if ident == "defined" {
            self.skip_ws();
            if self.consume("(") {
                let sym = self.parse_ident();
                let _ = self.consume(")");
                return i64::from(self.defs.contains_key(&sym));
            }
            let sym = self.parse_ident();
            return i64::from(self.defs.contains_key(&sym));
        }
        if ident.eq_ignore_ascii_case("true") {
            return 1;
        }
        if ident.eq_ignore_ascii_case("false") {
            return 0;
        }
        if let Ok(n) = ident.parse::<i64>() {
            return n;
        }
        if let Some(val) = self.defs.get(&ident) {
            return parse_pp_value(val);
        }
        // Handle decimal literals like `1.0` where `parse_ident` stopped at `.`.
        if self.src.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let frac = self.parse_ident();
            let full = format!("{ident}.{frac}");
            if let Ok(f) = full.parse::<f64>() {
                return if f != 0.0 { 1 } else { 0 };
            }
        }
        0
    }
}

fn parse_pp_value(val: &str) -> i64 {
    let t = val.trim();
    if t.eq_ignore_ascii_case("true") {
        return 1;
    }
    if t.eq_ignore_ascii_case("false") || t.is_empty() {
        return 0;
    }
    if let Ok(n) = t.parse::<i64>() {
        return n;
    }
    if let Ok(f) = t.parse::<f64>() {
        return if f != 0.0 { (f * 1000.0) as i64 } else { 0 };
    }
    1
}

fn parse_draw_buffers(src: &str) -> Vec<u8> {
    for line in src.lines() {
        if let Some(pos) = line.find("DRAWBUFFERS:") {
            let digits = &line[pos + 12..];
            return digits
                .bytes()
                .take_while(|b| b.is_ascii_digit())
                .map(|b| b - b'0')
                .collect();
        }
        if let Some(pos) = line.find("RENDERTARGETS:") {
            let list = &line[pos + 14..];
            let mut out = Vec::new();
            for tok in list.split(['*', '/']).next().unwrap_or("").split(',') {
                if let Ok(n) = tok.trim().parse::<u8>() {
                    out.push(n);
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    vec![0]
}

fn parse_glsl_version(src: &str) -> Option<u32> {
    for line in src.lines() {
        if let Some(rest) = line.trim().strip_prefix("#version ") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

fn audit_glsl_compat(src: &str, notes: &mut BTreeSet<String>) {
    if src.contains("compatibility") {
        notes.insert("GLSL compatibility profile".into());
    }
    if src.contains("gl_FragData") {
        notes.insert("gl_FragData[] (需转 MRT out)".into());
    }
    if src.contains("gl_FragColor") {
        notes.insert("gl_FragColor (需转 out vec4)".into());
    }
    if src.contains("texture2D(") || src.contains("texture2DLod(") {
        notes.insert("texture2D/Lod (需转 texture/textureLod)".into());
    }
    if src.contains("varying ") || src.contains("attribute ") {
        notes.insert("varying/attribute (需转 in/out)".into());
    }
    if src.contains("sampler2DShadow") {
        notes.insert("sampler2DShadow (需转 texture_depth_2d)".into());
    }
    if src.contains("image2D") || src.contains("imageStore") {
        notes.insert("imageLoad/Store (需转 storage texture)".into());
    }
    if src.contains("gl_ModelView") || src.contains("gl_ProjectionMatrix") {
        notes.insert("legacy gl_*Matrix (需映射 IrisUniforms)".into());
    }
}

fn collect_shader_dir(
    root: &Path,
    cur: &Path,
    out: &mut BTreeMap<String, String>,
    bin_out: &mut BTreeMap<String, Vec<u8>>,
    depth: usize,
) {
    if depth > 6 || out.len() >= 2048 {
        return;
    }
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_shader_dir(root, &p, out, bin_out, depth + 1);
        } else if let Ok(rel) = p.strip_prefix(root) {
            let rel_s = normalize_virtual_path(&rel.to_string_lossy());
            let low = rel_s.to_ascii_lowercase();
            if is_text_shader_entry(&rel_s)
                && entry.metadata().is_ok_and(|m| m.len() <= 1024 * 1024)
                && let Ok(text) = fs::read_to_string(&p)
            {
                out.insert(rel_s, text);
            } else if low.ends_with(".png")
                && bin_out.len() < 32
                && entry.metadata().is_ok_and(|m| m.len() <= 4 * 1024 * 1024)
                && let Ok(bytes) = fs::read(&p)
            {
                bin_out.insert(rel_s, bytes);
            }
        }
    }
}

fn is_text_shader_entry(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".vsh")
        || lower.ends_with(".fsh")
        || lower.ends_with(".gsh")
        || lower.ends_with(".glsl")
        || lower.ends_with(".properties")
        || lower.ends_with(".lang")
        || lower.ends_with(".settings")
}

/// Read every text file and embedded `.png` texture under `shaders/` from an unmodified ZIP (`STORE` + `DEFLATE`).
fn read_zip_all_shader_assets(
    data: &[u8],
) -> Option<(BTreeMap<String, String>, BTreeMap<String, Vec<u8>>)> {
    use flate2::read::DeflateDecoder;
    if data.len() < 22 {
        return None;
    }
    let search_start = data.len().saturating_sub(65_557);
    let mut eocd = None;
    for i in (search_start..=data.len() - 22).rev() {
        if data[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            eocd = Some(i);
            break;
        }
    }
    let eocd = eocd?;
    let total_entries = u16::from_le_bytes([data[eocd + 10], data[eocd + 11]]) as usize;
    let cd_offset =
        u32::from_le_bytes([data[eocd + 16], data[eocd + 17], data[eocd + 18], data[eocd + 19]])
            as usize;
    let mut files = BTreeMap::new();
    let mut binary_textures = BTreeMap::new();
    let mut off = cd_offset;
    for _ in 0..total_entries.min(2048) {
        if off + 46 > data.len() || data[off..off + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let method = u16::from_le_bytes([data[off + 10], data[off + 11]]);
        let comp_size =
            u32::from_le_bytes([data[off + 20], data[off + 21], data[off + 22], data[off + 23]])
                as usize;
        let uncomp_size =
            u32::from_le_bytes([data[off + 24], data[off + 25], data[off + 26], data[off + 27]])
                as usize;
        let name_len = u16::from_le_bytes([data[off + 28], data[off + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[off + 30], data[off + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[off + 32], data[off + 33]]) as usize;
        let local_off =
            u32::from_le_bytes([data[off + 42], data[off + 43], data[off + 44], data[off + 45]])
                as usize;
        let name_end = off + 46 + name_len;
        if name_end > data.len() {
            break;
        }
        let full_name = String::from_utf8_lossy(&data[off + 46..name_end]).replace('\\', "/");
        off = name_end + extra_len + comment_len;

        let lower = full_name.to_ascii_lowercase();
        let Some(pos) = lower.find("shaders/") else {
            continue;
        };
        let rel = normalize_virtual_path(&full_name[pos + 8..]);
        let is_text = is_text_shader_entry(&rel) && uncomp_size <= 1024 * 1024;
        let is_png = rel.to_ascii_lowercase().ends_with(".png")
            && uncomp_size <= 4 * 1024 * 1024
            && binary_textures.len() < 32;
        if !is_text && !is_png {
            continue;
        }
        if local_off + 30 > data.len() || data[local_off..local_off + 4] != [0x50, 0x4b, 0x03, 0x04]
        {
            continue;
        }
        let l_name_len = u16::from_le_bytes([data[local_off + 26], data[local_off + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([data[local_off + 28], data[local_off + 29]]) as usize;
        let body_start = local_off + 30 + l_name_len + l_extra_len;
        let body_end = body_start + comp_size;
        if body_end > data.len() {
            continue;
        }
        let body = &data[body_start..body_end];
        let raw_bytes = match method {
            0 => body.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(body);
                let mut buf = Vec::with_capacity(uncomp_size.min(512 * 1024));
                if dec.read_to_end(&mut buf).is_err() {
                    continue;
                }
                buf
            }
            _ => continue,
        };
        if is_text {
            if let Ok(text) = String::from_utf8(raw_bytes) {
                files.insert(rel, text);
            }
        } else if is_png {
            binary_textures.insert(rel, raw_bytes);
        }
    }
    Some((files, binary_textures))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_iris_properties_lang_includes_and_passes() {
        let mut files = BTreeMap::new();
        files.insert(
            "shaders.properties".into(),
            "profile.LOW=!BLOOM CLOUD_QUALITY=0\n\
             profile.HIGH=BLOOM CLOUD_QUALITY=2\n\
             screen=[SKY] BLOOM CLOUD_QUALITY\n\
             screen.SKY=CLOUD_QUALITY\n\
             sliders=CLOUD_QUALITY\n"
                .into(),
        );
        files.insert(
            "lang/en_US.lang".into(),
            "profile.LOW=Low\n\
             profile.HIGH=High\n\
             screen.SKY=Sky\n\
             option.BLOOM=Bloom\n\
             option.CLOUD_QUALITY=Cloud Quality\n\
             value.CLOUD_QUALITY.0=Off\n\
             value.CLOUD_QUALITY.2=High\n"
                .into(),
        );
        files.insert(
            "lang/zh_CN.lang".into(),
            "profile.HIGH=高配\noption.BLOOM=泛光\n".into(),
        );
        files.insert(
            "lib/settings.glsl".into(),
            "#define BLOOM // [false true]\n\
             #define CLOUD_QUALITY 1 // [0 1 2]\n\
             const int colortex0Format = RGBA16F;\n"
                .into(),
        );
        files.insert(
            "composite.fsh".into(),
            "#version 330 compatibility\n\
             #include \"/shaders/lib/settings.glsl\"\n\
             /* RENDERTARGETS: 0,1 */\n\
             #ifdef BLOOM\n\
             float bloomOn = 1.0;\n\
             #else\n\
             float bloomOn = 0.0;\n\
             #endif\n"
                .into(),
        );
        files.insert(
            "final.fsh".into(),
            "#version 130\n/* DRAWBUFFERS:0 */\nvoid main() {}\n".into(),
        );

        let mut pack = IrisPack::from_virtual_files("PhotonTest", "mem://photon.zip", files);
        assert_eq!(pack.active_profile.as_deref(), Some("HIGH"));
        assert_eq!(pack.options["BLOOM"].label, "泛光");
        assert_eq!(pack.options["CLOUD_QUALITY"].current_value, "2");
        assert!(pack.options["CLOUD_QUALITY"].is_slider);
        assert_eq!(pack.colortex_formats.get(&0).map(String::as_str), Some("RGBA16F"));
        assert_eq!(pack.passes.len(), 2);

        let comp_high = pack.preprocess_shader("composite.fsh").unwrap();
        assert!(comp_high.contains("float bloomOn = 1.0;"));
        assert!(!comp_high.contains("float bloomOn = 0.0;"));
        let comp_pass = pack.passes.iter().find(|p| p.name == "composite").unwrap();
        assert_eq!(comp_pass.draw_buffers, vec![0, 1]);

        pack.apply_profile("LOW");
        assert_eq!(pack.options["CLOUD_QUALITY"].current_value, "0");
        let comp_low = pack.preprocess_shader("composite.fsh").unwrap();
        assert!(comp_low.contains("float bloomOn = 0.0;"));
    }

    #[test]
    fn resolves_profile_inheritance_and_parenthesized_pp_exprs() {
        let mut defs = HashMap::new();
        defs.insert("A".into(), "1".into());
        defs.insert("VER".into(), "2".into());
        assert!(eval_pp_expr("(defined(A) || defined(B)) && !defined(C)", &defs));
        assert!(!eval_pp_expr("(defined(B) || defined(C)) && defined(A)", &defs));
        assert!(eval_pp_expr("VER >= 2 && VER < 4", &defs));
        assert!(eval_pp_expr("!(VER == 1)", &defs));

        let mut files = BTreeMap::new();
        files.insert(
            "shaders.properties".into(),
            "profile.MIN=!AO !BLOOM\n\
             profile.HIGH=profile.MIN BLOOM\n\
             texture.noise=tex/noise.png\n"
                .into(),
        );
        files.insert(
            "lib/s.glsl".into(),
            "#define AO // [false true]\n#define BLOOM // [false true]\n".into(),
        );
        let pack = IrisPack::from_virtual_files("InheritTest", "mem://t.zip", files);
        let high = pack.profiles.iter().find(|p| p.name == "HIGH").unwrap();
        assert_eq!(high.overrides.get("AO").map(String::as_str), Some("false"));
        assert_eq!(high.overrides.get("BLOOM").map(String::as_str), Some("true"));
        assert_eq!(
            pack.custom_textures.get("noise").map(String::as_str),
            Some("tex/noise.png")
        );
    }

    #[test]
    fn loads_real_downloaded_shaderpacks_if_present() {
        let dir = Path::new("target/debug/shaderpacks");
        if !dir.is_dir() {
            return;
        }
        let mut found = 0usize;
        for name in [
            "BSL_v8.2.09.zip",
            "ComplementaryUnbound_r5.3.zip",
            "photon_v1.4.zip",
            "Solas_Shader_V3.10.zip",
            "Bliss_v2.1.2.zip",
            "MakeUp-UltraFast-9.6b.zip",
            "superDuperVanilla.zip",
        ] {
            let p = dir.join(name);
            if !p.is_file() {
                continue;
            }
            found += 1;
            let pack = IrisPack::load_zip(&p).unwrap_or_else(|| panic!("failed to load {name}"));
            assert!(!pack.profiles.is_empty(), "{name} should have real profiles");
            assert!(!pack.passes.is_empty(), "{name} should discover real world0 passes");
            assert!(
                pack.passes.iter().any(|x| x.name == "final"),
                "{name} should discover final pass"
            );
            assert!(
                !pack.options.is_empty(),
                "{name} should extract real options"
            );
            eprintln!(
                "[IrisReal] {name} (zh_CN={}): {} | profiles={} | screens={} | textures={} | vars={}",
                pack.has_zh_cn(),
                pack.summary_line(),
                pack.profiles
                    .iter()
                    .map(|pr| pr.name.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                pack.screens.len(),
                pack.custom_textures.len(),
                pack.custom_variables.len(),
            );
        }
        if found > 0 {
            assert!(found >= 2, "expected downloaded shaderpacks when folder exists");
        }
    }
}
