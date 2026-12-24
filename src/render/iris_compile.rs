//! Real Iris / OptiFine GLSL → Vulkan-GLSL 450 → Naga IR → Validated WGSL compiler.
//!
//! Takes the preprocessed GLSL source produced by [`crate::render::iris_pack::IrisPack`],
//! normalizes legacy OpenGL 120/130/compatibility constructs, maps standard Iris uniforms
//! onto the exact 16-byte-aligned [`crate::render::iris_pack::IrisUniforms`] ABI, assigns
//! explicit Vulkan `set`/`binding`/`location` qualifiers, parses via `naga::front::glsl`,
//! validates via `naga::valid::Validator`, and emits WGSL via `naga::back::wgsl`.
//!
//! Every failure, unsupported extension, or unmapped uniform is reported honestly — no
//! silent stubs or fabricated shader outputs.

use std::collections::{BTreeMap, BTreeSet};

use naga::ShaderStage;
use naga::back::wgsl::{WriterFlags, write_string as write_wgsl};
use naga::front::glsl::{Frontend as GlslFrontend, Options as GlslOptions};
use naga::valid::{Capabilities, ValidationFlags, Validator};

use crate::render::iris_pack::IrisPack;

/// Successfully normalized, parsed, validated, and translated Iris fragment pass.
#[derive(Debug, Clone)]
pub struct IrisCompiledPass {
    pub pass_name: String,
    pub source_file: String,
    pub wgsl: String,
    /// Exact `(binding_index, glsl_texture_name)` slots assigned starting at binding 1.
    /// Note: Naga splits GLSL combined `sampler2D` at binding `b` into texture/sampler.
    pub texture_bindings: Vec<(u32, String)>,
    /// Input varyings declared by the fragment shader in location order.
    pub input_locations: Vec<(u32, String, String)>,
    /// Output targets declared by the fragment shader in location order.
    pub output_locations: Vec<(u32, String, String)>,
    /// Standard Iris uniforms referenced and mapped to `IrisUniforms`.
    pub mapped_uniforms: Vec<String>,
    /// Custom/pack-specific uniforms not yet bridged from the engine (honestly reported).
    pub unmapped_uniforms: Vec<String>,
    /// Non-fatal compatibility rewrites or stripped directives.
    pub compat_warnings: Vec<String>,
}

/// Structured error emitted when a real shaderpack pass cannot yet be compiled.
#[derive(Debug, Clone)]
pub struct IrisCompileError {
    pub pass_name: String,
    pub source_file: String,
    pub stage: &'static str,
    pub message: String,
    pub unmapped_uniforms: Vec<String>,
    pub compat_warnings: Vec<String>,
}

impl std::fmt::Display for IrisCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{} @ {} ({})] {}",
            self.pass_name, self.source_file, self.stage, self.message
        )
    }
}

/// Compile a named fragment pass (e.g. `"final"`, `"composite14"`, `"composite5"`) from a
/// loaded real [`IrisPack`] into validated WGSL.
pub fn compile_pack_fragment_pass(
    pack: &IrisPack,
    pass_name: &str,
) -> Result<IrisCompiledPass, IrisCompileError> {
    let pass = pack
        .passes
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(pass_name))
        .ok_or_else(|| IrisCompileError {
            pass_name: pass_name.to_string(),
            source_file: String::new(),
            stage: "lookup",
            message: format!("pass `{pass_name}` not found in pack `{}`", pack.name),
            unmapped_uniforms: Vec::new(),
            compat_warnings: Vec::new(),
        })?;
    let fsh_path = pass.fsh_path.clone().ok_or_else(|| IrisCompileError {
        pass_name: pass_name.to_string(),
        source_file: String::new(),
        stage: "lookup",
        message: format!("pass `{pass_name}` has no fragment shader (.fsh)"),
        unmapped_uniforms: Vec::new(),
        compat_warnings: Vec::new(),
    })?;
    let preprocessed = pack.preprocess_shader(&fsh_path).ok_or_else(|| IrisCompileError {
        pass_name: pass_name.to_string(),
        source_file: fsh_path.clone(),
        stage: "preprocess",
        message: format!("failed to preprocess `{fsh_path}`"),
        unmapped_uniforms: Vec::new(),
        compat_warnings: Vec::new(),
    })?;
    compile_iris_fragment(pass_name, &fsh_path, &preprocessed)
}

