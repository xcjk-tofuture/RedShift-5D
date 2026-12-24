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
}

impl IrisPack {
    /// Load a real unmodified `.zip` shaderpack file.
    pub fn load_zip(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let stem = path.file_stem()?.to_string_lossy().to_string();
        let files = read_zip_all_shader_texts(&bytes)?;
        if files.is_empty() {
            return None;
        }
        Some(Self::from_virtual_files(
            &stem,
            &path.to_string_lossy(),
            files,
        ))
    }

    /// Load an extracted shaderpack folder containing `shaders/`.
    pub fn load_dir(dir: &Path) -> Option<Self> {
        let shaders_dir = dir.join("shaders");
        if !shaders_dir.is_dir() {
            return None;
        }
        let stem = dir.file_name()?.to_string_lossy().to_string();
        let mut files = BTreeMap::new();
        collect_shader_dir(&shaders_dir, &shaders_dir, &mut files, 0);
        if files.is_empty() {
            return None;
        }
        Some(Self::from_virtual_files(
            &stem,
            &dir.to_string_lossy(),
            files,
        ))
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
        if let Some(props) = find_file_ci(&files, "shaders.properties") {
            parse_shaders_properties(
                props,
                &lang,
                &mut profiles,
                &mut screens,
                &mut root_screen_entries,
                &mut sliders,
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
            if let Some(rest) = trimmed.strip_prefix("#ifdef ") {
                let sym = rest.split_whitespace().next().unwrap_or("");
                let parent = is_active(&cond_stack);
                let taken = parent && defs.contains_key(sym);
                cond_stack.push((parent, taken, taken));
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#ifndef ") {
                let sym = rest.split_whitespace().next().unwrap_or("");
                let parent = is_active(&cond_stack);
                let taken = parent && !defs.contains_key(sym);
                cond_stack.push((parent, taken, taken));
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#if ") {
                let parent = is_active(&cond_stack);
                let taken = parent && eval_pp_expr(rest, defs);
                cond_stack.push((parent, taken, taken));
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#elif ") {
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
            if trimmed == "#else" {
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
            if trimmed == "#endif" {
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

    /// Discover all real passes (`shadow`, `gbuffers_*`, `deferred*`, `composite*`, `final`)
    /// and honestly record any legacy/OpenGL-only constructs needing translation.
    pub fn discover_and_audit_passes(&mut self) {
        let mut by_name: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
        for rel in self.files.keys() {
            // Only root-level program files under `shaders/` (not `lib/` or `world-1/`).
            if rel.contains('/') {
                continue;
            }
            let lower = rel.to_ascii_lowercase();
            let (stem, is_vsh) = if let Some(s) = lower.strip_suffix(".vsh") {
                (s, true)
            } else if let Some(s) = lower.strip_suffix(".fsh") {
                (s, false)
            } else {
                continue;
            };
            if classify_pass(stem).is_none() {
                continue;
            }
            let entry = by_name.entry(stem.to_string()).or_insert((None, None));
            if is_vsh {
                entry.0 = Some(rel.clone());
            } else {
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
    if stem == "shadow" {
        Some(IrisPassKind::Shadow)
    } else if stem.starts_with("gbuffers_") {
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
) {
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let k = key.trim();
        let v = val.trim();
        if let Some(prof_name) = k.strip_prefix("profile.") {
            let mut overrides = BTreeMap::new();
            for tok in v.split_whitespace() {
                if let Some((ok, ov)) = tok.split_once('=') {
                    overrides.insert(ok.trim().to_string(), ov.trim().to_string());
                } else if let Some(disabled) = tok.strip_prefix('!') {
                    overrides.insert(disabled.trim().to_string(), "false".to_string());
                } else {
                    overrides.insert(tok.trim().to_string(), "true".to_string());
                }
            }
            let label = lang
                .get(&format!("profile.{prof_name}"))
                .cloned()
                .unwrap_or_else(|| prof_name.to_string());
            profiles.push(IrisProfile {
                name: prof_name.to_string(),
                label,
                overrides,
            });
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
        }
    }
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
    if e.contains("||") {
        return e.split("||").any(|sub| eval_pp_expr(sub, defs));
    }
    if e.contains("&&") {
        return e.split("&&").all(|sub| eval_pp_expr(sub, defs));
    }
    if let Some(rest) = e.strip_prefix('!') {
        return !eval_pp_expr(rest, defs);
    }
    if let Some(rest) = e.strip_prefix("defined(") {
        let sym = rest.trim_end_matches(')').trim();
        return defs.contains_key(sym);
    }
    if let Some(rest) = e.strip_prefix("defined ") {
        let sym = rest.split_whitespace().next().unwrap_or("");
        return defs.contains_key(sym);
    }
    if let Some((lhs, rhs)) = e.split_once("==") {
        let lv = resolve_pp_token(lhs.trim(), defs);
        let rv = resolve_pp_token(rhs.trim(), defs);
        return lv == rv;
    }
    if let Some((lhs, rhs)) = e.split_once("!=") {
        let lv = resolve_pp_token(lhs.trim(), defs);
        let rv = resolve_pp_token(rhs.trim(), defs);
        return lv != rv;
    }
    if let Some((lhs, rhs)) = e.split_once(">=") {
        let lv = resolve_pp_token(lhs.trim(), defs).parse::<f64>().unwrap_or(0.0);
        let rv = resolve_pp_token(rhs.trim(), defs).parse::<f64>().unwrap_or(0.0);
        return lv >= rv;
    }
    if let Some((lhs, rhs)) = e.split_once("<=") {
        let lv = resolve_pp_token(lhs.trim(), defs).parse::<f64>().unwrap_or(0.0);
        let rv = resolve_pp_token(rhs.trim(), defs).parse::<f64>().unwrap_or(0.0);
        return lv <= rv;
    }
    let v = resolve_pp_token(e, defs);
    if v.eq_ignore_ascii_case("true") {
        return true;
    }
    if v.eq_ignore_ascii_case("false") || v.is_empty() {
        return false;
    }
    v.parse::<f64>().map_or(defs.contains_key(e), |n| n != 0.0)
}

fn resolve_pp_token(tok: &str, defs: &HashMap<String, String>) -> String {
    defs.get(tok).cloned().unwrap_or_else(|| tok.to_string())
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
    depth: usize,
) {
    if depth > 6 || out.len() >= 512 {
        return;
    }
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_shader_dir(root, &p, out, depth + 1);
        } else if let Ok(rel) = p.strip_prefix(root) {
            let rel_s = normalize_virtual_path(&rel.to_string_lossy());
            if is_text_shader_entry(&rel_s)
                && entry.metadata().is_ok_and(|m| m.len() <= 1024 * 1024)
                && let Ok(text) = fs::read_to_string(&p)
            {
                out.insert(rel_s, text);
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

/// Read every text file under `shaders/` from an unmodified ZIP (`STORE` + `DEFLATE`).
fn read_zip_all_shader_texts(data: &[u8]) -> Option<BTreeMap<String, String>> {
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
        if !is_text_shader_entry(&rel) || uncomp_size > 1024 * 1024 {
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
        let text_bytes = match method {
            0 => body.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(body);
                let mut buf = Vec::with_capacity(uncomp_size.min(256 * 1024));
                if dec.read_to_end(&mut buf).is_err() {
                    continue;
                }
                buf
            }
            _ => continue,
        };
        if let Ok(text) = String::from_utf8(text_bytes) {
            files.insert(rel, text);
        }
    }
    Some(files)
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
}
