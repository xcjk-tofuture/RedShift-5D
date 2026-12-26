// Minecraft-inspired post-processing pipeline for RedShift-5D 3D mode.
// Passes:
//   1. fs_bloom_extract — soft-knee bright-pass downsample
//   2. fs_bloom_blur    — separable 9-tap Gaussian blur (H/V ping-pong)
//   3. fs_mc_composite  — sharpening, bloom, radial sun shafts, atmospheric haze,
//                         BSL/ACES/Uncharted2/Reinhard tonemap, color grading & vignette

struct McPostUniform {
    // x = texel_w, y = texel_h, z = is_srgb_target (1.0 hardware sRGB, 0.0 manual), w = tonemap_mode
    screen_info: vec4<f32>,
    // x = exposure, y = contrast, z = saturation, w = vibrance
    grade: vec4<f32>,
    // x = bloom_strength, y = bloom_threshold, z = bloom_radius, w = blur_dir_x (1 H, 0 V)
    bloom: vec4<f32>,
    // x = sun_uv.x, y = sun_uv.y, z = sun_visibility (0..1), w = light_shaft_strength
    sun: vec4<f32>,
    // x = fog_density, y = vignette_strength, z = sharpen_strength, w = sun_glow
    atmos: vec4<f32>,
    // rgb = shadow_tint, w = viewport_x (normalized unused; kept for alignment)
    shadow_tint: vec4<f32>,
    // rgb = highlight_tint
    highlight_tint: vec4<f32>,
    // rgb = fog_color, w = water_plane_y (for exact outer-ocean 3D distance fog matching)
    fog_color: vec4<f32>,
    // x = time_secs, y = weather_kind (0 clear, 1 rain, 2 storm, 3 snow), z = weather_intensity, w = lightning_flash
    weather: vec4<f32>,
    // x = daylight, y = twilight, z = sun_elevation, w = rain_dim
    celestial: vec4<f32>,
    // Inverse view-projection for true 3D depth reconstruction (SSAO, exponential aerial fog, occluded godrays)
    inv_view_proj: mat4x4<f32>,
    // Previous frame view-projection for First-Person Motion Blur reprojection
    prev_view_proj: mat4x4<f32>,
    // xyz = camera world eye position, w = ssao_strength
    eye_pos: vec4<f32>,
    // x = motion_blur_strength, y = dof_strength, z = reserved, w = is_first_person
    fps_lens: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: McPostUniform;
@group(0) @binding(1) var t_scene: texture_2d<f32>;
@group(0) @binding(2) var t_bloom: texture_2d<f32>;
@group(0) @binding(3) var s_lin: sampler;
@group(0) @binding(4) var t_depth: texture_depth_2d;
@group(0) @binding(5) var t_vm_depth: texture_depth_2d;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) idx: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: VsOut;
    let p = pos[idx];
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn decode_lin(c: vec3<f32>) -> vec3<f32> {
    if u.screen_info.z > 0.5 {
        return max(c, vec3<f32>(0.0));
    }
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

fn encode_out(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    if u.screen_info.z > 0.5 {
        return clamped;
    }
    return pow(clamped, vec3<f32>(1.0 / 2.2));
}

fn sample_scene(uv: vec2<f32>) -> vec3<f32> {
    // Scene target is true 16-bit linear HDR (Rgba16Float) — read directly without gamma decode!
    return max(textureSampleLevel(t_scene, s_lin, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb, vec3<f32>(0.0));
}

fn sample_perceptual(uv: vec2<f32>) -> vec3<f32> {
    let raw = clamp(textureSampleLevel(t_scene, s_lin, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if u.screen_info.z > 0.5 {
        // Hardware sRGB texture returned linear -> convert to perceptual sRGB for FXAA & CAS
        return pow(raw, vec3<f32>(1.0 / 2.2));
    }
    return raw;
}

fn encode_from_perceptual(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    if u.screen_info.z > 0.5 {
        return pow(clamped, vec3<f32>(2.2));
    }
    return clamped;
}

fn sample_bloom_tex(uv: vec2<f32>) -> vec3<f32> {
    // Bloom ping-pong buffers are true linear Rgba16Float HDR textures (never gamma-decode!)
    return max(textureSampleLevel(t_bloom, s_lin, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb, vec3<f32>(0.0));
}

fn load_depth_uv(uv: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(t_depth));
    let px = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    return textureLoad(t_depth, px, 0);
}

fn load_vm_depth_uv(uv: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(t_vm_depth));
    let px = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    return textureLoad(t_vm_depth, px, 0);
}

fn reconstruct_world_pos(uv: vec2<f32>, raw_d: f32) -> vec3<f32> {
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, (1.0 - uv.y) * 2.0 - 1.0, raw_d, 1.0);
    let w = u.inv_view_proj * ndc;
    return w.xyz / max(abs(w.w), 1e-5) * sign(w.w + 1e-7);
}

fn post_ign(px: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
}

// 12-tap dual-scale rotated Vogel-disk World-Space Horizon Contact Ambient Occlusion (SSAO/HBAO).
// Grounds buildings, tanks, trees, boulder skirts, and cliff bases/crevices with zero silhouette halos.
fn compute_contact_ssao(uv: vec2<f32>, px_pos: vec2<f32>, w_c: vec3<f32>, dist: f32, texel: vec2<f32>) -> f32 {
    let strength = u.eye_pos.w;
    if strength <= 0.01 || dist > 68.0 {
        return 1.0;
    }
    let dl = load_depth_uv(uv - vec2<f32>(texel.x, 0.0));
    let dr = load_depth_uv(uv + vec2<f32>(texel.x, 0.0));
    let du = load_depth_uv(uv - vec2<f32>(0.0, texel.y));
    let dd = load_depth_uv(uv + vec2<f32>(0.0, texel.y));
    if dl >= 0.9999 || dr >= 0.9999 || du >= 0.9999 || dd >= 0.9999 {
        return 1.0;
    }
    let wl = reconstruct_world_pos(uv - vec2<f32>(texel.x, 0.0), dl);
    let wr = reconstruct_world_pos(uv + vec2<f32>(texel.x, 0.0), dr);
    let wu = reconstruct_world_pos(uv - vec2<f32>(0.0, texel.y), du);
    let wd = reconstruct_world_pos(uv + vec2<f32>(0.0, texel.y), dd);
    // Pick the closer neighbor along each axis to prevent normal corruption at object silhouettes
    let dx = select(wr - w_c, w_c - wl, length(w_c - wl) < length(wr - w_c));
    let dy = select(wd - w_c, w_c - wu, length(w_c - wu) < length(wd - w_c));
    var n_c = cross(dx, dy);
    let n_len = length(n_c);
    if n_len < 1e-6 {
        return 1.0;
    }
    n_c = n_c / n_len;
    let to_eye = normalize(u.eye_pos.xyz - w_c);
    if dot(n_c, to_eye) < 0.0 {
        n_c = -n_c;
    }

    let rot = post_ign(px_pos) * 6.2831853;
    let rad_px = clamp(32.0 / max(dist, 2.0), 3.2, 20.0);
    var occ = 0.0;
    const GOLDEN: f32 = 2.3999632;
    for (var i = 0; i < 12; i = i + 1) {
        let fi = f32(i) + 0.5;
        let r = sqrt(fi / 12.0) * rad_px;
        let a = fi * GOLDEN + rot;
        let s_uv = clamp(uv + vec2<f32>(cos(a), sin(a)) * r * texel, vec2<f32>(0.001), vec2<f32>(0.999));
        let s_d = load_depth_uv(s_uv);
        if s_d >= 0.9999 {
            continue;
        }
        let w_s = reconstruct_world_pos(s_uv, s_d);
        let v = w_s - w_c;
        let d_len = length(v);
        if d_len > 0.038 && d_len < 2.15 {
            let dir = v / d_len;
            let horizon = max(dot(n_c, dir) - 0.13, 0.0);
            // Dual-scale falloff: crisp tight contact crease + broader architectural/cliff-foot grounding
            let tight_w = 1.0 - smoothstep(0.22, 0.78, d_len);
            let wide_w = (1.0 - smoothstep(0.65, 2.15, d_len)) * 0.58;
            occ += horizon * max(tight_w, wide_w);
        }
    }
    let dist_fade = 1.0 - smoothstep(38.0, 68.0, dist);
    return clamp(1.0 - (occ / 12.0) * strength * 1.92 * dist_fade, 0.38, 1.0);
}

// ---------------------------------------------------------------------------
// Pass 1: Soft-knee HDR bright extract (downsample into half-res Rgba16Float)
// ---------------------------------------------------------------------------
@fragment
fn fs_bloom_extract(in: VsOut) -> @location(0) vec4<f32> {
    let d = vec2<f32>(u.screen_info.x, u.screen_info.y) * 1.25;
    let c0 = sample_scene(in.uv);
    let c1 = sample_scene(in.uv + vec2<f32>(-d.x, -d.y));
    let c2 = sample_scene(in.uv + vec2<f32>(d.x, -d.y));
    let c3 = sample_scene(in.uv + vec2<f32>(-d.x, d.y));
    let c4 = sample_scene(in.uv + vec2<f32>(d.x, d.y));
    let avg = (c0 * 2.0 + c1 + c2 + c3 + c4) / 6.0;

    // True HDR soft-knee bright pass: only super-bright highlights (> 1.0) bloom cleanly
    let thresh = max(u.bloom.y + 0.18, 0.96);
    let knee = thresh * 0.30;
    let br = max(max(avg.r, avg.g), avg.b);
    let soft = clamp(br - thresh + knee, 0.0, 2.0 * knee);
    let contrib = max(soft * soft / max(4.0 * knee, 1e-4), br - thresh) / max(br, 1e-4);
    let bloom = avg * clamp(contrib, 0.0, 3.2);
    return vec4<f32>(bloom, 1.0);
}

// ---------------------------------------------------------------------------
// Pass 2: Separable 9-tap HDR Gaussian blur (t_bloom -> other Rgba16Float target)
// ---------------------------------------------------------------------------
@fragment
fn fs_bloom_blur(in: VsOut) -> @location(0) vec4<f32> {
    let is_h = u.bloom.w > 0.5;
    let radius = max(u.bloom.z, 0.5);
    let step_uv = select(
        vec2<f32>(0.0, u.screen_info.y * 2.0 * radius),
        vec2<f32>(u.screen_info.x * 2.0 * radius, 0.0),
        is_h,
    );
    var acc = sample_bloom_tex(in.uv) * 0.22702703;
    acc += (sample_bloom_tex(in.uv + step_uv * 1.38461538)
        + sample_bloom_tex(in.uv - step_uv * 1.38461538)) * 0.31621622;
    acc += (sample_bloom_tex(in.uv + step_uv * 3.23076923)
        + sample_bloom_tex(in.uv - step_uv * 3.23076923)) * 0.07027027;
    return vec4<f32>(acc, 1.0);
}

// ---------------------------------------------------------------------------
// Tone-mapping operators
// ---------------------------------------------------------------------------
fn tonemap_aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn tonemap_uncharted2_partial(x: vec3<f32>) -> vec3<f32> {
    let a = 0.15;
    let b = 0.50;
    let c = 0.10;
    let d = 0.20;
    let e = 0.02;
    let f = 0.30;
    return ((x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f)) - e / f;
}

fn tonemap_uncharted2(x: vec3<f32>) -> vec3<f32> {
    let curr = tonemap_uncharted2_partial(x * 1.55);
    let white_scale = vec3<f32>(1.0) / tonemap_uncharted2_partial(vec3<f32>(11.2));
    return clamp(curr * white_scale, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn tonemap_bsl(x: vec3<f32>) -> vec3<f32> {
    // Gentle BSL-style S-curve preserving bright sky blues and tank highlights.
    let v = max(x, vec3<f32>(0.0));
    let mapped = v / sqrt(v * v + vec3<f32>(0.88));
    return clamp(mapped * 1.03, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn tonemap_reinhard(x: vec3<f32>) -> vec3<f32> {
    let v = max(x, vec3<f32>(0.0));
    return clamp((v * (vec3<f32>(1.0) + v / vec3<f32>(4.2))) / (vec3<f32>(1.0) + v), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn apply_tonemap(x: vec3<f32>, mode: f32) -> vec3<f32> {
    if mode > 3.5 {
        return tonemap_reinhard(x);
    } else if mode > 2.5 {
        return tonemap_uncharted2(x);
    } else if mode > 1.5 {
        return tonemap_aces(x);
    } else if mode > 0.5 {
        return tonemap_bsl(x);
    }
    return clamp(x, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(123.34, 456.21));
    let r = q + dot(q, q + 45.32);
    return fract(r.x * r.y);
}

// True 3D cylindrical world-space rain sheet at radial distance `shell_d` around the camera.
// Reacts naturally to 3D pitch, yaw, camera motion & world depth occlusion!
fn rain_sheet_3d(
    az: f32,
    y_slope: f32,
    eye: vec3<f32>,
    t: f32,
    shell_d: f32,
    cols: f32,
    v_scale: f32,
    fall_speed: f32,
    slant: f32,
    density: f32,
    seed_off: f32,
) -> f32 {
    let world_y = eye.y + y_slope * shell_d;
    // Project camera horizontal movement onto cylinder wrap so walking/driving moves through rain sheets
    let eye_shift = (eye.x * cos(az) + eye.z * sin(az)) * 0.25;
    let u_cyl = az * cols / 6.2831853 + eye_shift + world_y * slant + seed_off;
    let v_cyl = world_y * v_scale + t * fall_speed + seed_off * 3.7;
    let cell = vec2<f32>(floor(u_cyl), floor(v_cyl));
    let f = vec2<f32>(fract(u_cyl), fract(v_cyl));
    let rnd = hash21(cell + vec2<f32>(seed_off * 11.3, shell_d));
    if rnd > density {
        return 0.0;
    }
    let x_pos = 0.20 + 0.60 * fract(rnd * 17.3);
    let dx = abs(f.x - x_pos);
    // Razor-fine glassy raindrop streak with bright bottom head & softly tapered tail
    let width = 0.019 + 0.012 * fract(rnd * 23.1);
    let core = smoothstep(width, 0.0, dx);
    let len_mask = smoothstep(0.08, 0.24, f.y) * smoothstep(0.92, 0.32, f.y);
    return core * len_mask * (0.38 + 0.62 * fract(rnd * 9.7));
}

// True 3D cylindrical world-space drifting snowflake sheet (used automatically on Snow maps!)
fn snow_sheet_3d(
    az: f32,
    y_slope: f32,
    eye: vec3<f32>,
    t: f32,
    shell_d: f32,
    cols: f32,
    fall_speed: f32,
    density: f32,
    seed_off: f32,
) -> f32 {
    let world_y = eye.y + y_slope * shell_d;
    let swirl = sin(world_y * 0.65 + t * 1.15 + seed_off * 5.0) * 0.42;
    let u_cyl = az * cols / 6.2831853 + swirl + t * 0.28 + seed_off;
    let v_cyl = world_y * 0.95 + t * fall_speed + seed_off * 2.9;
    let cell = vec2<f32>(floor(u_cyl), floor(v_cyl));
    let f = vec2<f32>(fract(u_cyl), fract(v_cyl)) - 0.5;
    let rnd = hash21(cell + vec2<f32>(seed_off * 7.1, shell_d));
    if rnd > density {
        return 0.0;
    }
    let off = vec2<f32>(fract(rnd * 13.7) - 0.5, fract(rnd * 29.3) - 0.5) * 0.52;
    let d = length(f - off);
    let rad = 0.13 + 0.07 * fract(rnd * 19.1);
    return smoothstep(rad, rad * 0.20, d) * (0.50 + 0.50 * fract(rnd * 7.1));
}

// ---------------------------------------------------------------------------
// Pass 3: Final MC Composite
// ---------------------------------------------------------------------------
@fragment
fn fs_mc_composite(in: VsOut) -> @location(0) vec4<f32> {
    let texel = vec2<f32>(u.screen_info.x, u.screen_info.y);
    var col = sample_scene(in.uv);
    let raw_d = load_depth_uv(in.uv);
    let is_sky = raw_d >= 0.99999;
    var w_pos = u.eye_pos.xyz + vec3<f32>(0.0, 100.0, 0.0);
    var world_dist = 999.0;
    var has_fog_surface = false;
    var horizon_fog_w = 1.0;
    if !is_sky {
        w_pos = reconstruct_world_pos(in.uv, raw_d);
        world_dist = length(w_pos - u.eye_pos.xyz);
        has_fog_surface = true;
    } else {
        // Reconstruct outer infinite ocean/land plane intersection so outer terrain & sea get
        // the EXACT SAME 3D exponential aerial perspective fog as the map — with a smooth
        // roll-off right at ray.y -> 0 so there is NEVER a hard 1-pixel horizon band!
        let p_near = reconstruct_world_pos(in.uv, 0.1);
        let p_far = reconstruct_world_pos(in.uv, 0.9);
        let ray = normalize(p_far - p_near);
        if ray.y < -0.002 {
            let plane_y = u.fog_color.w;
            let dist_plane = (plane_y - u.eye_pos.y) / ray.y;
            if dist_plane > 0.0 && dist_plane < 950.0 {
                w_pos = u.eye_pos.xyz + ray * dist_plane;
                world_dist = dist_plane;
                has_fog_surface = true;
                horizon_fog_w = smoothstep(-0.002, -0.022, ray.y);
            }
        }
    }

    // 0. First-Person Lens Effects (ONLY in 1P mode, strictly isolated from foreground weapon/viewmodel via t_vm_depth!)
    let is_vm_px = load_vm_depth_uv(in.uv) < 0.9999;
    if u.fps_lens.w > 0.5 && !is_vm_px {
        // 0a. First-Person Autofocus Depth of Field (golden-angle Vogel bokeh disk around crosshair focal plane)
        let dof_str = u.fps_lens.y;
        if dof_str > 0.01 {
            let center_d = load_depth_uv(vec2<f32>(0.5, 0.5));
            let focus_dist = select(
                clamp(length(reconstruct_world_pos(vec2<f32>(0.5, 0.5), center_d) - u.eye_pos.xyz), 2.5, 42.0),
                36.0,
                center_d >= 0.9999,
            );
            let sample_dist = select(world_dist, 64.0, is_sky);
            // Generous sharp focus band around aimed target so aiming stays razor-sharp!
            let rel_defocus = abs(sample_dist - focus_dist) / max(focus_dist * 0.92, 4.5);
            let coc = clamp(rel_defocus - 0.20, 0.0, 1.0) * dof_str;
            if coc > 0.025 {
                let max_r_px = coc * 5.2;
                let rot = post_ign(in.pos.xy) * 6.2831853;
                var dof_acc = col;
                var dof_w = 1.0;
                const GOLDEN_DOF: f32 = 2.3999632;
                for (var i = 0; i < 10; i = i + 1) {
                    let fi = f32(i) + 0.5;
                    let r = sqrt(fi / 10.0) * max_r_px;
                    let a = fi * GOLDEN_DOF + rot;
                    let s_uv = clamp(in.uv + vec2<f32>(cos(a), sin(a)) * r * texel, vec2<f32>(0.001), vec2<f32>(0.999));
                    // Never bleed first-person gun pixels into background bokeh!
                    if load_vm_depth_uv(s_uv) < 0.9999 {
                        continue;
                    }
                    let s_d = load_depth_uv(s_uv);
                    let s_dist = select(length(reconstruct_world_pos(s_uv, s_d) - u.eye_pos.xyz), 64.0, s_d >= 0.9999);
                    let s_coc = clamp(abs(s_dist - focus_dist) / max(focus_dist * 0.92, 4.5) - 0.16, 0.0, 1.0) * dof_str;
                    // Reject sharp foreground edges from bleeding onto defocused background
                    let w = select(smoothstep(0.01, 0.08, s_coc), 1.0, s_dist >= sample_dist - 0.6);
                    if w > 0.01 {
                        dof_acc += sample_scene(s_uv) * w;
                        dof_w += w;
                    }
                }
                col = dof_acc / dof_w;
            }
        }

        // 0b. First-Person 3D Camera Reprojection Motion Blur (smooth directional trails on turns & movement)
        let mb_str = u.fps_lens.x;
        if mb_str > 0.01 {
            let mb_pos = select(w_pos, u.eye_pos.xyz + normalize(reconstruct_world_pos(in.uv, 0.9) - reconstruct_world_pos(in.uv, 0.1)) * 120.0, is_sky);
            let prev_clip = u.prev_view_proj * vec4<f32>(mb_pos, 1.0);
            if prev_clip.w > 0.01 {
                let prev_ndc = prev_clip.xy / prev_clip.w;
                let prev_uv = vec2<f32>(prev_ndc.x * 0.5 + 0.5, 0.5 - prev_ndc.y * 0.5);
                var vel = (in.uv - prev_uv) * (mb_str * 0.62);
                let v_len = length(vel);
                if v_len > 0.0008 {
                    let max_v = 0.024;
                    if v_len > max_v {
                        vel = vel * (max_v / v_len);
                    }
                    let jit = post_ign(in.pos.xy) - 0.5;
                    var mb_acc = col;
                    var mb_w = 1.0;
                    for (var i = 1; i <= 6; i = i + 1) {
                        let t_s = (f32(i) + jit * 0.65) / 6.5;
                        let s_uv = clamp(in.uv - vel * t_s, vec2<f32>(0.001), vec2<f32>(0.999));
                        if load_vm_depth_uv(s_uv) < 0.9999 {
                            continue;
                        }
                        let w = 1.0 - t_s * 0.35;
                        mb_acc += sample_scene(s_uv) * w;
                        mb_w += w;
                    }
                    col = mb_acc / mb_w;
                }
            }
        }
    }

    // 1. Real Screen-Space Contact Ambient Occlusion (grounds buildings, tanks, trees, boulders, cliffs)
    // Preserve bright HDR emissives (explosions, arcs, muzzle flashes) so AO deepens shadows without dulling fire!
    if !is_sky && !is_vm_px {
        let ao = compute_contact_ssao(in.uv, in.pos.xy, w_pos, world_dist, texel);
        let emissive_keep = smoothstep(0.85, 1.65, max(max(col.r, col.g), col.b));
        let eff_ao = mix(ao, 1.0, emissive_keep);
        // Slight cool shadow-tint in occluded creases for natural sky-bounce realism
        let ao_rgb = mix(vec3<f32>(0.88, 0.92, 1.0), vec3<f32>(1.0), eff_ao) * eff_ao;
        col *= ao_rgb;
    }

    // 2. Cinematic selective HDR bloom (building windows, energy cores, explosions, arcs, sun glints)
    let bloom_str = u.bloom.x;
    if bloom_str > 0.002 {
        let b = sample_bloom_tex(in.uv);
        col += b * (bloom_str * 1.32);
    }

    // 3. True depth-occluded radial celestial godrays / light shafts + golden horizon Mie scatter
    let daylight = u.celestial.x;
    let twilight = u.celestial.y;
    let shaft_tint = mix(vec3<f32>(0.58, 0.74, 1.0), vec3<f32>(1.0, 0.94, 0.80), daylight);
    let glow_tint = mix(shaft_tint, vec3<f32>(1.0, 0.54, 0.22), twilight * 0.85);
    let sun_vis = u.sun.z;
    let shaft_mul = mix(0.46, 1.0, daylight) + twilight * 0.78;
    let shaft_str = u.sun.w * sun_vis * shaft_mul;
    if shaft_str > 0.004 || u.atmos.w * sun_vis > 0.004 {
        let sun_uv = u.sun.xy;
        let delta = sun_uv - in.uv;
        let dist = length(delta);
        if u.atmos.w * sun_vis > 0.004 {
            let sky_weight = select(0.45, 1.0, is_sky);
            let glow = exp(-dist * 2.5) * u.atmos.w * sun_vis * (0.30 + twilight * 0.36) * mix(0.42, 1.0, daylight) * sky_weight;
            col += glow_tint * glow;
        }
        if shaft_str > 0.004 {
            let jit = post_ign(in.pos.xy);
            let step_uv = delta * (0.42 / 10.0) * min(dist * 1.8, 1.0);
            var ray_occ = 0.0;
            var p = in.uv + step_uv * jit;
            var weight = 1.0;
            var w_sum = 0.0;
            for (var i = 0; i < 10; i = i + 1) {
                p += step_uv;
                if p.x >= 0.0 && p.x <= 1.0 && p.y >= 0.0 && p.y <= 1.0 {
                    let sd = load_depth_uv(p);
                    let sky_open = select(0.0, 1.0, sd >= 0.99985);
                    ray_occ += sky_open * weight;
                }
                w_sum += weight;
                weight *= 0.88;
            }
            let shaft_amt = (ray_occ / max(w_sum, 0.001)) * smoothstep(1.25, 0.04, dist);
            col += glow_tint * shaft_amt * (shaft_str * 0.34);
        }
    }

    // 4. True 3D World-Distance Exponential Aerial Perspective Fog
    // Applied identically to BOTH playable terrain/water AND outer infinite landscape/ocean,
    // kept crisp and clear near/mid-range so extended outer terrain stays visible (never pea-soup!).
    let fog_dens = u.atmos.x;
    if fog_dens > 0.002 && has_fog_surface {
        let fog_start = 26.0;
        let eff_dist = max(world_dist - fog_start, 0.0);
        let height_atten = exp(-max(w_pos.y - 0.5, 0.0) * 0.14);
        let weather_boost = 1.0 + twilight * 0.35 + u.celestial.w * 0.75;
        let haze = clamp((1.0 - exp(-eff_dist * fog_dens * 0.052 * weather_boost)) * height_atten * horizon_fog_w, 0.0, 0.68);
        // Subtle warm Mie sun scatter into distant aerial haze (always linearize CPU sRGB fog_color)
        let sun_scatter = exp(-length(u.sun.xy - in.uv) * 2.2) * sun_vis * (0.16 + twilight * 0.36);
        let fog_rgb = pow(max(u.fog_color.rgb, vec3<f32>(0.0)), vec3<f32>(2.2)) + glow_tint * sun_scatter * 0.20;
        col = mix(col, fog_rgb, haze);
    }

    // 5. Exposure & filmic tone mapping
    col *= u.grade.x;
    col = apply_tonemap(col, u.screen_info.w);

    // 6. Contrast around mid-grey
    let contrast = u.grade.y;
    col = clamp((col - vec3<f32>(0.18)) * contrast + vec3<f32>(0.18), vec3<f32>(0.0), vec3<f32>(1.0));

    // 7. Split-tone cool shadows / warm sunlit highlights
    let l = luma(col);
    let tint = mix(u.shadow_tint.rgb, u.highlight_tint.rgb, smoothstep(0.15, 0.82, l));
    col *= tint;

    // 8. Saturation + vibrance (protects already-saturated colors)
    let sat = u.grade.z;
    let vib = u.grade.w;
    let grey = vec3<f32>(luma(col));
    let max_c = max(max(col.r, col.g), col.b);
    let min_c = min(min(col.r, col.g), col.b);
    let chroma = max_c - min_c;
    let eff_sat = max(sat + vib * (1.0 - chroma), 0.0);
    col = clamp(mix(grey, col, eff_sat), vec3<f32>(0.0), vec3<f32>(1.0));

    // 9. True 3D Depth-Occluded Volumetric Rain & Snow (4 world-space cylindrical shells + distant rain mist!)
    // On Snow maps (`theater == 1.0`), Rain/Storm automatically precipitates as Snow just like Minecraft!
    let w_kind = u.weather.y;
    let w_int = clamp(u.weather.z, 0.0, 1.0);
    let w_flash = u.weather.w;
    let w_time = u.weather.x;
    let theater = u.shadow_tint.w;
    let is_snow_map = abs(theater - 1.0) < 0.25;
    let is_lunar_map = theater > 3.5;
    if w_kind > 0.5 && w_int > 0.01 && !is_lunar_map {
        let p_n = reconstruct_world_pos(in.uv, 0.1);
        let p_f = reconstruct_world_pos(in.uv, 0.9);
        let v_ray = normalize(p_f - p_n);
        let h_len = max(length(v_ray.xz), 0.12);
        let az = atan2(v_ray.x, v_ray.z);
        let y_slope = clamp(v_ray.y / h_len, -3.5, 3.5);
        let pole_fade = smoothstep(0.10, 0.44, h_len);
        let eff_world_d = select(world_dist, 80.0, is_sky);
        let use_snow = w_kind >= 2.5 || is_snow_map;
        let is_storm = w_kind > 1.5 && w_kind < 2.5;

        if !use_snow {
            // 3D Volumetric Rain: distant atmospheric rain-curtain mist + 4 depth-occluded 3D rain shells!
            let mist_f = clamp((1.0 - exp(-max(eff_world_d - 9.0, 0.0) * 0.019 * w_int * select(1.0, 1.45, is_storm))) * 0.34, 0.0, 0.36);
            let mist_col = mix(vec3<f32>(0.08, 0.11, 0.17), vec3<f32>(0.36, 0.42, 0.50), daylight) + vec3<f32>(0.18, 0.26, 0.44) * w_flash;
            if !is_vm_px {
                col = mix(col, mist_col, mist_f);
            }
            let cool_mul = mix(1.0, 0.92, w_int * select(0.5, 0.85, is_storm));
            col *= vec3<f32>(cool_mul * 0.96, cool_mul * 0.98, 1.0);

            if !is_vm_px && pole_fade > 0.01 {
                let dense = select(0.32, 0.48, is_storm) * w_int;
                let slant = select(0.28, 0.52, is_storm);
                var rain_acc = 0.0;
                // 4 concentric 3D cylindrical shells occluded strictly against real world geometry depth!
                let occ0 = smoothstep(2.6, 4.0, eff_world_d);
                let occ1 = smoothstep(6.8, 8.8, eff_world_d);
                let occ2 = smoothstep(13.2, 16.0, eff_world_d);
                let occ3 = smoothstep(22.5, 27.0, eff_world_d);
                if occ0 > 0.005 {
                    rain_acc += rain_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 3.6, 112.0, 1.48, 22.0, slant, dense * 0.68, 0.13) * 0.12 * occ0;
                }
                if occ1 > 0.005 {
                    rain_acc += rain_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 8.2, 168.0, 0.96, 17.5, slant, dense * 0.86, 1.47) * 0.10 * occ1;
                }
                if occ2 > 0.005 {
                    rain_acc += rain_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 15.0, 228.0, 0.64, 13.8, slant, dense * 0.92, 2.81) * 0.08 * occ2;
                }
                if occ3 > 0.005 {
                    rain_acc += rain_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 26.0, 296.0, 0.44, 10.6, slant, dense * 0.82, 4.19) * 0.06 * occ3;
                }
                let rain_lit = mix(vec3<f32>(0.28, 0.36, 0.50), vec3<f32>(0.76, 0.84, 0.94), daylight)
                    + vec3<f32>(0.24, 0.34, 0.54) * w_flash;
                col += rain_lit * rain_acc * pole_fade;
            }
            if w_flash > 0.01 {
                col += vec3<f32>(0.18, 0.26, 0.44) * w_flash * 0.05;
            }
        } else {
            // 3D Depth-Occluded Snowfall (automatically triggered on Snow maps when Rain/Storm is active!)
            let snow_mist = clamp((1.0 - exp(-max(eff_world_d - 10.0, 0.0) * 0.016 * w_int)) * 0.28, 0.0, 0.30);
            let snow_fog_col = mix(vec3<f32>(0.12, 0.16, 0.24), vec3<f32>(0.76, 0.82, 0.90), daylight);
            if !is_vm_px {
                col = mix(col, snow_fog_col, snow_mist);
            }
            if !is_vm_px && pole_fade > 0.01 {
                let dense = select(0.28, 0.44, is_storm) * w_int;
                var snow_acc = 0.0;
                if eff_world_d > 3.0 {
                    snow_acc += snow_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 3.5, 28.0, 1.55, dense * 0.85, 0.21) * 0.52;
                }
                if eff_world_d > 7.5 {
                    snow_acc += snow_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 8.0, 56.0, 1.25, dense * 0.95, 1.63) * 0.40;
                }
                if eff_world_d > 14.0 {
                    snow_acc += snow_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 15.0, 92.0, 1.00, dense * 0.85, 3.07) * 0.28;
                }
                if eff_world_d > 24.0 {
                    snow_acc += snow_sheet_3d(az, y_slope, u.eye_pos.xyz, w_time, 26.0, 138.0, 0.82, dense * 0.72, 4.53) * 0.18;
                }
                let flake_col = mix(vec3<f32>(0.48, 0.58, 0.76), vec3<f32>(0.96, 0.98, 1.0), daylight);
                col += flake_col * snow_acc * pole_fade;
            }
        }
    }

    // 10. Soft filmic vignette
    let vig_str = u.atmos.y;
    if vig_str > 0.002 {
        let d = (in.uv - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.15, 1.0);
        let vig = 1.0 - smoothstep(0.42, 0.92, length(d)) * vig_str;
        col *= vig;
    }

    return vec4<f32>(encode_out(col), 1.0);
}

// ---------------------------------------------------------------------------
// Pass 4: FXAA 3.11 Quality Edge Anti-Aliasing + AMD FidelityFX CAS Sharpening
// Eliminates jagged stair-steps on buildings/cranes/shorelines while making
// textures and contours razor-crisp without haloing or over-saturation.
// ---------------------------------------------------------------------------
fn fxaa_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn fxaa_pass(uv: vec2<f32>, texel: vec2<f32>) -> vec3<f32> {
    let rgb_m = sample_perceptual(uv);
    let rgb_n = sample_perceptual(uv + vec2<f32>(0.0, -texel.y));
    let rgb_s = sample_perceptual(uv + vec2<f32>(0.0, texel.y));
    let rgb_w = sample_perceptual(uv + vec2<f32>(-texel.x, 0.0));
    let rgb_e = sample_perceptual(uv + vec2<f32>(texel.x, 0.0));

    let lm = fxaa_luma(rgb_m);
    let ln = fxaa_luma(rgb_n);
    let ls = fxaa_luma(rgb_s);
    let lw = fxaa_luma(rgb_w);
    let le = fxaa_luma(rgb_e);

    let l_min = min(lm, min(min(ln, ls), min(lw, le)));
    let l_max = max(lm, max(max(ln, ls), max(lw, le)));
    let l_range = l_max - l_min;
    // Skip low-contrast flat regions (keeps sky/smooth gradients 100% untouched)
    if l_range < max(0.0312, l_max * 0.125) {
        return rgb_m;
    }

    let lnw = fxaa_luma(sample_perceptual(uv + vec2<f32>(-texel.x, -texel.y)));
    let lne = fxaa_luma(sample_perceptual(uv + vec2<f32>(texel.x, -texel.y)));
    let lsw = fxaa_luma(sample_perceptual(uv + vec2<f32>(-texel.x, texel.y)));
    let lse = fxaa_luma(sample_perceptual(uv + vec2<f32>(texel.x, texel.y)));

    let l_ns = ln + ls;
    let l_we = lw + le;
    let subpix_rcp_range = 1.0 / l_range;
    let subpix_nswe = l_ns + l_we;
    let edge_h1 = (-2.0 * lw) + (lnw + lsw);
    let edge_h2 = (-2.0 * lm) + l_ns;
    let edge_h3 = (-2.0 * le) + (lne + lse);
    let edge_h = abs(edge_h1) + abs(edge_h2) * 2.0 + abs(edge_h3);

    let edge_v1 = (-2.0 * ln) + (lnw + lne);
    let edge_v2 = (-2.0 * lm) + l_we;
    let edge_v3 = (-2.0 * ls) + (lsw + lse);
    let edge_v = abs(edge_v1) + abs(edge_v2) * 2.0 + abs(edge_v3);
    let is_horiz = edge_h >= edge_v;

    let l1 = select(lw, ln, is_horiz);
    let l2 = select(le, ls, is_horiz);
    let g1 = abs(l1 - lm);
    let g2 = abs(l2 - lm);
    let is1_steep = g1 >= g2;
    let g_scaled = 0.25 * max(g1, g2);

    var step_len = select(texel.x, texel.y, is_horiz);
    var l_local_avg = 0.0;
    if is1_steep {
        step_len = -step_len;
        l_local_avg = 0.5 * (l1 + lm);
    } else {
        l_local_avg = 0.5 * (l2 + lm);
    }

    var cur_uv = uv;
    if is_horiz {
        cur_uv.y += step_len * 0.5;
    } else {
        cur_uv.x += step_len * 0.5;
    }
    let off = select(vec2<f32>(0.0, texel.y), vec2<f32>(texel.x, 0.0), is_horiz);
    var uv1 = cur_uv - off;
    var uv2 = cur_uv + off;
    var l_end1 = fxaa_luma(sample_perceptual(uv1)) - l_local_avg;
    var l_end2 = fxaa_luma(sample_perceptual(uv2)) - l_local_avg;
    var done1 = abs(l_end1) >= g_scaled;
    var done2 = abs(l_end2) >= g_scaled;

    // 6-step bilateral edge endpoint search for smooth long diagonal silhouettes
    var step_mul = array<f32, 6>(1.0, 1.5, 2.0, 2.0, 4.0, 8.0);
    for (var i = 0; i < 6; i = i + 1) {
        if done1 && done2 {
            break;
        }
        let m = step_mul[i];
        if !done1 {
            uv1 -= off * m;
            l_end1 = fxaa_luma(sample_perceptual(uv1)) - l_local_avg;
            done1 = abs(l_end1) >= g_scaled;
        }
        if !done2 {
            uv2 += off * m;
            l_end2 = fxaa_luma(sample_perceptual(uv2)) - l_local_avg;
            done2 = abs(l_end2) >= g_scaled;
        }
    }

    let d1 = select(uv.y - uv1.y, uv.x - uv1.x, is_horiz);
    let d2 = select(uv2.y - uv.y, uv2.x - uv.x, is_horiz);
    let is_dir1 = d1 < d2;
    let d_final = min(d1, d2);
    let edge_thick = max(d1 + d2, 1e-5);
    let pix_off = -d_final / edge_thick + 0.5;
    let lm_smaller = lm < l_local_avg;
    let correct_var = (select(l_end2, l_end1, is_dir1) < 0.0) != lm_smaller;
    var final_off = select(0.0, pix_off, correct_var);

    // Sub-pixel aliasing blend (gentle 0.55 cap preserves crisp voxel/text detail!)
    let l_avg_all = (1.0 / 12.0) * (2.0 * subpix_nswe + lnw + lne + lsw + lse);
    let subpix1 = clamp(abs(l_avg_all - lm) * subpix_rcp_range, 0.0, 1.0);
    let subpix2 = (-2.0 * subpix1 + 3.0) * subpix1 * subpix1;
    let subpix_off = subpix2 * subpix2 * 0.55;
    final_off = max(final_off, subpix_off);

    var final_uv = uv;
    if is_horiz {
        final_uv.y += final_off * step_len;
    } else {
        final_uv.x += final_off * step_len;
    }
    return sample_perceptual(final_uv);
}

@fragment
fn fs_fxaa_cas(in: VsOut) -> @location(0) vec4<f32> {
    let texel = vec2<f32>(u.screen_info.x, u.screen_info.y);
    let center = fxaa_pass(in.uv, texel);
    let raw_d = load_depth_uv(in.uv);
    let is_sky = raw_d >= 0.99999;

    // AMD FidelityFX CAS (Contrast-Adaptive Sharpening) on non-sky pixels:
    // sharpens fine textures & contours cleanly WITHOUT ringing or exaggerating jaggies!
    let sharp = clamp(u.atmos.z, 0.0, 0.85);
    if sharp <= 0.005 || is_sky {
        return vec4<f32>(encode_from_perceptual(center), 1.0);
    }
    let n = sample_perceptual(in.uv + vec2<f32>(0.0, -texel.y));
    let s = sample_perceptual(in.uv + vec2<f32>(0.0, texel.y));
    let w = sample_perceptual(in.uv + vec2<f32>(-texel.x, 0.0));
    let e = sample_perceptual(in.uv + vec2<f32>(texel.x, 0.0));

    let mn = min(center, min(min(n, s), min(w, e)));
    let mx = max(center, max(max(n, s), max(w, e)));
    let amp = clamp(min(mn, vec3<f32>(1.0) - mx) / max(mx, vec3<f32>(1e-4)), vec3<f32>(0.0), vec3<f32>(1.0));
    let sqrt_amp = sqrt(amp);
    let peak = -1.0 / mix(8.0, 4.6, clamp(sharp * 1.35, 0.0, 1.0));
    let weight = sqrt_amp * peak;
    let out_c = clamp((center + (n + s + w + e) * weight) / (vec3<f32>(1.0) + 4.0 * weight), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(encode_from_perceptual(out_c), 1.0);
}