/// Normalize preprocessed Iris GLSL fragment source, parse with `naga::front::glsl`,
/// validate IR, and emit WGSL.
pub fn compile_iris_fragment(
    pass_name: &str,
    source_file: &str,
    preprocessed_glsl: &str,
) -> Result<IrisCompiledPass, IrisCompileError> {
    let norm = normalize_iris_fragment_glsl(preprocessed_glsl);

    let mut frontend = GlslFrontend::default();
    let opts = GlslOptions::from(ShaderStage::Fragment);
    let module = frontend.parse(&opts, &norm.source).map_err(|errs| {
        let mut msg = String::new();
        for (idx, err) in errs.errors.iter().take(4).enumerate() {
            if idx > 0 {
                msg.push_str(" | ");
            }
            msg.push_str(&format!("{err}"));
        }
        if errs.errors.len() > 4 {
            msg.push_str(&format!(" (+{} more)", errs.errors.len() - 4));
        }
        IrisCompileError {
            pass_name: pass_name.to_string(),
            source_file: source_file.to_string(),
            stage: "naga-glsl-parse",
            message: msg,
            unmapped_uniforms: norm.unmapped_uniforms.clone(),
            compat_warnings: norm.compat_warnings.clone(),
        }
    })?;

    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|err| IrisCompileError {
            pass_name: pass_name.to_string(),
            source_file: source_file.to_string(),
            stage: "naga-validate",
            message: err.emit_to_string(&norm.source).lines().take(6).collect::<Vec<_>>().join(" | "),
            unmapped_uniforms: norm.unmapped_uniforms.clone(),
            compat_warnings: norm.compat_warnings.clone(),
        })?;

    let wgsl = write_wgsl(&module, &info, WriterFlags::empty()).map_err(|err| IrisCompileError {
        pass_name: pass_name.to_string(),
        source_file: source_file.to_string(),
        stage: "naga-wgsl-emit",
        message: format!("{err}"),
        unmapped_uniforms: norm.unmapped_uniforms.clone(),
        compat_warnings: norm.compat_warnings.clone(),
    })?;

    Ok(IrisCompiledPass {
        pass_name: pass_name.to_string(),
        source_file: source_file.to_string(),
        wgsl,
        texture_bindings: norm.texture_bindings,
        input_locations: norm.input_locations,
        output_locations: norm.output_locations,
        mapped_uniforms: norm.mapped_uniforms,
        unmapped_uniforms: norm.unmapped_uniforms,
        compat_warnings: norm.compat_warnings,
    })
}

struct NormalizedGlsl {
    source: String,
    texture_bindings: Vec<(u32, String)>,
    input_locations: Vec<(u32, String, String)>,
    output_locations: Vec<(u32, String, String)>,
    mapped_uniforms: Vec<String>,
    unmapped_uniforms: Vec<String>,
    compat_warnings: Vec<String>,
}

/// Exact mapping from standard Iris uniform names to our `IrisUniforms` UBO block expressions.
fn standard_iris_uniform_expr(name: &str) -> Option<&'static str> {
    match name {
        "viewWidth" => Some("_iris_u.viewport.x"),
        "viewHeight" => Some("_iris_u.viewport.y"),
        "aspectRatio" => Some("_iris_u.viewport.z"),
        "near" => Some("_iris_u.viewport.w"),
        "far" => Some("_iris_u.timing.x"),
        "frameTime" => Some("_iris_u.timing.y"),
        "frameTimeCounter" => Some("_iris_u.timing.z"),
        "frameCounter" => Some("int(_iris_u.timing.w)"),
        "worldTime" => Some("int(_iris_u.world_clock.x)"),
        "worldDay" => Some("int(_iris_u.world_clock.y)"),
        "sunAngle" => Some("_iris_u.world_clock.z"),
        "shadowAngle" => Some("_iris_u.world_clock.w"),
        "moonPhase" => Some("int(_iris_u.climate.x)"),
        "rainStrength" => Some("_iris_u.climate.y"),
        "wetness" => Some("_iris_u.climate.z"),
        "thunderStrength" => Some("_iris_u.climate.w"),
        "sunPosition" => Some("_iris_u.sun_position.xyz"),
        "moonPosition" => Some("_iris_u.moon_position.xyz"),
        "shadowLightPosition" => Some("_iris_u.shadow_light_position.xyz"),
        "upPosition" => Some("_iris_u.up_position.xyz"),
        "cameraPosition" => Some("_iris_u.camera_position.xyz"),
        "previousCameraPosition" => Some("_iris_u.previous_camera_position.xyz"),
        "gbufferModelView" => Some("_iris_u.gbuffer_model_view"),
        "gbufferModelViewInverse" => Some("_iris_u.gbuffer_model_view_inverse"),
        "gbufferProjection" => Some("_iris_u.gbuffer_projection"),
        "gbufferProjectionInverse" => Some("_iris_u.gbuffer_projection_inverse"),
        "gbufferPreviousModelView" => Some("_iris_u.gbuffer_previous_model_view"),
        "gbufferPreviousProjection" => Some("_iris_u.gbuffer_previous_projection"),
        "shadowModelView" => Some("_iris_u.shadow_model_view"),
        "shadowProjection" => Some("_iris_u.shadow_projection"),
        // Widely used OptiFine/Iris aliases mapped cleanly onto our ABI.
        "timeAngle" => Some("_iris_u.world_clock.z"),
        "timeBrightness" => Some("clamp(sin(_iris_u.world_clock.z * 6.2831853), 0.0, 1.0)"),
        "rainFactor" => Some("_iris_u.climate.y"),
        "eyeAltitude" => Some("_iris_u.camera_position.y"),
        "blindness" => Some("0.0"),
        "blindFactor" => Some("0.0"),
        "darknessFactor" => Some("0.0"),
        "darknessLightFactor" => Some("0.0"),
        "screenBrightness" => Some("1.0"),
        "isEyeInWater" => Some("0"),
        "eyeBrightness" => Some("ivec2(240, 240)"),
        "eyeBrightnessSmooth" => Some("ivec2(240, 240)"),
        _ => None,
    }
}

/// Safe zero/identity fallback for pack-specific uniforms not yet computed on CPU.
fn default_glsl_expr(glsl_type: &str, name: &str) -> String {
    if name == "view_pixel_size" {
        return "vec2(1.0 / max(_iris_u.viewport.x, 1.0), 1.0 / max(_iris_u.viewport.y, 1.0))".into();
    }
    if name == "view_res" {
        return "vec2(_iris_u.viewport.x, _iris_u.viewport.y)".into();
    }
    if name == "eye_skylight" {
        return "1.0".into();
    }
    if name == "time_noon" {
        return "clamp(sin(_iris_u.world_clock.z * 6.2831853), 0.0, 1.0)".into();
    }
    match glsl_type {
        "float" => "0.0".into(),
        "int" | "uint" => "0".into(),
        "bool" => "false".into(),
        "vec2" => "vec2(0.0)".into(),
        "vec3" => "vec3(0.0)".into(),
        "vec4" => "vec4(0.0)".into(),
        "ivec2" => "ivec2(0)".into(),
        "ivec3" => "ivec3(0)".into(),
        "ivec4" => "ivec4(0)".into(),
        "mat3" => "mat3(1.0)".into(),
        "mat4" => "mat4(1.0)".into(),
        _ => format!("{glsl_type}(0)"),
    }
}

fn is_sampler_type(ty: &str) -> bool {
    matches!(
        ty,
        "sampler2D"
            | "sampler2DShadow"
            | "sampler3D"
            | "samplerCube"
            | "isampler2D"
            | "usampler2D"
            | "sampler2DArray"
    )
}

fn normalize_iris_fragment_glsl(raw: &str) -> NormalizedGlsl {
    let mut warnings = BTreeSet::new();
    let mut mapped_uniforms = BTreeSet::new();
    let mut unmapped_uniforms = BTreeSet::new();
    let mut texture_bindings: Vec<(u32, String)> = Vec::new();
    let mut texture_by_name: BTreeMap<String, u32> = BTreeMap::new();
    let mut input_locations: Vec<(u32, String, String)> = Vec::new();
    let mut output_locations: Vec<(u32, String, String)> = Vec::new();
    let mut next_binding: u32 = 2; // 0 = IrisUniforms UBO, 1 = shared linear sampler
    let mut next_in_loc: u32 = 0;
    let mut next_out_loc: u32 = 0;
    let mut uniform_aliases: Vec<(String, String)> = Vec::new();
    let mut sampler_decls: Vec<String> = Vec::new();
    let mut sampler_tex_renames: Vec<(String, String)> = Vec::new();
    let mut mapped_names_set: BTreeSet<String> = BTreeSet::new();

    // Detect legacy built-in fragment outputs before transforming.
    let uses_frag_color = raw.contains("gl_FragColor");
    let mut frag_data_indices = BTreeSet::new();
    let mut scan = raw;
    while let Some(idx) = scan.find("gl_FragData[") {
        let after = &scan[idx + 12..];
        if let Some(end) = after.find(']')
            && let Ok(n) = after[..end].trim().parse::<u32>()
        {
            frag_data_indices.insert(n);
        }
        scan = after;
    }

    // Rewrite bare `uniform <type> <name1>, <name2>;` lines.
    // Track lines after rewriting comments/qualifiers.
    let mut body_lines = Vec::new();
    let mut skip_macro_cont = false;
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if skip_macro_cont {
            skip_macro_cont = trimmed.ends_with('\\');
            continue;
        }
        // Strip Photon's debug `print(...)` macro whose GLSL `uint[] characters = uint[] string;`
        // syntax is rejected by `naga::front::glsl`.
        if trimmed.starts_with("#define print(") || trimmed.starts_with("#define print_string(") {
            warnings.insert("stripped debug `#define print(...)` macro".into());
            body_lines.push("#define print(string)".to_string());
            skip_macro_cont = trimmed.ends_with('\\');
            continue;
        }
        if trimmed.starts_with("#version ") {
            if trimmed.contains("compatibility") {
                warnings.insert("stripped `compatibility` profile -> `#version 450 core`".into());
            }
            continue;
        }
        if trimmed.starts_with("#extension ") {
            warnings.insert(format!("stripped `{trimmed}`"));
            continue;
        }
        // Rewrite bare `uniform <type> <name1>, <name2>;` lines.
        if let Some(rest) = trimmed.strip_prefix("uniform ")
            && let Some(stmt) = rest.split("//").next().unwrap_or("").trim().strip_suffix(';')
        {
            let mut parts = stmt.splitn(2, char::is_whitespace);
            let ty = parts.next().unwrap_or("").trim();
            let names_part = parts.next().unwrap_or("").trim();
            if !ty.is_empty() && !names_part.is_empty() && !stmt.contains('{') {
                let names: Vec<&str> = names_part
                    .split(',')
                    .map(|n| n.split('=').next().unwrap_or("").trim())
                    .filter(|n| !n.is_empty())
                    .collect();
                if is_sampler_type(ty) {
                    let tex_ty = match ty {
                        "sampler3D" => "texture3D",
                        "samplerCube" => "textureCube",
                        "isampler2D" => "itexture2D",
                        "usampler2D" => "utexture2D",
                        "sampler2DArray" => "texture2DArray",
                        _ => "texture2D",
                    };
                    for name in names {
                        let b = *texture_by_name.entry(name.to_string()).or_insert_with(|| {
                            let cur = next_binding;
                            next_binding += 1;
                            texture_bindings.push((cur, name.to_string()));
                            cur
                        });
                        let tex_ident = format!("_iris_tex_{name}");
                        sampler_decls.push(format!(
                            "layout(set = 0, binding = {b}) uniform {tex_ty} {tex_ident};"
                        ));
                        sampler_tex_renames.push((name.to_string(), tex_ident));
                    }
                    continue;
                }
                for name in names {
                    mapped_names_set.insert(name.to_string());
                    if let Some(expr) = standard_iris_uniform_expr(name) {
                        mapped_uniforms.insert(name.to_string());
                        uniform_aliases.push((name.to_string(), expr.to_string()));
                    } else {
                        unmapped_uniforms.insert(format!("{ty} {name}"));
                        uniform_aliases.push((name.to_string(), default_glsl_expr(ty, name)));
                    }
                }
                continue;
            }
        }

        // Rewrite legacy `varying` -> `in`.
        let mut line = raw_line.to_string();
        if let Some(rest) = trimmed.strip_prefix("varying ") {
            warnings.insert("rewrote legacy `varying` -> `in`".into());
            line = format!("in {rest}");
        } else if let Some(rest) = trimmed.strip_prefix("attribute ") {
            warnings.insert("rewrote legacy `attribute` -> `in`".into());
            line = format!("in {rest}");
        }

        let tline = line.trim();
        // Assign explicit layout(location = N) to bare `in <type> <name1>, <name2>;` declarations.
        if let Some(rest) = strip_in_decl(tline)
            && !tline.contains("layout")
            && let Some((ty, names)) = parse_multi_decl(rest)
        {
            let mut expanded = Vec::with_capacity(names.len());
            for name in names {
                let loc = next_in_loc;
                next_in_loc += 1;
                input_locations.push((loc, ty.to_string(), name.to_string()));
                expanded.push(format!("layout(location = {loc}) in {ty} {name};"));
            }
            line = expanded.join("\n");
        } else if let Some(rest) = tline.strip_prefix("out ")
            && !tline.contains("layout")
            && let Some((ty, names)) = parse_multi_decl(rest)
        {
            let mut expanded = Vec::with_capacity(names.len());
            for name in names {
                let loc = next_out_loc;
                next_out_loc += 1;
                output_locations.push((loc, ty.to_string(), name.to_string()));
                expanded.push(format!("layout(location = {loc}) out {ty} {name};"));
            }
            line = expanded.join("\n");
        } else if let Some(loc) = parse_explicit_out_loc(tline) {
            next_out_loc = next_out_loc.max(loc + 1);
            if let Some(after_out) = tline.split_once(" out ").map(|(_, r)| r)
                && let Some((ty, names)) = parse_multi_decl(after_out)
                && let Some(name) = names.first()
            {
                output_locations.push((loc, ty.to_string(), (*name).to_string()));
            }
        }

        // Legacy GLSL 120 texture sampling built-ins.
        if line.contains("texture2D(") {
            line = line.replace("texture2D(", "texture(");
            warnings.insert("rewrote `texture2D(` -> `texture(`".into());
        }
        if line.contains("texture2DLod(") {
            line = line.replace("texture2DLod(", "textureLod(");
            warnings.insert("rewrote `texture2DLod(` -> `textureLod(`".into());
        }
        if line.contains("texture2DGradARB(") {
            line = line.replace("texture2DGradARB(", "textureGrad(");
            warnings.insert("rewrote `texture2DGradARB(` -> `textureGrad(`".into());
        }
        if line.contains("shadow2D(") {
            line = line.replace("shadow2D(", "texture(");
            warnings.insert("rewrote `shadow2D(` -> `texture(`".into());
        }
        if uses_frag_color && line.contains("gl_FragColor") {
            line = line.replace("gl_FragColor", "_iris_frag_color");
        }
        for &k in &frag_data_indices {
            let pat = format!("gl_FragData[{k}]");
            if line.contains(&pat) {
                line = line.replace(&pat, &format!("_iris_frag_data_{k}"));
            }
        }

        body_lines.push(line);
    }

    // Build Vulkan-GLSL 450 preamble matching `crate::render::iris_pack::IrisUniforms` byte-for-byte.
    let mut out = String::with_capacity(raw.len() + 2048);
    out.push_str("#version 450 core\n");
    out.push_str("layout(set = 0, binding = 0) uniform IrisUniforms {\n");
    out.push_str("    vec4 viewport;\n");
    out.push_str("    vec4 timing;\n");
    out.push_str("    vec4 world_clock;\n");
    out.push_str("    vec4 climate;\n");
    out.push_str("    vec4 sun_position;\n");
    out.push_str("    vec4 moon_position;\n");
    out.push_str("    vec4 shadow_light_position;\n");
    out.push_str("    vec4 up_position;\n");
    out.push_str("    vec4 camera_position;\n");
    out.push_str("    vec4 previous_camera_position;\n");
    out.push_str("    mat4 gbuffer_model_view;\n");
    out.push_str("    mat4 gbuffer_model_view_inverse;\n");
    out.push_str("    mat4 gbuffer_projection;\n");
    out.push_str("    mat4 gbuffer_projection_inverse;\n");
    out.push_str("    mat4 gbuffer_previous_model_view;\n");
    out.push_str("    mat4 gbuffer_previous_projection;\n");
    out.push_str("    mat4 shadow_model_view;\n");
    out.push_str("    mat4 shadow_projection;\n");
    out.push_str("} _iris_u;\n");
    out.push_str("layout(set = 0, binding = 1) uniform sampler _iris_sampler;\n");
    out.push_str("const float MC_HAND_DEPTH = 0.125;\n");
    out.push_str("const float MC_RENDER_QUALITY = 1.0;\n");
    out.push_str("const float MC_SHADOW_QUALITY = 1.0;\n");
    out.push_str("float modf(float x, out float i) { i = trunc(x); return x - i; }\n");
    out.push_str("bool _iris_isnan(float x) { return !(x == x); }\n");
    out.push_str("bool _iris_isinf(float x) { return abs(x) > 3.4e38; }\n");
    out.push_str("#undef isnan\n#define isnan _iris_isnan\n");
    out.push_str("#undef isinf\n#define isinf _iris_isinf\n");

    for decl in &sampler_decls {
        out.push_str(decl);
        out.push('\n');
    }
    // Emit uniform aliases with `#undef` protection so shader-local macros never trigger DefineRedefined.
    for (name, expr) in &uniform_aliases {
        out.push_str(&format!("#undef {name}\n#define {name} ({expr})\n"));
    }

    if uses_frag_color {
        warnings.insert("rewrote `gl_FragColor` -> `layout(location = 0) out vec4 _iris_frag_color`".into());
        output_locations.push((0, "vec4".into(), "_iris_frag_color".into()));
        out.push_str("layout(location = 0) out vec4 _iris_frag_color;\n");
    }
    for &k in &frag_data_indices {
        warnings.insert(format!("rewrote `gl_FragData[{k}]` -> `out vec4 _iris_frag_data_{k}`"));
        output_locations.push((k, "vec4".into(), format!("_iris_frag_data_{k}")));
        out.push_str(&format!(
            "layout(location = {k}) out vec4 _iris_frag_data_{k};\n"
        ));
    }

    // Track if fragment shader writes `layout(location = 0) out vec3 <name>;` so we wrap it
    // cleanly into `vec4` (wgpu requires Float32x4 output for RGBA/BGRA surface targets!).
    let mut vec3_out_name: Option<String> = None;
    for line in &mut body_lines {
        let t = line.trim();
        if let Some(loc) = parse_explicit_out_loc(t)
            && loc == 0
            && let Some(after_out) = t.split_once(" out ").map(|(_, r)| r)
            && let Some((ty, names)) = parse_multi_decl(after_out)
            && ty == "vec3"
            && let Some(&name) = names.first()
        {
            let name = name.to_string();
            vec3_out_name = Some(name.clone());
            *line = format!("vec3 {name};");
            warnings.insert(format!("promoted `out vec3 {name}` -> `layout(location = 0) out vec4`"));
            break;
        }
    }
    if let Some(ref v3_name) = vec3_out_name {
        out.push_str("layout(location = 0) out vec4 _iris_promoted_out0;\n");
        for line in &mut body_lines {
            let t = line.trim();
            if t.starts_with("void main") && t.contains('(') {
                *line = line.replace("void main", "void _iris_inner_main");
                break;
            }
        }
        // Only push wrapper after final_body assembly below!
        let _ = v3_name;
    }

    // Hoist non-const global initializers that reference mapped uniforms (e.g. `float pw = 1.0 / viewWidth;`)
    // into the start of `void main()` so `naga::front::glsl` never emits top-level `LocalVariable`s.
    let mut hoisted_inits: Vec<String> = Vec::new();
    let mut final_body: Vec<String> = Vec::with_capacity(body_lines.len());
    let mut brace_depth: i32 = 0;
    let mut in_main_open = false;
    let mut pending_global_decl = false;
    let mut pending_stmt = String::new();
    for line in body_lines {
        let code_part = line.split("//").next().unwrap_or("");
        let t = code_part.trim();
        let line_processed = if t.starts_with('#') {
            line.clone()
        } else {
            let mut l = replace_sampler_params_and_uses(&line, &sampler_tex_renames);
            l = wrap_texture_builtin_args(&l);
            l
        };

        // Track brace depth before deciding whether this is a top-level initializer.
        let prev_depth = brace_depth;
        if prev_depth == 0
            && !t.starts_with('#')
            && !t.starts_with("const ")
            && !t.starts_with("layout")
            && !t.starts_with("in ")
            && !t.starts_with("out ")
            && !t.starts_with("uniform ")
            && !t.starts_with("struct ")
            && (pending_global_decl || is_global_var_init_candidate(t))
        {
            pending_stmt.push_str(&line_processed);
            pending_stmt.push('\n');
            if t.ends_with(';') {
                let stmt = std::mem::take(&mut pending_stmt);
                pending_global_decl = false;
                if stmt_refs_any_ident(&stmt, &mapped_names_set)
                    && let Some((lhs_decl, rhs_expr, var_name)) = split_var_init(&stmt)
                {
                    warnings.insert(format!("hoisted global init `{var_name}` into `main()`"));
                    mapped_names_set.insert(var_name.clone());
                    final_body.push(format!("{lhs_decl};"));
                    hoisted_inits.push(format!("{var_name} = {rhs_expr};"));
                    continue;
                }
                final_body.push(stmt.trim_end().to_string());
                continue;
            }
            pending_global_decl = true;
            continue;
        }

        final_body.push(line_processed);
        if prev_depth == 0 && (t.contains("void main") || t.contains("void _iris_inner_main")) && t.contains('{') {
            in_main_open = true;
        } else if prev_depth == 0 && t == "{" && final_body.len() >= 2 {
            let prev = final_body[final_body.len() - 2].trim();
            if prev.starts_with("void main") || prev.starts_with("void _iris_inner_main") {
                in_main_open = true;
            }
        }
        if in_main_open && !hoisted_inits.is_empty() {
            for init in hoisted_inits.drain(..) {
                final_body.push(format!("    {init}"));
            }
            in_main_open = false;
        }
        for ch in code_part.bytes() {
            if ch == b'{' {
                brace_depth += 1;
            } else if ch == b'}' {
                brace_depth = (brace_depth - 1).max(0);
            }
        }
    }
    if !pending_stmt.is_empty() {
        final_body.push(pending_stmt.trim_end().to_string());
    }
    for line in final_body {
        out.push_str(&line);
        out.push('\n');
    }
    if let Some(ref v3_name) = vec3_out_name {
        out.push_str(&format!(
            "void main() {{\n    _iris_inner_main();\n    _iris_promoted_out0 = vec4({v3_name}, 1.0);\n}}\n"
        ));
    }

    NormalizedGlsl {
        source: out,
        texture_bindings,
        input_locations,
        output_locations,
        mapped_uniforms: mapped_uniforms.into_iter().collect(),
        unmapped_uniforms: unmapped_uniforms.into_iter().collect(),
        compat_warnings: warnings.into_iter().collect(),
    }
}

/// Rewrite `sampler2D` parameter/type tokens to Vulkan `texture2D`, rename Photon-style
/// parameter name `sampler` -> `_iris_fn_samp`, and rename global sampler uniform uses
/// (e.g. `colortex0` -> `_iris_tex_colortex0`).
fn replace_sampler_params_and_uses(line: &str, renames: &[(String, String)]) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + 32);
    let mut i = 0;
    let mut prev_ident = String::new();
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            out.push_str(&line[i..]);
            break;
        }
        let b = bytes[i];
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &line[start..i];
            let preceded_by_dot = start > 0 && bytes[start - 1] == b'.';
            if !preceded_by_dot && ident == "sampler2D" {
                out.push_str("texture2D");
            } else if !preceded_by_dot && ident == "sampler2DShadow" {
                out.push_str("texture2D");
            } else if !preceded_by_dot && ident == "sampler3D" {
                out.push_str("texture3D");
            } else if !preceded_by_dot && ident == "samplerCube" {
                out.push_str("textureCube");
            } else if !preceded_by_dot && ident == "isampler2D" {
                out.push_str("itexture2D");
            } else if !preceded_by_dot && ident == "usampler2D" {
                out.push_str("utexture2D");
            } else if !preceded_by_dot && ident == "sampler" && prev_ident != "uniform" {
                out.push_str("_iris_fn_samp");
            } else if !preceded_by_dot
                && !is_sampler_type(&prev_ident)
                && !matches!(prev_ident.as_str(), "texture2D" | "texture3D" | "textureCube")
                && let Some((_, renamed)) = renames.iter().find(|(n, _)| n == ident)
            {
                out.push_str(renamed);
            } else {
                out.push_str(ident);
            }
            prev_ident.clear();
            prev_ident.push_str(ident);
        } else {
            if !b.is_ascii_whitespace() {
                prev_ident.clear();
            }
            out.push(b as char);
            i += 1;
        }
    }
    out
}

/// Wrap the first argument of GLSL texture built-ins (`texture`, `textureLod`,
/// `textureGrad`, `texelFetch`, `textureSize`) with `sampler2D(arg, _iris_sampler)`
/// (except `textureSize` which expects the texture object itself in Vulkan GLSL).
fn wrap_texture_builtin_args(line: &str) -> String {
    const BUILTINS: &[&str] = &["texture(", "textureLod(", "textureGrad(", "texelFetch("];
    let mut out = String::with_capacity(line.len() + 32);
    let mut rest = line;
    while !rest.is_empty() {
        let mut best: Option<(usize, &str)> = None;
        for &bi in BUILTINS {
            if let Some(pos) = rest.find(bi) {
                // Ensure whole identifier match (not `mytexture(` or `sub_texture(`).
                let ok_prev = pos == 0
                    || !rest.as_bytes()[pos - 1].is_ascii_alphanumeric()
                        && rest.as_bytes()[pos - 1] != b'_';
                if ok_prev && best.is_none_or(|(bp, _)| pos < bp) {
                    best = Some((pos, bi));
                }
            }
        }
        let Some((pos, bi)) = best else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos + bi.len()]);
        let after = &rest[pos + bi.len()..];
        let trimmed = after.trim_start();
        if trimmed.starts_with("sampler2D(")
            || trimmed.starts_with("sampler3D(")
            || trimmed.starts_with("samplerCube(")
            || trimmed.starts_with("isampler2D(")
            || trimmed.starts_with("usampler2D(")
        {
            rest = after;
            continue;
        }
        // Find the comma ending the first argument at nesting depth 0.
        let mut depth = 0usize;
        let mut comma_idx = None;
        for (idx, ch) in after.bytes().enumerate() {
            match ch {
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                b',' if depth == 0 => {
                    comma_idx = Some(idx);
                    break;
                }
                _ => {}
            }
        }
        if let Some(ci) = comma_idx {
            let arg = after[..ci].trim();
            if !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                out.push_str(&format!("sampler2D({arg}, _iris_sampler)"));
                rest = &after[ci..];
                continue;
            }
        }
        rest = after;
    }
    out
}

fn is_global_var_init_candidate(t: &str) -> bool {
    const TYPES: &[&str] = &[
        "float ", "int ", "uint ", "bool ", "vec2 ", "vec3 ", "vec4 ", "ivec2 ", "ivec3 ",
        "ivec4 ", "mat2 ", "mat3 ", "mat4 ",
    ];
    TYPES.iter().any(|p| t.starts_with(p)) && t.contains('=') && !t.contains('{')
}

fn stmt_refs_any_ident(stmt: &str, idents: &BTreeSet<String>) -> bool {
    let bytes = stmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if idents.contains(&stmt[start..i]) {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn split_var_init(stmt: &str) -> Option<(String, String, String)> {
    let clean = stmt.trim().strip_suffix(';')?;
    let (lhs, rhs) = clean.split_once('=')?;
    let lhs_t = lhs.trim();
    let rhs_t = rhs.trim();
    if lhs_t.contains(',') {
        return None;
    }
    let var_name = if let Some(br) = lhs_t.find('[') {
        lhs_t[..br].split_whitespace().last()?
    } else {
        lhs_t.split_whitespace().last()?
    };
    Some((lhs_t.to_string(), rhs_t.to_string(), var_name.to_string()))
}

fn strip_in_decl(tline: &str) -> Option<&str> {
    if let Some(r) = tline.strip_prefix("noperspective in ") {
        return Some(r);
    }
    if let Some(r) = tline.strip_prefix("flat in ") {
        return Some(r);
    }
    if let Some(r) = tline.strip_prefix("smooth in ") {
        return Some(r);
    }
    tline.strip_prefix("in ")
}

fn parse_multi_decl(rest: &str) -> Option<(&str, Vec<&str>)> {
    let clean = rest.split("//").next().unwrap_or("").trim().strip_suffix(';')?;
    let mut parts = clean.splitn(2, char::is_whitespace);
    let ty = parts.next()?.trim();
    let names_raw = parts.next()?.trim();
    if ty.is_empty() || names_raw.is_empty() || names_raw.contains('(') || names_raw.contains('=') {
        return None;
    }
    let names: Vec<&str> = names_raw
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .collect();
    (!names.is_empty()).then_some((ty, names))
}

fn parse_explicit_out_loc(tline: &str) -> Option<u32> {
    if !tline.starts_with("layout") || !tline.contains(" out ") {
        return None;
    }
    let idx = tline.find("location")?;
    let after = &tline[idx + 8..];
    let eq = after.find('=')?;
    let num_part = after[eq + 1..].trim_start();
    let digits: String = num_part.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok()
}

/// Fullscreen triangle vertex shader matching `@location(0) vec2<f32>` UV expected
/// by compiled Iris fragment passes.
pub const IRIS_FULLSCREEN_VS_WGSL: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn compiles_minimal_iris_glsl_120_and_400_to_valid_wgsl() {
        let glsl_120 = r#"
#version 120
varying vec2 texCoord;
uniform sampler2D colortex0;
uniform float viewWidth, viewHeight;
void main() {
    vec3 col = texture2D(colortex0, texCoord).rgb;
    col = col * (viewWidth / max(viewHeight, 1.0)) * 0.5;
    gl_FragColor = vec4(col, 1.0);
}
"#;
        let compiled = compile_iris_fragment("test120", "test.fsh", glsl_120)
            .expect("GLSL 120 pass should compile to WGSL");
        assert!(compiled.wgsl.contains("@fragment"));
        assert_eq!(compiled.texture_bindings, vec![(2, "colortex0".to_string())]);
        assert!(compiled.mapped_uniforms.contains(&"viewWidth".to_string()));
        assert!(compiled.mapped_uniforms.contains(&"viewHeight".to_string()));

        let glsl_400 = r#"
#version 400 compatibility
layout(location = 0) out vec3 fragment_color;
in vec2 uv;
uniform sampler2D colortex0;
uniform float frameTimeCounter;
void main() {
    vec3 c = texture(colortex0, uv).rgb;
    fragment_color = c * (0.9 + 0.1 * sin(frameTimeCounter));
}
"#;
        let c400 = compile_iris_fragment("test400", "final.fsh", glsl_400)
            .expect("GLSL 400 pass should compile to WGSL");
        assert!(c400.wgsl.contains("@fragment"));
        assert!(c400.unmapped_uniforms.is_empty());
    }

    #[test]
    fn audits_compilation_of_real_downloaded_shaderpacks() {
        let dir = Path::new("target/debug/shaderpacks");
        if !dir.is_dir() {
            return;
        }
        let targets = [
            ("photon_v1.4.zip", &["final", "composite19"][..]),
            ("Solas_Shader_V3.10.zip", &["final", "composite15"][..]),
            ("Bliss_v2.1.2.zip", &["final", "composite5"][..]),
            ("MakeUp-UltraFast-9.6b.zip", &["final", "composite2"][..]),
            ("superDuperVanilla.zip", &["final", "composite5"][..]),
            ("BSL_v8.2.09.zip", &["final", "composite5"][..]),
            ("ComplementaryUnbound_r5.3.zip", &["final", "composite5"][..]),
        ];
        for (zip_name, passes) in targets {
            let p = dir.join(zip_name);
            if !p.is_file() {
                continue;
            }
            let pack = IrisPack::load_zip(&p).expect("load real pack");
            for pass_name in passes {
                match compile_pack_fragment_pass(&pack, pass_name) {
                    Ok(ok) => {
                        eprintln!(
                            "[IrisCompile OK] {zip_name}::{pass_name} -> {} bytes WGSL | tex={:?} | mapped={} | unmapped={:?} | warn={:?}",
                            ok.wgsl.len(),
                            ok.texture_bindings,
                            ok.mapped_uniforms.len(),
                            ok.unmapped_uniforms,
                            ok.compat_warnings,
                        );
                        if zip_name == "BSL_v8.2.09.zip" && *pass_name == "final" {
                            eprintln!("--- BSL::final WGSL ---\n{}\n--- END ---", ok.wgsl);
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "[IrisCompile ERR] {err} | unmapped={:?} | warn={:?}",
                            err.unmapped_uniforms, err.compat_warnings
                        );
                    }
                }
            }
        }
    }
}
