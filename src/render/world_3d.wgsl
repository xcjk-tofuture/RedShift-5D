// 3D Tactical World Rendering Shaders:
//   1. Terrain heightmap mesh (TileAtlas RGBA + slope normals + cell lighting + sRGB decode)
//   2. True 3D VXL+HVA voxel meshes (PaletteSet theater/UNITSNO + house ramp + N·L shading)
//   3. 3D SHP Billboards (SpriteAtlas R8Uint + palette rows for buildings, infantry, trees, FX)

struct CombatLight {
    start_radius: vec4<f32>,
    end_power: vec4<f32>,
    color: vec4<f32>,
};

struct Wake {
    position_size: vec4<f32>,
    dir_phase: vec4<f32>,
};

struct Camera3DUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    sun_dir: vec4<f32>,
    params: vec4<f32>, // x = terrain_ambient, y = terrain_diffuse, z = voxel_ambient, w = voxel_diffuse
    fog_info: vec4<f32>, // x = map_w, y = map_h, z = 0 off, 1 fog + bounds, -1 bounds only, w = first-person GLB pass
    sky_params: vec4<f32>, // time, style, map ambient, theater
    light_count: vec4<u32>,
    lights: array<CombatLight,32>,
    water_eye: vec4<f32>,
    water_params: vec4<f32>,
    waves: array<Wake,16>,
    mc_env: vec4<f32>, // x = cloud_density, y = water_reflect_boost, z = foliage_wind, w = weather_kind
    mc_fx: vec4<f32>,  // x = weather_intensity, y = wetness, z = lightning_flash, w = mc_enabled
    mc_sky: vec4<f32>, // x = time_of_day_hours, y = daylight, z = twilight, w = pack_style_id
    mc_sun_pos: vec4<f32>, // xyz = true solar dir (negative y at night), w = sun_elevation
    mc_light_col: vec4<f32>, // rgb = active key light color (sun/moon), w = key light strength
    mc_fog: vec4<f32>, // x = fog_density, y = cloud_shadows_strength, z = puddle_strength, w = shadow_softness
    mc_wonders: vec4<f32>, // x = aurora_strength, y = milkyway_strength, z = meteor_enabled, w = terrain_relief
    mc_water: vec4<f32>,   // x = wave_freq, y = wave_amp, z = wave_speed, w = caustics
    mc_atmos: vec4<f32>,   // x = cloud_height, y = cloud_speed, z = star_brightness, w = night_brightness
};

@group(0) @binding(0) var<uniform> cam: Camera3DUniform;
@group(0) @binding(1) var t_fog_map: texture_2d<f32>;
@group(0) @binding(2) var s_fog_map: sampler;
@group(0) @binding(3) var t_border_biome: texture_2d<f32>;

// ===========================================================================
// 0. Procedural Atmospheric 3D Skybox (RA2 Sunlit Sky, Sun Corona & Clouds)
// ===========================================================================

struct SkyVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_skybox(@builtin(vertex_index) idx: u32) -> SkyVertexOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: SkyVertexOut;
    let p = pos[idx];
    out.clip_pos = vec4<f32>(p, 1.0, 1.0);
    out.ndc = p;
    return out;
}

fn sky_hash(p: vec2<f32>) -> f32 {
    // Every cell sharing a lattice point must produce the same value, even
    // when the backend fuses floating point operations at different corners.
    let cell = bitcast<vec2<u32>>(vec2<i32>(p));
    var h = (cell.x * 0x9e3779b9u) ^ (cell.y * 0x85ebca6bu);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    return f32((h ^ (h >> 16u)) >> 8u) / 16777216.0;
}

fn sky_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0) - 2.0 * f);
    let a = sky_hash(i);
    let b = sky_hash(i + vec2<f32>(1.0, 0.0));
    let c = sky_hash(i + vec2<f32>(0.0, 1.0));
    let d = sky_hash(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn sky_fbm(p: vec2<f32>) -> f32 {
    var v = 0.0;
    var amp = 0.5;
    var q = p;
    for (var i = 0; i < 4; i = i + 1) {
        v = v + amp * sky_noise(q);
        q = vec2<f32>(0.8*q.x - 0.6*q.y, 0.6*q.x + 0.8*q.y) * 2.03 + vec2<f32>(17.3, 9.7);
        amp = amp * 0.5;
    }
    return v;
}

// Sculpted 5-octave domain-warped billow FBM for realistic Parallax-Incursion cumulus clouds
// (crisp puff silhouettes + fine sunlit ridges, zero blurry cotton blobs).
fn sky_cloud_fbm(p: vec2<f32>) -> f32 {
    let warp = vec2<f32>(
        sky_noise(p * 0.62 + vec2<f32>(3.1, 7.4)) - 0.5,
        sky_noise(p * 0.62 + vec2<f32>(-5.8, 2.3)) - 0.5,
    ) * 0.55;
    var q = p + warp;
    var v = 0.0;
    var amp = 0.52;
    for (var i = 0; i < 5; i = i + 1) {
        let n = sky_noise(q);
        // Billow shaping on mid/high octaves gives crisp cauliflower cumulus tufts
        let shaped = select(n, 1.0 - abs(n * 2.0 - 1.0) * 0.65, i >= 1);
        v = v + amp * shaped;
        q = vec2<f32>(0.8*q.x - 0.6*q.y, 0.6*q.x + 0.8*q.y) * 2.12 + vec2<f32>(13.7, 8.9);
        amp = amp * 0.48;
    }
    return v;
}

// Seamless endless outer landscape matching the adjacent map border biome (Option A).
// Crisp high-frequency ground detail matches playable map terrain under both shaders ON & OFF,
// with ZERO giant blurry haze and ZERO fake night white blocks!
fn outer_horizon_land(far_pos: vec3<f32>, dist_plane: f32, biome_rgb: vec3<f32>, mc_on: bool) -> vec3<f32> {
    let p = far_pos.xz;
    let is_snow = cam.sky_params.w == 1.0;
    let is_desert = cam.sky_params.w == 2.0;
    let is_urban = cam.sky_params.w == 3.0;
    let is_lunar = cam.sky_params.w == 4.0;
    let close_detail = 1.0 - smoothstep(14.0, 68.0, dist_plane);
    let mid_detail = 1.0 - smoothstep(32.0, 175.0, dist_plane);

    // Multi-scale crisp ground grain matching RA2 tile resolution up close & rolling terrain afar
    let macro_n = sky_fbm(p * 0.08 + vec2<f32>(3.1, -5.7));
    let clump_n = sky_fbm(p * 0.48 + vec2<f32>(-4.2, 7.9));
    let turf_n = sky_fbm(p * 2.65 + vec2<f32>(1.7, 2.3));
    let blade_n = sky_noise(p * 11.5 + vec2<f32>(6.4, -3.8));
    let fine_n = sky_noise(p * 24.0 - vec2<f32>(2.1, 8.3));

    var albedo = biome_rgb * (
        0.84
        + 0.28 * macro_n
        + (clump_n - 0.5) * 0.22 * mid_detail
        + (turf_n - 0.5) * 0.26 * close_detail
        + (blade_n - 0.5) * 0.18 * close_detail
        + (fine_n - 0.5) * 0.10 * close_detail
    );

    if is_urban {
        // Crisp natural urban park grass + earthy soil & weathered pavement patches (ZERO glowing white blocks!)
        let soil_w = smoothstep(0.54, 0.78, clump_n) * (0.45 + 0.55 * close_detail);
        let park_grass = vec3<f32>(0.34, 0.44, 0.22) * (0.78 + 0.44 * turf_n + (blade_n - 0.5) * 0.22 * close_detail);
        let earth_soil = vec3<f32>(0.48, 0.41, 0.30) * (0.84 + 0.30 * blade_n);
        let paved = vec3<f32>(0.42, 0.43, 0.44) * (0.88 + 0.20 * fine_n);
        let is_pave = smoothstep(0.56, 0.76, macro_n);
        let natural_u = mix(mix(park_grass, earth_soil, soil_w * 0.65), paved, is_pave * 0.55);
        albedo = mix(albedo, natural_u, 0.52);
    } else if is_desert {
        let ripple = sin(dot(p, vec2<f32>(4.6, 3.1)) + clump_n * 3.0) * 0.08 * close_detail;
        let dune = sin(dot(p, vec2<f32>(0.26, 0.18)) + macro_n * 3.0) * 0.08 * mid_detail;
        albedo *= 1.0 + dune + ripple;
    } else if is_snow {
        let drift = (macro_n - 0.5) * 0.16 + (turf_n - 0.5) * 0.10 * close_detail;
        albedo = clamp(albedo + vec3<f32>(drift * 0.85, drift * 0.92, drift), vec3<f32>(0.0), vec3<f32>(1.0));
    } else if !is_lunar {
        // Temperate: crisp meadow grass + warm ochre dirt patches matching interior RA2 grass tiles
        let dirt_w = smoothstep(0.58, 0.80, clump_n) * 0.55;
        let warm_dirt = vec3<f32>(0.54, 0.46, 0.31) * (0.82 + 0.34 * blade_n);
        let lush_turf = albedo * vec3<f32>(0.90, 1.04, 0.84);
        albedo = mix(lush_turf, warm_dirt, dirt_w);
    }
    albedo = clamp(albedo, vec3<f32>(0.04), vec3<f32>(0.96));

    // Crisp multi-scale analytical terrain normal (macro hills + close grass/soil relief)
    let eps_m = 0.65;
    let h0 = sky_fbm(p * 0.09 + vec2<f32>(3.1, -5.7));
    let hx = sky_fbm((p + vec2<f32>(eps_m, 0.0)) * 0.09 + vec2<f32>(3.1, -5.7));
    let hz = sky_fbm((p + vec2<f32>(0.0, eps_m)) * 0.09 + vec2<f32>(3.1, -5.7));
    let eps_f = 0.09;
    let f0 = sky_fbm(p * 2.65 + vec2<f32>(1.7, 2.3));
    let fx = sky_fbm((p + vec2<f32>(eps_f, 0.0)) * 2.65 + vec2<f32>(1.7, 2.3));
    let fz = sky_fbm((p + vec2<f32>(0.0, eps_f)) * 2.65 + vec2<f32>(1.7, 2.3));
    let slope_m = select(0.58, 0.28, is_urban) * (0.30 + 0.70 * mid_detail);
    let slope_f = 0.14 * close_detail;
    let ln = normalize(vec3<f32>(
        (h0 - hx) * slope_m / eps_m + (f0 - fx) * slope_f / eps_f,
        1.0,
        (h0 - hz) * slope_m / eps_m + (f0 - fz) * slope_f / eps_f,
    ));

    if mc_on {
        return mc_relight(albedo, far_pos, ln, 0.0, 0.05, 24.0, true, 2u);
    }
    return shade_surface_style(albedo, ln, cam.params.x, cam.params.y, true);
}

@fragment
fn fs_skybox(in: SkyVertexOut) -> @location(0) vec4<f32> {
    let p_near = cam.inv_view_proj * vec4<f32>(in.ndc, 0.1, 1.0);
    let p_far = cam.inv_view_proj * vec4<f32>(in.ndc, 0.9, 1.0);
    let ray = normalize(p_far.xyz / p_far.w - p_near.xyz / p_near.w);
    var col = sky_radiance(ray);

    // Seamless Adaptive Infinite Horizon (Option A):
    // Water edges extend seamlessly into infinite ocean (exact shared mc_water_surface_core),
    // while Urban/Temperate/Desert/Snow inland edges extend seamlessly into matching endless landscape!
    if ray.y < -0.002 && cam.fog_info.w < 0.5 {
        let plane_y = cam.water_params.x;
        let eye_y = cam.water_eye.y;
        let dist_plane = (plane_y - eye_y) / ray.y;
        if dist_plane > 0.0 && dist_plane < 950.0 {
            let far_pos = vec3<f32>(cam.water_eye.x + ray.x * dist_plane, plane_y, cam.water_eye.z + ray.z * dist_plane);
            let mc_on = cam.mc_fx.w > 0.5;
            var biome = vec4<f32>(0.18, 0.24, 0.34, 1.0);
            if cam.fog_info.z != 0.0 {
                let b_uv = clamp(far_pos.xz / max(cam.fog_info.xy, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
                let sampled = textureSampleLevel(t_border_biome, s_fog_map, b_uv, 0.0);
                if sampled.r + sampled.g + sampled.b + sampled.a > 0.001 {
                    biome = sampled;
                }
            }
            let water_w = smoothstep(0.16, 0.84, biome.a);
            let horiz_sky = select(
                sky_radiance(normalize(vec3<f32>(ray.x, max(abs(ray.y) * 0.12, 0.02), ray.z))),
                mc_sky_radiance_ex(normalize(vec3<f32>(ray.x, max(abs(ray.y) * 0.08, 0.015), ray.z)), 2),
                mc_on,
            );
            var ocean_col = vec3<f32>(0.0);
            if water_w > 0.005 {
                if mc_on {
                    ocean_col = mc_water_surface_core(far_pos, 10.0, vec3<f32>(1.0), false, vec3<f32>(0.0), 0.0).color;
                } else {
                    let daylight = smoothstep(0.30, 0.95, cam.sky_params.z);
                    let snow = cam.sky_params.w == 1.0;
                    let desert = cam.sky_params.w == 2.0;
                    var deep_sea = mix(
                        vec3<f32>(0.012, 0.025, 0.056),
                        vec3<f32>(0.055, 0.095, 0.175),
                        daylight,
                    );
                    if snow {
                        deep_sea = mix(vec3<f32>(0.025, 0.045, 0.085), vec3<f32>(0.10, 0.18, 0.28), daylight);
                    } else if desert {
                        deep_sea = mix(vec3<f32>(0.06, 0.05, 0.06), vec3<f32>(0.36, 0.30, 0.22), daylight);
                    }
                    let fres = clamp(0.06 + 0.78 * pow(1.0 - clamp(-ray.y, 0.0, 1.0), 4.0), 0.06, 0.88);
                    ocean_col = mix(deep_sea, horiz_sky, fres);
                }
            }
            var land_col = vec3<f32>(0.0);
            if water_w < 0.995 {
                land_col = outer_horizon_land(far_pos, dist_plane, biome.rgb, mc_on);
            }
            let surface_col = mix(land_col, ocean_col, water_w);
            let far_horizon = select(
                smoothstep(70.0, 290.0, dist_plane),
                smoothstep(130.0, 420.0, dist_plane),
                mc_on,
            );
            col = mix(surface_col, horiz_sky, far_horizon);
        }
    }
    // Screen-space Interleaved Gradient Noise dither breaks 8-bit dark sky banding with zero moire
    let ign = fract(52.9829189 * fract(dot(in.clip_pos.xy, vec2<f32>(0.06711056, 0.00583715))));
    let dither = (ign - 0.5) * (1.0 / 255.0);
    return vec4<f32>(max(out_scene_rgb(col) + vec3<f32>(dither), vec3<f32>(0.0)), 1.0);
}

fn mc_hash31(p: vec3<f32>) -> f32 {
    var q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yxz + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn mc_ign(ray: vec3<f32>) -> f32 {
    // Stable pseudo-blue-noise jitter in direction space (eliminates volumetric cloud slice banding)
    let p = vec2<f32>(atan2(ray.z, ray.x) * 430.0, ray.y * 520.0);
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn mc_starfield_and_milkyway(ray: vec3<f32>, night_vis: f32, time_secs: f32) -> vec3<f32> {
    if night_vis <= 0.005 || ray.y <= -0.02 {
        return vec3<f32>(0.0);
    }
    let horizon_fade = smoothstep(0.02, 0.26, max(ray.y, 0.0));
    var out_col = vec3<f32>(0.0);

    // Subtle Milky Way dust band (real Complementary / BSL style, only when enabled & truly night)
    let mw_str = cam.mc_wonders.y;
    if mw_str > 0.01 {
        let mw_axis = normalize(vec3<f32>(0.36, 0.58, -0.73));
        let plane_d = abs(dot(ray, mw_axis));
        let band = exp(-plane_d * plane_d * 20.0);
        let mw_uv = vec2<f32>(atan2(ray.z, ray.x) * 2.2, ray.y * 3.4 + dot(ray, mw_axis) * 2.4);
        let dust = sky_fbm(mw_uv * 2.0 + vec2<f32>(4.2, 8.7));
        let rift = sky_fbm(mw_uv * 4.0 + vec2<f32>(-2.1, 3.9));
        let core = smoothstep(0.32, 0.80, dust) * (0.45 + 0.55 * smoothstep(0.30, 0.76, rift)) * band;
        let mw_col = mix(vec3<f32>(0.14, 0.20, 0.42), vec3<f32>(0.36, 0.30, 0.52), dust);
        out_col += mw_col * core * (0.38 * mw_str);
    }

    // Primary crisp colored stars (blue-white / pure white / warm gold)
    let p1 = ray * 165.0;
    let id1 = floor(p1);
    let f1 = fract(p1) - 0.5;
    let r1 = mc_hash31(id1);
    if r1 > 0.958 {
        let off = (vec3<f32>(fract(r1 * 19.3), fract(r1 * 37.7), fract(r1 * 71.1)) - 0.5) * 0.52;
        let d = length(f1 - off);
        let tw = 0.65 + 0.35 * sin(time_secs * (1.8 + fract(r1 * 11.3) * 2.8) + r1 * 41.0);
        let star_mask = smoothstep(0.25, 0.03, d);
        let temp = fract(r1 * 13.9);
        let s_col = mix(vec3<f32>(0.68, 0.84, 1.0), vec3<f32>(1.0, 0.86, 0.64), smoothstep(0.3, 0.85, temp));
        out_col += s_col * star_mask * tw * (1.0 + 1.5 * smoothstep(0.958, 0.998, r1));
    }

    // Secondary fine dense background starfield
    let p2 = ray * 290.0;
    let id2 = floor(p2);
    let f2 = fract(p2) - 0.5;
    let r2 = mc_hash31(id2 + vec3<f32>(19.1, 7.3, 3.7));
    if r2 > 0.950 {
        let d2 = length(f2);
        out_col += vec3<f32>(0.78, 0.86, 1.0) * smoothstep(0.28, 0.04, d2) * 0.62;
    }

    return out_col * horizon_fade * night_vis * max(cam.mc_atmos.z, 0.0);
}

fn mc_aurora(ray: vec3<f32>, night_vis: f32, rain_dim: f32, time_secs: f32) -> vec3<f32> {
    let str = cam.mc_wonders.x;
    let vis = night_vis * str * max(1.0 - rain_dim * 1.45, 0.0);
    if vis <= 0.01 || ray.y <= 0.03 {
        return vec3<f32>(0.0);
    }
    let h = max(ray.y, 0.03);
    var acc = vec3<f32>(0.0);
    let az_base = vec2<f32>(ray.x, ray.z) / (h + 0.22);
    for (var i = 0; i < 4; i = i + 1) {
        let fi = f32(i);
        let alt_band = 0.22 + fi * 0.14;
        let flow = vec2<f32>(time_secs * (0.045 + fi * 0.012), -time_secs * 0.02);
        let wave = sin(az_base.x * (1.8 + fi * 0.5) + time_secs * 0.35 + fi * 2.1) * 0.38
            + cos(az_base.y * 1.4 - time_secs * 0.28) * 0.24;
        let curtain_coord = vec2<f32>(az_base.x * 1.45 + wave, az_base.y * 1.2) + flow;
        let ridge = abs(fract(curtain_coord.x * 0.28 + fi * 0.31) - 0.5);
        let curtain = exp(-ridge * ridge * 22.0);
        let rays = 0.55 + 0.45 * sky_noise(vec2<f32>(curtain_coord.x * 6.0, h * 1.4 + fi * 3.0));
        let vert = smoothstep(0.08, alt_band + 0.04, h) * (1.0 - smoothstep(alt_band + 0.08, 0.90, h));
        let grad = smoothstep(0.10, 0.56, h);
        // Bottom bright emerald-green -> mid cyan -> upper magenta-violet
        let a_col = mix(
            mix(vec3<f32>(0.10, 0.96, 0.54), vec3<f32>(0.14, 0.72, 1.0), grad),
            vec3<f32>(0.62, 0.24, 0.94),
            smoothstep(0.46, 0.84, h),
        );
        acc += a_col * curtain * rays * vert * (0.28 - fi * 0.03);
    }
    return acc * vis;
}

fn mc_meteors(ray: vec3<f32>, night_vis: f32, rain_dim: f32, time_secs: f32) -> vec3<f32> {
    if cam.mc_wonders.z < 0.5 || night_vis <= 0.05 || rain_dim > 0.5 || ray.y <= 0.08 {
        return vec3<f32>(0.0);
    }
    var glow = vec3<f32>(0.0);
    // Two staggered repeating shooting star tracks so a crisp meteor streaks across regularly
    for (var m = 0; m < 2; m = m + 1) {
        let fm = f32(m);
        let period = 5.4 + fm * 2.1;
        let slot = floor(time_secs / period + fm * 0.53);
        let phase = fract(time_secs / period + fm * 0.53);
        if phase > 0.34 { continue; }
        let t = phase / 0.34;
        let seed = mc_hash31(vec3<f32>(slot, fm * 13.7, 7.3));
        let start = normalize(vec3<f32>((seed - 0.5) * 1.4, 0.52 + fract(seed * 7.1) * 0.30, -0.82 - fract(seed * 3.7) * 0.25));
        let end = normalize(start + vec3<f32>(0.42 - fract(seed * 19.3) * 0.84, -0.34, 0.08));
        let head = normalize(mix(start, end, t));
        let tail_start = normalize(mix(start, end, max(t - 0.26, 0.0)));
        let seg = head - tail_start;
        let seg_len = max(length(seg), 0.0001);
        let s_dir = seg / seg_len;
        let proj = clamp(dot(ray - tail_start, s_dir), 0.0, seg_len);
        let closest = tail_start + s_dir * proj;
        let dist = length(ray - closest);
        let along = proj / seg_len;
        let width = mix(0.0012, 0.0052, along);
        let streak = exp(-dist * dist / (width * width)) * along * along;
        let head_flare = exp(-length(ray - head) * 145.0) * 1.8;
        let fade = smoothstep(0.0, 0.14, t) * (1.0 - smoothstep(0.75, 1.0, t));
        let m_col = mix(vec3<f32>(0.46, 0.84, 1.0), vec3<f32>(1.0, 0.96, 0.86), along);
        glow += m_col * (streak * 1.15 + head_flare) * fade;
    }
    return glow * night_vis * (1.0 - rain_dim);
}

fn mc_moon_disc(ray: vec3<f32>, moon_dir: vec3<f32>, night_vis: f32, rain_dim: f32) -> vec3<f32> {
    let vis = night_vis * max(1.0 - rain_dim * 1.35, 0.0);
    if vis <= 0.005 || moon_dir.y < -0.08 {
        return vec3<f32>(0.0);
    }
    let m_dot = max(dot(ray, moon_dir), 0.0);
    // Smooth angular Gaussian glow eliminates hard quantized ring halos around the moon
    let ang = acos(clamp(m_dot, -1.0, 1.0));
    let halo = (0.095 * exp(-ang * 5.2) + 0.16 * exp(-ang * 16.5)) * vis;
    let disc_mask = smoothstep(0.9987, 0.9993, m_dot) * vis;
    var disc_col = vec3<f32>(0.0);
    if disc_mask > 0.001 {
        let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(moon_dir.y) > 0.95);
        let right = normalize(cross(up_ref, moon_dir));
        let up = cross(moon_dir, right);
        let local_uv = vec2<f32>(dot(ray - moon_dir, right), dot(ray - moon_dir, up)) * 34.0;
        let mare = sky_fbm(local_uv + vec2<f32>(2.4, 5.1));
        let lunar_tex = mix(vec3<f32>(0.74, 0.78, 0.86), vec3<f32>(0.98, 0.99, 1.0), smoothstep(0.28, 0.74, mare));
        disc_col = lunar_tex * disc_mask * 1.25;
    }
    return disc_col + vec3<f32>(0.62, 0.74, 0.92) * halo;
}

fn mc_sky_radiance_ex(ray: vec3<f32>, cloud_steps: i32) -> vec3<f32> {
    let elev = clamp(ray.y, -1.0, 1.0);
    let height = max(elev, 0.0);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let pack_id = cam.mc_sky.w;
    let lunar = cam.sky_params.w == 4.0;
    let t_secs = cam.sky_params.x;

    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let moon_dir = -true_sun;
    let sun_dot = max(dot(ray, true_sun), 0.0);
    let moon_dot = max(dot(ray, moon_dir), 0.0);

    let is_rain = cam.mc_env.w > 0.5 && cam.mc_env.w < 2.5;
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5;
    let rain_dim = select(0.0, clamp(cam.mc_fx.x * select(0.36, 0.60, is_storm), 0.0, 0.68), is_rain);
    let flash = cam.mc_fx.z;
    let night_vis = clamp(1.0 - daylight * 1.05 - twilight * 0.35, 0.0, 1.0);

    // Pack-specific sky palettes, Rayleigh height exponents, ozone bands & Mie scattering
    // Style codes: 1=BSL, 2=Complementary, 3=Sildur/SDV, 4=SEUS/Bliss, 5=Photon, 6=Solas, 7=MakeUp
    var day_zen = vec3<f32>(0.16, 0.44, 0.86);
    var day_hor = vec3<f32>(0.76, 0.88, 0.96);
    var dusk_zen = vec3<f32>(0.16, 0.22, 0.48);
    var dusk_hor = vec3<f32>(1.00, 0.58, 0.30);
    var dusk_anti = vec3<f32>(0.48, 0.36, 0.62);
    let night_lift = max(cam.mc_atmos.w, 0.35);
    var night_zen = vec3<f32>(0.036, 0.056, 0.118) * night_lift;
    var night_hor = vec3<f32>(0.095, 0.145, 0.255) * night_lift;
    var rayleigh_pow = 0.54;
    var mie_exp = 5.5;
    var mie_gain = 0.30;
    var ozone_col = vec3<f32>(0.0);
    if pack_id > 1.5 && pack_id < 2.5 {
        // 2 = Complementary: crisp electric sapphire zenith & crystal turquoise horizon, tight clean Mie
        day_zen = vec3<f32>(0.04, 0.30, 0.94);
        day_hor = vec3<f32>(0.48, 0.88, 1.00);
        dusk_zen = vec3<f32>(0.07, 0.16, 0.54);
        dusk_hor = vec3<f32>(1.00, 0.66, 0.32);
        dusk_anti = vec3<f32>(0.22, 0.44, 0.72);
        night_zen = vec3<f32>(0.024, 0.052, 0.135) * night_lift;
        night_hor = vec3<f32>(0.082, 0.175, 0.320) * night_lift;
        rayleigh_pow = 0.46;
        mie_exp = 8.5;
        mie_gain = 0.22;
    } else if pack_id > 2.5 && pack_id < 3.5 {
        // 3 = Sildur's Vibrant / SuperDuper: blazing golden-warm horizon, huge broad Mie sun scatter
        day_zen = vec3<f32>(0.09, 0.44, 0.92);
        day_hor = vec3<f32>(0.96, 0.88, 0.72);
        dusk_zen = vec3<f32>(0.18, 0.12, 0.34);
        dusk_hor = vec3<f32>(1.00, 0.42, 0.14);
        dusk_anti = vec3<f32>(0.50, 0.24, 0.38);
        night_zen = vec3<f32>(0.040, 0.042, 0.118) * night_lift;
        night_hor = vec3<f32>(0.12, 0.10, 0.24) * night_lift;
        rayleigh_pow = 0.62;
        mie_exp = 3.2;
        mie_gain = 0.48;
    } else if pack_id > 3.5 && pack_id < 4.5 {
        // 4 = SEUS Renewed / Bliss: moody cinematic steel-slate Rayleigh + atmospheric horizon mist
        day_zen = vec3<f32>(0.11, 0.28, 0.58);
        day_hor = vec3<f32>(0.64, 0.73, 0.83);
        dusk_zen = vec3<f32>(0.09, 0.13, 0.26);
        dusk_hor = vec3<f32>(0.88, 0.46, 0.26);
        dusk_anti = vec3<f32>(0.22, 0.25, 0.38);
        night_zen = vec3<f32>(0.032, 0.050, 0.102) * night_lift;
        night_hor = vec3<f32>(0.082, 0.118, 0.190) * night_lift;
        rayleigh_pow = 0.48;
        mie_exp = 4.2;
        mie_gain = 0.38;
    } else if pack_id > 4.5 && pack_id < 5.5 {
        // 5 = Photon: physical Rayleigh-ozone cerulean dome with violet-cyan upper ozone scatter
        day_zen = vec3<f32>(0.08, 0.36, 0.86);
        day_hor = vec3<f32>(0.78, 0.90, 1.00);
        dusk_zen = vec3<f32>(0.10, 0.18, 0.48);
        dusk_hor = vec3<f32>(1.00, 0.60, 0.28);
        dusk_anti = vec3<f32>(0.32, 0.36, 0.68);
        night_zen = vec3<f32>(0.026, 0.048, 0.118) * night_lift;
        night_hor = vec3<f32>(0.082, 0.142, 0.265) * night_lift;
        rayleigh_pow = 0.50;
        mie_exp = 6.8;
        mie_gain = 0.34;
        ozone_col = vec3<f32>(0.16, 0.12, 0.34) * (0.25 + 0.75 * twilight);
    } else if pack_id > 5.5 && pack_id < 6.5 {
        // 6 = Solas: rich ethereal fantasy cyan-indigo sky & radiant rose-gold dusk scatter
        day_zen = vec3<f32>(0.06, 0.26, 0.74);
        day_hor = vec3<f32>(0.58, 0.86, 0.96);
        dusk_zen = vec3<f32>(0.14, 0.12, 0.42);
        dusk_hor = vec3<f32>(1.00, 0.48, 0.42);
        dusk_anti = vec3<f32>(0.24, 0.44, 0.66);
        night_zen = vec3<f32>(0.028, 0.036, 0.128) * night_lift;
        night_hor = vec3<f32>(0.095, 0.145, 0.310) * night_lift;
        rayleigh_pow = 0.56;
        mie_exp = 4.6;
        mie_gain = 0.44;
        ozone_col = vec3<f32>(0.26, 0.14, 0.42) * (0.35 + 0.65 * twilight);
    } else if pack_id > 6.5 {
        // 7 = MakeUp-UltraFast: ultra-clean crisp high-visibility bright sky, minimal haze
        day_zen = vec3<f32>(0.18, 0.52, 0.96);
        day_hor = vec3<f32>(0.76, 0.92, 1.00);
        dusk_zen = vec3<f32>(0.18, 0.26, 0.56);
        dusk_hor = vec3<f32>(1.00, 0.68, 0.38);
        dusk_anti = vec3<f32>(0.38, 0.46, 0.66);
        night_zen = vec3<f32>(0.042, 0.068, 0.145) * night_lift;
        night_hor = vec3<f32>(0.105, 0.160, 0.275) * night_lift;
        rayleigh_pow = 0.42;
        mie_exp = 10.0;
        mie_gain = 0.18;
    }

    let day_sky = mix(day_hor, day_zen, pow(height, rayleigh_pow));
    let sun_az_factor = pow(max(dot(normalize(vec3<f32>(ray.x, 0.0, ray.z) + vec3<f32>(0.0001, 0.0, 0.0)), normalize(vec3<f32>(true_sun.x, 0.0, true_sun.z) + vec3<f32>(0.0001, 0.0, 0.0))), 0.0), 2.2);
    let dusk_band = mix(dusk_anti, dusk_hor, sun_az_factor);
    let dusk_sky = mix(dusk_band, dusk_zen, pow(height, 0.48));
    let night_sky = mix(night_hor, night_zen, pow(height, 0.58));

    var sky = select(mix(night_sky, day_sky, daylight), vec3<f32>(0.012, 0.015, 0.036), lunar);
    if !lunar {
        sky = mix(sky, dusk_sky, twilight * 0.86);
        // Pack-distinct Ozone band (Photon / Solas upper-atmosphere scattering)
        let ozone_band = exp(-pow((height - 0.22) * 4.5, 2.0)) * (1.0 - sun_az_factor * 0.55);
        sky += ozone_col * ozone_band * max(1.0 - rain_dim * 1.4, 0.0);
        // Pack-distinct Mie forward scattering lobe around sun
        let mie = pow(sun_dot, mie_exp) * (mie_gain + twilight * 0.62) * max(1.0 - rain_dim * 1.4, 0.0);
        let mie_col = mix(vec3<f32>(1.0, 0.90, 0.72), vec3<f32>(1.0, 0.44, 0.14), twilight);
        sky += mie_col * mie * clamp(daylight + twilight, 0.0, 1.0);
        // Overcast storm sky darkening (keep moody deep-slate readability at night, never pitch black)
        let storm_base = mix(vec3<f32>(0.065, 0.095, 0.165), vec3<f32>(0.26, 0.32, 0.42), daylight);
        sky = mix(sky, storm_base * (0.68 + 0.32 * (1.0 - height)), rain_dim * 0.86);
    }

    // Pack-distinct Sun disc & solar corona geometry!
    if !lunar && cam.mc_sun_pos.w > -0.10 {
        let sun_vis = smoothstep(-0.08, 0.04, cam.mc_sun_pos.w) * max(1.0 - rain_dim * 1.55, 0.0);
        let sun_tint = mix(vec3<f32>(1.0, 0.54, 0.22), vec3<f32>(1.0, 0.96, 0.86), daylight);
        if pack_id > 1.5 && pack_id < 2.5 {
            // Complementary: crisp stylized square-framed solar disc + tight bright halo
            let up_ref = vec3<f32>(0.0, 1.0, 0.0);
            let s_r = normalize(cross(up_ref, true_sun));
            let s_u = cross(true_sun, s_r);
            let sx = abs(dot(ray, s_r));
            let sy = abs(dot(ray, s_u));
            let sq_d = max(sx, sy);
            let sq_disc = select(0.0, 1.0 - smoothstep(0.028, 0.036, sq_d), sun_dot > 0.5) * 2.4;
            let halo = (0.14 * pow(sun_dot, 18.0) + 0.38 * pow(sun_dot, 96.0)) * sun_vis;
            sky += sun_tint * (halo + sq_disc * sun_vis);
        } else if pack_id > 2.5 && pack_id < 3.5 {
            // Sildur's Vibrant: huge radiant fiery corona + blazing sun
            let halo = (0.34 * pow(sun_dot, 7.0) + 0.62 * pow(sun_dot, 42.0)) * sun_vis;
            let disc = smoothstep(0.9986, 0.9994, sun_dot) * sun_vis * 2.6;
            sky += sun_tint * (halo + disc);
        } else if pack_id > 3.5 && pack_id < 4.5 {
            // SEUS / Bliss: tight physical high-HDR solar disc with disciplined atmospheric aureole
            let halo = (0.16 * pow(sun_dot, 16.0) + 0.34 * pow(sun_dot, 110.0)) * sun_vis;
            let disc = smoothstep(0.99945, 0.99980, sun_dot) * sun_vis * 2.9;
            sky += sun_tint * (halo + disc);
        } else if pack_id > 5.5 && pack_id < 6.5 {
            // Solas: radiant ethereal twin-ring solar glow
            let halo = (0.28 * pow(sun_dot, 9.0) + 0.50 * pow(sun_dot, 54.0)) * sun_vis;
            let disc = smoothstep(0.9990, 0.9996, sun_dot) * sun_vis * 2.4;
            sky += mix(sun_tint, vec3<f32>(1.0, 0.86, 0.92), 0.18) * (halo + disc);
        } else {
            // BSL / Photon / MakeUp
            let halo = (0.18 * pow(sun_dot, 12.0) + 0.42 * pow(sun_dot, 78.0)) * sun_vis;
            let disc = smoothstep(0.99915, 0.99965, sun_dot) * sun_vis * 2.1;
            sky += sun_tint * (halo + disc);
        }
    }

    // Strictly gate night-sky wonders to true darkness (never bleed into dusk or sunrise!)
    let true_night = smoothstep(0.22, 0.02, daylight) * smoothstep(0.28, 0.02, twilight);
    let night_wonders_vis = true_night * max(1.0 - rain_dim * 1.4, 0.0);
    if cloud_steps > 0 {
        if !lunar {
            sky += mc_starfield_and_milkyway(ray, night_wonders_vis, t_secs);
            // Aurora & Shooting Stars are Complementary-exclusive by default unless explicitly enabled
            if cam.mc_wonders.x > 0.01 {
                sky += mc_aurora(ray, true_night, rain_dim, t_secs);
            }
            if cam.mc_wonders.z > 0.5 {
                sky += mc_meteors(ray, true_night, rain_dim, t_secs);
            }
            sky += mc_moon_disc(ray, moon_dir, clamp(night_vis + (1.0 - daylight) * 0.25, 0.0, 1.0), rain_dim);
        } else {
            sky += mc_starfield_and_milkyway(ray, 1.0, t_secs);
        }
    }

    // Silky-smooth Analytical 3D Sculpted Cumulus + High Cirrus clouds:
    // ZERO slice striping or moire banding! Uses curved-dome projection, 5-octave domain-warped
    // billow shapes, 3D analytic cloud-top slope shading, and 4-tap Beer-Lambert sun self-shadowing.
    if cloud_steps > 0 && elev > 0.008 && !lunar && cam.mc_env.x > 0.01 {
        let weather_cov = select(0.0, cam.mc_fx.x * select(0.18, 0.34, is_storm), is_rain || cam.mc_env.w > 2.5);
        let night_clear = select(0.0, -0.16 * night_vis, !is_rain && cam.mc_env.w < 2.5);
        let coverage = clamp(0.28 + cam.mc_env.x * 0.38 + weather_cov + night_clear, 0.10, 0.90);
        let active_light = normalize(select(moon_dir, true_sun, cam.mc_sun_pos.w >= -0.02));
        let l_dot = max(dot(ray, active_light), 0.0);
        let hg = (1.0 - 0.56 * 0.56) / max(pow(1.0 + 0.56 * 0.56 - 2.0 * 0.56 * l_dot, 1.5), 0.16);
        let cloud_spd = max(cam.mc_atmos.y, 0.0);
        let cloud_h = clamp(cam.mc_atmos.x, 0.5, 2.0);
        let wind = vec2<f32>(0.022, 0.009) * t_secs * cloud_spd * (1.0 + cam.mc_fx.x * select(0.0, 0.95, cam.mc_env.w > 0.5));

        // Curved earth atmosphere dome projection (natural cloud perspective to horizon)
        let dome_t = cloud_h / (height + 0.16 + 0.09 * height * height);
        let uv = ray.xz * (dome_t * 1.32) + wind + vec2<f32>(3.7, 7.2);

        let top_day = vec3<f32>(1.00, 0.99, 0.96);
        let bot_day = vec3<f32>(0.48, 0.59, 0.76);
        var top_dusk = vec3<f32>(1.00, 0.72, 0.42);
        var bot_dusk = vec3<f32>(0.34, 0.24, 0.38);
        if pack_id > 2.5 && pack_id < 3.5 {
            top_dusk = vec3<f32>(1.00, 0.58, 0.28);
            bot_dusk = vec3<f32>(0.38, 0.18, 0.34);
        } else if pack_id > 3.5 && pack_id < 4.5 {
            top_dusk = vec3<f32>(0.88, 0.64, 0.46);
            bot_dusk = vec3<f32>(0.22, 0.22, 0.32);
        }
        let top_night = vec3<f32>(0.22, 0.32, 0.50);
        let bot_night = vec3<f32>(0.06, 0.09, 0.18);

        var c_top = mix(top_night, top_day, daylight);
        var c_bot = mix(bot_night, bot_day, daylight);
        c_top = mix(c_top, top_dusk, twilight * 0.88);
        c_bot = mix(c_bot, bot_dusk, twilight * 0.86);

        let storm_top = mix(vec3<f32>(0.15, 0.20, 0.32), vec3<f32>(0.30, 0.36, 0.46), daylight);
        let storm_bot = mix(vec3<f32>(0.07, 0.10, 0.17), vec3<f32>(0.13, 0.16, 0.23), daylight);
        c_top = mix(c_top, storm_top, rain_dim * 0.88);
        c_bot = mix(c_bot, storm_bot, rain_dim * 0.88);

        let silver_tint = mix(
            mix(vec3<f32>(0.56, 0.74, 1.0), vec3<f32>(1.0, 0.94, 0.80), daylight),
            vec3<f32>(1.0, 0.54, 0.20),
            twilight * 0.88,
        );

        let thresh = 1.0 - coverage * 0.86;
        let sun_xz = normalize(active_light.xz + vec2<f32>(0.0001, 0.0));
        var cloud_col = c_bot;
        var cloud_alpha = 0.0;
        var cirrus = 0.0;

        if pack_id > 1.5 && pack_id < 2.5 {
            // 2 = Complementary: Iconic 3D sculpted blocky/beveled volumetric cloud slabs!
            let grid_s = 3.2;
            let cell_p = uv * grid_s;
            let cell_id = floor(cell_p);
            let cell_f = fract(cell_p);
            let macro_n = sky_cloud_fbm(cell_id / grid_s);
            let in_slab = step(thresh + 0.03, macro_n);
            let bevel = smoothstep(0.0, 0.10, cell_f.x) * smoothstep(0.0, 0.10, 1.0 - cell_f.x)
                      * smoothstep(0.0, 0.10, cell_f.y) * smoothstep(0.0, 0.10, 1.0 - cell_f.y);
            // Check sunlit neighbor cell to create crisp 3D illuminated side facets!
            let sun_n = sky_cloud_fbm((cell_id + sign(sun_xz)) / grid_s);
            let side_lit = step(sun_n, thresh + 0.03);
            let top_lit = clamp(0.68 + 0.28 * side_lit + 0.10 * bevel, 0.0, 1.0);
            let slab_d = in_slab * (0.86 + 0.14 * bevel);
            if slab_d > 0.01 {
                cloud_col = mix(c_bot * vec3<f32>(0.92, 1.02, 1.12), c_top * 1.04, top_lit);
                cloud_col += silver_tint * clamp(hg * 0.18, 0.0, 0.45) * (1.0 - bevel * 0.5) * (1.0 - rain_dim * 0.7);
                cloud_alpha = clamp(slab_d * 0.90, 0.0, 0.92);
            }
            cirrus = smoothstep(0.70, 0.92, sky_fbm(uv * 2.4 + wind * 0.5)) * 0.08 * (1.0 - rain_dim) * (1.0 - cloud_alpha);
        } else if pack_id > 2.5 && pack_id < 3.5 {
            // 3 = Sildur's Vibrant / SDV: dramatic wind-stretched stratocumulus ribbons with fiery undersides!
            let stretch_uv = vec2<f32>(uv.x * 0.62 + uv.y * 0.18, uv.y * 1.75 - uv.x * 0.25);
            let base_n = sky_cloud_fbm(stretch_uv);
            let detail_n = sky_fbm(stretch_uv * 3.4 - wind * 1.8);
            let raw_shape = base_n * 0.76 + detail_n * 0.24;
            let density = smoothstep(thresh, thresh + 0.18, raw_shape);
            let thick = smoothstep(thresh + 0.05, thresh + 0.36, raw_shape);
            if density > 0.003 {
                let s1 = smoothstep(thresh, thresh + 0.22, sky_cloud_fbm(stretch_uv + sun_xz * 0.12));
                let s2 = smoothstep(thresh, thresh + 0.24, sky_cloud_fbm(stretch_uv + sun_xz * 0.30));
                let beer = exp(-(s1 * 0.55 + s2 * 0.65) * 1.15);
                let warm_bot = mix(c_bot, vec3<f32>(0.96, 0.44, 0.22), twilight * 0.72);
                cloud_col = mix(warm_bot, c_top * vec3<f32>(1.06, 1.00, 0.92), clamp(beer * 0.78 + (1.0 - thick) * 0.22, 0.0, 1.0));
                cloud_col += silver_tint * clamp(hg * 0.36, 0.0, 0.92) * (1.0 - thick * 0.55) * (1.0 - rain_dim * 0.75);
                cloud_alpha = clamp(density * (0.86 + 0.12 * thick), 0.0, 0.94);
            }
            cirrus = smoothstep(0.62, 0.90, sky_fbm(stretch_uv * 2.2 + wind * 0.6)) * 0.14 * (1.0 - rain_dim) * (1.0 - cloud_alpha);
        } else if pack_id > 3.5 && pack_id < 4.5 {
            // 4 = SEUS Renewed / Bliss: towering thick multi-layer Beer-Lambert cumulonimbus + heavy dark bellies!
            let low_uv = uv * 0.85;
            let base_n = sky_cloud_fbm(low_uv);
            let billow = abs(sky_fbm(low_uv * 2.4 + vec2<f32>(2.1, -1.7)) * 2.0 - 1.0);
            let raw_shape = base_n * 0.78 + (1.0 - billow) * 0.22;
            let density = smoothstep(thresh - 0.04, thresh + 0.20, raw_shape);
            let thick = smoothstep(thresh + 0.02, thresh + 0.46, raw_shape);
            if density > 0.003 {
                let s1 = smoothstep(thresh, thresh + 0.24, sky_cloud_fbm(low_uv + sun_xz * 0.10));
                let s2 = smoothstep(thresh, thresh + 0.26, sky_cloud_fbm(low_uv + sun_xz * 0.26));
                let s3 = smoothstep(thresh, thresh + 0.28, sky_cloud_fbm(low_uv + sun_xz * 0.48));
                let s4 = smoothstep(thresh, thresh + 0.30, sky_cloud_fbm(low_uv + sun_xz * 0.76));
                let opt_depth = s1 * 0.50 + s2 * 0.58 + s3 * 0.54 + s4 * 0.44;
                let beer = exp(-opt_depth * 1.75);
                let powder = 1.0 - 0.58 * exp(-density * 3.4);
                let deep_bot = c_bot * 0.72;
                cloud_col = mix(deep_bot, c_top * 0.98, clamp(beer * 0.82, 0.0, 1.0)) * (0.82 + 0.30 * powder);
                cloud_col += silver_tint * clamp(hg * 0.28, 0.0, 0.76) * (1.0 - thick * 0.72) * beer * (1.0 - rain_dim * 0.75);
                cloud_col += vec3<f32>(0.68, 0.84, 1.0) * flash * (0.40 + 0.50 * thick) * rain_dim;
                cloud_alpha = clamp(density * (0.90 + 0.10 * thick), 0.0, 0.96);
            }
            cirrus = smoothstep(0.64, 0.90, sky_fbm(uv * 1.9 + wind * 0.35)) * 0.12 * (1.0 - rain_dim) * (1.0 - cloud_alpha);
        } else if pack_id > 4.5 && pack_id < 5.5 {
            // 5 = Photon: crisp puffy mid-altitude cumulus + prominent dual-layer high wispy cirrus!
            let base_n = sky_cloud_fbm(uv * 1.12);
            let detail_n = sky_fbm(uv * 3.8 - wind * 1.5);
            let raw_shape = base_n * 0.80 + detail_n * 0.20;
            let density = smoothstep(thresh + 0.02, thresh + 0.19, raw_shape);
            let thick = smoothstep(thresh + 0.06, thresh + 0.38, raw_shape);
            if density > 0.003 {
                let s1 = smoothstep(thresh, thresh + 0.24, sky_cloud_fbm(uv * 1.12 + sun_xz * 0.08));
                let s2 = smoothstep(thresh, thresh + 0.26, sky_cloud_fbm(uv * 1.12 + sun_xz * 0.22));
                let s3 = smoothstep(thresh, thresh + 0.28, sky_cloud_fbm(uv * 1.12 + sun_xz * 0.42));
                let beer = exp(-(s1 * 0.45 + s2 * 0.50 + s3 * 0.45) * 1.45);
                let d_sun = sky_cloud_fbm(uv * 1.12 + sun_xz * 0.05) - base_n;
                let billow_lit = clamp(0.58 - d_sun * 3.1 + (1.0 - thick) * 0.24, 0.0, 1.0);
                cloud_col = mix(c_bot * vec3<f32>(0.88, 0.94, 1.08), c_top * 1.05, clamp(beer * 0.65 + billow_lit * 0.40, 0.0, 1.0));
                // Strong physical forward Henyey-Greenstein silver lining
                cloud_col += silver_tint * clamp(hg * 0.42, 0.0, 1.05) * (1.0 - thick * 0.62) * beer * (1.0 - rain_dim * 0.78);
                cloud_alpha = clamp(density * (0.82 + 0.16 * thick), 0.0, 0.94);
            }
            // Prominent high-altitude streaked cirrus veil (Photon signature!)
            let c_uv = vec2<f32>(ray.xz.x * 1.35 + ray.xz.y * 0.65, ray.xz.y * 2.85 - ray.xz.x * 0.55) * dome_t + wind * 0.45;
            cirrus = smoothstep(0.50, 0.84, sky_fbm(c_uv)) * 0.34 * (1.0 - rain_dim) * (1.0 - cloud_alpha * 0.85);
        } else if pack_id > 5.5 && pack_id < 6.5 {
            // 6 = Solas: luminous ethereal multi-band backlit clouds with vivid rose/cyan rim scatter!
            let base_n = sky_cloud_fbm(uv * 0.95);
            let wisp_n = sky_fbm(uv * 2.8 + vec2<f32>(wind.x * 1.6, -wind.y * 1.2));
            let raw_shape = base_n * 0.74 + wisp_n * 0.26;
            let density = smoothstep(thresh, thresh + 0.24, raw_shape);
            let thick = smoothstep(thresh + 0.06, thresh + 0.44, raw_shape);
            if density > 0.003 {
                let s1 = smoothstep(thresh, thresh + 0.25, sky_cloud_fbm(uv * 0.95 + sun_xz * 0.11));
                let s2 = smoothstep(thresh, thresh + 0.28, sky_cloud_fbm(uv * 0.95 + sun_xz * 0.30));
                let beer = exp(-(s1 * 0.48 + s2 * 0.52) * 1.30);
                let solas_bot = mix(c_bot * vec3<f32>(0.85, 0.92, 1.18), vec3<f32>(0.36, 0.20, 0.48), twilight * 0.75);
                let solas_top = mix(c_top, vec3<f32>(1.00, 0.68, 0.72), twilight * 0.55);
                cloud_col = mix(solas_bot, solas_top, clamp(beer * 0.72 + (1.0 - thick) * 0.28, 0.0, 1.0));
                let solas_rim = mix(silver_tint, vec3<f32>(0.68, 0.92, 1.0), 0.32 * (1.0 - twilight));
                cloud_col += solas_rim * clamp(hg * 0.44, 0.0, 1.10) * (1.0 - thick * 0.50) * (1.0 - rain_dim * 0.72);
                cloud_alpha = clamp(density * (0.84 + 0.14 * thick), 0.0, 0.94);
            }
            cirrus = smoothstep(0.54, 0.86, sky_fbm(uv * 2.3 + wind * 0.5)) * 0.24 * (1.0 - rain_dim) * (1.0 - cloud_alpha);
        } else if pack_id > 6.5 {
            // 7 = MakeUp-UltraFast: clean, crisp, airy minimalist flat-bottom clouds
            let base_n = sky_cloud_fbm(uv * 1.25);
            let density = smoothstep(thresh + 0.08, thresh + 0.20, base_n);
            if density > 0.005 {
                let d_sun = sky_cloud_fbm(uv * 1.25 + sun_xz * 0.09) - base_n;
                let lit_w = clamp(0.66 - d_sun * 2.2, 0.25, 1.0);
                cloud_col = mix(c_bot * 1.12, c_top * 1.04, lit_w);
                cloud_alpha = clamp(density * 0.76, 0.0, 0.82);
            }
            cirrus = 0.0;
        } else {
            // 1 = BSL: dreamy soft cottony billow cumulus with gentle warm silver lining
            let base_n = sky_cloud_fbm(uv);
            let detail_n = sky_fbm(uv * 3.1 - wind * 1.4);
            let raw_shape = base_n * 0.82 + detail_n * 0.18;
            let density = smoothstep(thresh, thresh + 0.25, raw_shape);
            let thick = smoothstep(thresh + 0.05, thresh + 0.44, raw_shape);
            if density > 0.003 {
                let s1 = smoothstep(thresh, thresh + 0.26, sky_cloud_fbm(uv + sun_xz * 0.08));
                let s2 = smoothstep(thresh, thresh + 0.26, sky_cloud_fbm(uv + sun_xz * 0.20));
                let s3 = smoothstep(thresh, thresh + 0.28, sky_cloud_fbm(uv + sun_xz * 0.38));
                let s4 = smoothstep(thresh, thresh + 0.30, sky_cloud_fbm(uv + sun_xz * 0.62));
                let opt_depth = s1 * 0.42 + s2 * 0.48 + s3 * 0.45 + s4 * 0.35;
                let beer = exp(-opt_depth * 1.30);
                let d_sun = sky_cloud_fbm(uv + sun_xz * 0.055) - base_n;
                let billow_lit = clamp(0.56 - d_sun * 2.5 + (1.0 - thick) * 0.24, 0.0, 1.0);
                let lit_w = clamp(beer * 0.68 + billow_lit * 0.38, 0.0, 1.0);
                let powder = 1.0 - 0.36 * exp(-density * 2.6);
                cloud_col = mix(c_bot, c_top, lit_w) * (0.88 + 0.18 * powder);
                let edge_rim = (1.0 - thick * 0.65) * beer;
                cloud_col += silver_tint * clamp(hg * 0.26, 0.0, 0.74) * edge_rim * (1.0 - rain_dim * 0.78);
                cloud_col += vec3<f32>(0.68, 0.84, 1.0) * flash * (0.35 + 0.45 * thick) * rain_dim;
                cloud_alpha = clamp(density * (0.84 + 0.14 * thick), 0.0, 0.94);
            }
            let cirrus_uv = ray.xz * (dome_t * 2.05) + wind * 0.42 + vec2<f32>(11.2, -4.6);
            cirrus = smoothstep(0.58, 0.88, sky_fbm(cirrus_uv)) * 0.16 * (1.0 - rain_dim) * (1.0 - cloud_alpha);
        }

        let cirrus_col = mix(c_top, silver_tint, 0.35);

        // Smooth atmospheric horizon extinction so distant clouds blend naturally into sky
        let horiz_fade = smoothstep(0.012, 0.18, height);
        let total_a = clamp((cloud_alpha + cirrus) * horiz_fade, 0.0, 0.96);
        let blended_cloud = (cloud_col * cloud_alpha + cirrus_col * cirrus) / max(cloud_alpha + cirrus, 0.0001);
        sky = mix(sky, blended_cloud, total_a);
    }

    if flash > 0.01 {
        sky += vec3<f32>(0.38, 0.52, 0.78) * flash * 0.16;
    }
    sky *= 1.0 - 0.38 * smoothstep(0.0, 0.48, -elev);
    return clamp(sky, vec3<f32>(0.0), vec3<f32>(1.6));
}

fn mc_sky_radiance(ray: vec3<f32>) -> vec3<f32> {
    return mc_sky_radiance_ex(ray, 12);
}

// Real moving 3D cloud shadows projected onto terrain, buildings & units
// (active on Photon / SEUS / Bliss / Solas or any .zip with `#define CLOUD_SHADOWS`!)
fn mc_cloud_shadow(world_pos: vec3<f32>) -> f32 {
    let cs_str = cam.mc_fog.y;
    if cs_str <= 0.01 || cam.mc_env.x <= 0.05 || cam.mc_sky.y <= 0.08 {
        return 0.0;
    }
    let key_dir = normalize(cam.sun_dir.xyz);
    let t_secs = cam.sky_params.x;
    let cloud_spd = max(cam.mc_atmos.y, 0.0);
    let wind = vec2<f32>(0.022, 0.009) * t_secs * cloud_spd * 2.2;
    let proj_xz = world_pos.xz + key_dir.xz * (18.0 / max(key_dir.y, 0.25));
    let n = sky_cloud_fbm(proj_xz * 0.055 + wind);
    let cov = clamp(0.28 + cam.mc_env.x * 0.38, 0.12, 0.88);
    let thresh = 1.0 - cov * 0.82;
    return smoothstep(thresh, thresh + 0.22, n) * cs_str * cam.mc_sky.y;
}

// Pack-distinct directional atmospheric scattering (Rayleigh distance tint + Mie sun-side glow!)
fn mc_aerial_fog(world_pos: vec3<f32>, rgb: vec3<f32>) -> vec3<f32> {
    if cam.mc_fx.w <= 0.5 || cam.fog_info.w > 0.5 {
        return rgb;
    }
    let delta = world_pos - cam.water_eye.xyz;
    let dist = length(delta);
    let view = delta / max(dist, 0.001);
    let pack_id = cam.mc_sky.w;
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let sun_align = max(dot(view, true_sun), 0.0);

    var scatter_amt = 0.0;
    var rayleigh_col = vec3<f32>(0.48, 0.66, 0.92);
    var mie_col = vec3<f32>(1.00, 0.84, 0.58);
    var mie_pow = 5.0;
    if pack_id > 1.5 && pack_id < 2.5 {
        // Complementary: crisp low-scatter sapphire clarity
        scatter_amt = 0.08;
        rayleigh_col = vec3<f32>(0.36, 0.72, 1.00);
        mie_col = vec3<f32>(1.00, 0.90, 0.68);
        mie_pow = 8.0;
    } else if pack_id > 2.5 && pack_id < 3.5 {
        // Sildur's: strong warm golden forward Mie scatter
        scatter_amt = 0.16;
        rayleigh_col = vec3<f32>(0.68, 0.70, 0.84);
        mie_col = vec3<f32>(1.00, 0.68, 0.34);
        mie_pow = 3.2;
    } else if pack_id > 3.5 && pack_id < 4.5 {
        // SEUS / Bliss: deep misty cinematic cool atmospheric depth
        scatter_amt = 0.22;
        rayleigh_col = vec3<f32>(0.44, 0.56, 0.74);
        mie_col = vec3<f32>(0.96, 0.78, 0.56);
        mie_pow = 4.2;
    } else if pack_id > 4.5 && pack_id < 5.5 {
        // Photon: crisp Rayleigh + ozone horizon blue with sharp sun aureole
        scatter_amt = 0.15;
        rayleigh_col = vec3<f32>(0.42, 0.64, 0.98);
        mie_col = vec3<f32>(1.00, 0.84, 0.54);
        mie_pow = 6.5;
    } else if pack_id > 5.5 && pack_id < 6.5 {
        // Solas: ethereal cyan-violet atmospheric scatter
        scatter_amt = 0.19;
        rayleigh_col = vec3<f32>(0.40, 0.60, 0.96);
        mie_col = vec3<f32>(1.00, 0.64, 0.62);
        mie_pow = 4.4;
    } else if pack_id > 6.5 {
        // MakeUp: ultra-clean minimal haze
        scatter_amt = 0.05;
        rayleigh_col = vec3<f32>(0.54, 0.76, 1.00);
        mie_col = vec3<f32>(1.00, 0.92, 0.76);
        mie_pow = 9.0;
    } else {
        // BSL: dreamy soft pastel golden-blue mist
        scatter_amt = 0.14;
        rayleigh_col = vec3<f32>(0.56, 0.72, 0.94);
        mie_col = vec3<f32>(1.00, 0.86, 0.64);
        mie_pow = 4.8;
    }
    let dens = clamp(cam.mc_fog.x * 8.0 + 0.35, 0.25, 2.0);
    let dist_f = (1.0 - exp(-max(dist - 16.0, 0.0) * 0.012 * dens)) * scatter_amt;
    let night_dim = mix(0.24, 1.0, daylight);
    let haze_col = mix(
        rayleigh_col * night_dim,
        mix(mie_col, vec3<f32>(1.0, 0.48, 0.20), twilight * 0.75),
        clamp(pow(sun_align, mie_pow) * (0.45 + 0.55 * twilight), 0.0, 0.85),
    );
    return mix(rgb, haze_col, clamp(dist_f, 0.0, 0.42));
}

// Unified Shaderpack lighting with genuinely distinct shadow-fill, GI bounce, specular & cloud shadows!
fn mc_relight(
    base_rgb: vec3<f32>,
    world_pos: vec3<f32>,
    n: vec3<f32>,
    shadow_occ: f32,
    spec_amt: f32,
    shininess: f32,
    is_terrain: bool,
    mat_kind: u32,
) -> vec3<f32> {
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let pack_id = cam.mc_sky.w;
    let key_dir = normalize(cam.sun_dir.xyz);
    let key_col = cam.mc_light_col.rgb * cam.mc_light_col.w;
    let eye_vec = cam.water_eye.xyz - world_pos;
    let eye_len = max(length(eye_vec), 0.001);
    let view_dir = eye_vec / eye_len;

    let is_rain = cam.mc_env.w > 0.5 && cam.mc_env.w < 2.5;
    let wet = select(0.0, cam.mc_fx.y, is_rain);
    let flash = cam.mc_fx.z;

    // Pack-distinct shadow/hemisphere ambient fill & direct sun contrast!
    let night_lift = max(cam.mc_atmos.w, 0.35);
    var sky_amb = mix(vec3<f32>(0.095, 0.145, 0.275) * night_lift, vec3<f32>(0.26, 0.35, 0.56), daylight);
    var gnd_amb = mix(vec3<f32>(0.048, 0.062, 0.105) * night_lift, vec3<f32>(0.140, 0.128, 0.115), daylight);
    var direct_boost = select(1.64, 1.46, is_terrain);
    var shadow_depth = select(0.84, 0.88, is_terrain);
    if pack_id > 1.5 && pack_id < 2.5 {
        // Complementary: crisp bright cyan-blue shadow fill, sharp contrast
        sky_amb = mix(vec3<f32>(0.09, 0.16, 0.30) * night_lift, vec3<f32>(0.24, 0.40, 0.60), daylight);
        gnd_amb = mix(vec3<f32>(0.05, 0.07, 0.11) * night_lift, vec3<f32>(0.16, 0.17, 0.18), daylight);
        direct_boost = select(1.68, 1.48, is_terrain);
        shadow_depth = select(0.86, 0.90, is_terrain);
    } else if pack_id > 2.5 && pack_id < 3.5 {
        // Sildur's Vibrant: dramatic warm sunlight vs deep saturated teal-cobalt shadow valleys
        sky_amb = mix(vec3<f32>(0.08, 0.12, 0.28) * night_lift, vec3<f32>(0.20, 0.32, 0.62), daylight);
        gnd_amb = mix(vec3<f32>(0.05, 0.05, 0.11) * night_lift, vec3<f32>(0.15, 0.11, 0.10), daylight);
        direct_boost = select(1.82, 1.58, is_terrain);
        shadow_depth = select(0.90, 0.92, is_terrain);
    } else if pack_id > 3.5 && pack_id < 4.5 {
        // SEUS / Bliss: deep filmic shadows with warm indirect GI ground bounce inside shaded zones!
        sky_amb = mix(vec3<f32>(0.075, 0.115, 0.22) * night_lift, vec3<f32>(0.18, 0.27, 0.44), daylight);
        gnd_amb = mix(vec3<f32>(0.055, 0.058, 0.075) * night_lift, vec3<f32>(0.21, 0.18, 0.14), daylight);
        direct_boost = select(1.76, 1.56, is_terrain);
        shadow_depth = select(0.92, 0.94, is_terrain);
    } else if pack_id > 4.5 && pack_id < 5.5 {
        // Photon: physical Rayleigh skylight hemisphere + crisp direct modeling
        sky_amb = mix(vec3<f32>(0.085, 0.140, 0.285) * night_lift, vec3<f32>(0.22, 0.36, 0.62), daylight);
        gnd_amb = mix(vec3<f32>(0.045, 0.060, 0.100) * night_lift, vec3<f32>(0.14, 0.14, 0.13), daylight);
        direct_boost = select(1.72, 1.52, is_terrain);
        shadow_depth = select(0.88, 0.91, is_terrain);
    } else if pack_id > 5.5 && pack_id < 6.5 {
        // Solas: deep atmospheric indigo-violet shadows + glowing rim light
        sky_amb = mix(vec3<f32>(0.09, 0.11, 0.30) * night_lift, vec3<f32>(0.22, 0.28, 0.58), daylight);
        gnd_amb = mix(vec3<f32>(0.05, 0.05, 0.12) * night_lift, vec3<f32>(0.15, 0.12, 0.17), daylight);
        direct_boost = select(1.74, 1.50, is_terrain);
        shadow_depth = select(0.89, 0.92, is_terrain);
    } else if pack_id > 6.5 {
        // MakeUp-UltraFast: bright clean readable ambient, light crisp shadow drop
        sky_amb = mix(vec3<f32>(0.12, 0.18, 0.32) * night_lift, vec3<f32>(0.34, 0.44, 0.62), daylight);
        gnd_amb = mix(vec3<f32>(0.07, 0.09, 0.14) * night_lift, vec3<f32>(0.22, 0.22, 0.20), daylight);
        direct_boost = select(1.48, 1.32, is_terrain);
        shadow_depth = select(0.74, 0.78, is_terrain);
    }
    sky_amb = mix(sky_amb, vec3<f32>(0.42, 0.24, 0.38), twilight * 0.78);
    let hemi = mix(gnd_amb, sky_amb, n.y * 0.5 + 0.5);

    let ndotl = max(dot(n, key_dir), 0.0);
    // Crisp directional modeling with slight subtle wrap on vertical unit faces
    let eff_ndotl = select(ndotl, max(ndotl, 0.08 * max(dot(n, key_dir) * 0.5 + 0.5, 0.0)), !is_terrain);
    let cloud_sh = mc_cloud_shadow(world_pos);
    let total_occ = clamp(max(shadow_occ, cloud_sh), 0.0, 1.0);
    let direct_vis = 1.0 - total_occ * shadow_depth;
    let direct = key_col * (eff_ndotl * direct_vis) * direct_boost;
    let flash_fill = vec3<f32>(0.58, 0.74, 1.0) * flash * 0.42 * (0.45 + 0.55 * max(n.y, 0.0));

    let amb_mul = select(0.92, 0.82, is_terrain) * (1.0 - wet * 0.14);
    var col = base_rgb * (hemi * amb_mul + direct + flash_fill);

    // Punchy specular sheen + rain clearcoat + live skybox IBL reflection on steel armor & glass
    let h_vec = normalize(key_dir + view_dir);
    let ndoth = max(dot(n, h_vec), 0.0);
    let eff_spec = spec_amt * 1.45 + wet * 0.36;
    let eff_pow = mix(shininess, 64.0, wet * 0.78);
    col += key_col * pow(ndoth, eff_pow) * eff_spec * direct_vis * (0.40 + 0.60 * max(n.y, 0.0));

    if !is_terrain {
        let fresnel = pow(1.0 - clamp(dot(n, view_dir), 0.0, 1.0), 3.0);
        // Dramatic grazing rim light separates tanks, ships & aircraft cleanly from the battlefield!
        let rim_sun = mix(vec3<f32>(0.34, 0.54, 0.96), key_col * 1.15, clamp(daylight * 0.58 + twilight * 0.90, 0.0, 1.0));
        col += rim_sun * fresnel * (0.18 + twilight * 0.28 + wet * 0.16) * (0.35 + 0.65 * direct_vis);
        // Live skybox environment reflection on glazed windows (kind 3) and metallic armor (kind 4)
        if mat_kind == 3u || mat_kind == 4u {
            let refl_ray = reflect(-view_dir, n);
            let env_sky = mc_sky_radiance_ex(vec3<f32>(refl_ray.x, max(refl_ray.y, 0.03), refl_ray.z), 0);
            let up_vis = 0.48 + 0.52 * max(n.y, 0.0);
            if mat_kind == 3u {
                let glass_w = clamp((0.16 + 0.44 * fresnel) * up_vis, 0.0, 0.56);
                col = mix(col, env_sky * 1.15, glass_w) + env_sky * (0.12 * fresnel);
            } else {
                let max_c = max(base_rgb.r, max(base_rgb.g, base_rgb.b));
                let chroma = max_c - min(base_rgb.r, min(base_rgb.g, base_rgb.b));
                let metallic_w = (1.0 - smoothstep(0.18, 0.55, chroma)) * (0.095 + 0.26 * fresnel + wet * 0.15) * up_vis;
                col += env_sky * metallic_w * mix(vec3<f32>(0.76), base_rgb + vec3<f32>(0.28), 0.5);
            }
        }
    }
    return clamp(col, vec3<f32>(0.0), vec3<f32>(2.8));
}

// Vivid HDR dusk/night self-luminous accents (crossing MC Bloom threshold cleanly on lamps & energy cores!):
//   1. Clearly readable tactical faction-color glow on ALL team-painted units & buildings at dusk/night
//   2. Warm amber/cyan lit windows & industrial lamps on buildings
//   3. High-energy HDR cyan (Tesla/Chrono/Prism), Cherenkov emerald (Nuclear/Bio Reactor),
//      Yuri violet-magenta (Psychic cores), and warm amber/gold power & beacon lights!
fn mc_night_emissive(
    encoded: vec3<f32>,
    world_pos: vec3<f32>,
    n: vec3<f32>,
    kind: u32,
    team_pixel: bool,
    allow_energy_cores: bool,
) -> vec3<f32> {
    if cam.mc_fx.w <= 0.5 {
        return vec3<f32>(0.0);
    }
    let night_w = clamp((1.0 - cam.mc_sky.y) * 0.96 + cam.mc_sky.z * 0.62, 0.0, 1.0);
    if night_w <= 0.04 {
        return vec3<f32>(0.0);
    }
    var emit = vec3<f32>(0.0);
    // 1. Vivid, unmistakable tactical faction-color self-emissive on team-painted units & buildings
    //    (lifted strongly so Soviet Red, Allied Blue, Yuri Purple, etc. read clearly at dusk & night!)
    if team_pixel {
        let max_c = max(encoded.r, max(encoded.g, encoded.b));
        let min_c = min(encoded.r, min(encoded.g, encoded.b));
        let sat = max_c - min_c;
        let norm_hue = encoded / max(max_c, 0.24);
        let team_rgb = mix(encoded, norm_hue * clamp(max_c * 1.18 + 0.34, 0.48, 1.10), 0.64);
        let team_boost = (0.68 + 0.36 * smoothstep(0.08, 0.50, sat)) * night_w;
        emit += team_rgb * team_boost;
    }
    // 2. Building glass / windows glow richly warm-amber or cool-cyan (HDR > 1.0 -> soft bloom halo!)
    if allow_energy_cores && kind == 3u && abs(n.y) < 0.84 {
        let cell_seed = sky_hash(floor(world_pos.xz * 2.5) + vec2<f32>(floor(world_pos.y * 2.2), 1.7));
        let warm = mix(vec3<f32>(1.00, 0.78, 0.38), vec3<f32>(0.44, 0.88, 1.00), smoothstep(0.58, 0.86, cell_seed));
        let lit_on = smoothstep(0.12, 0.30, cell_seed);
        emit += warm * lit_on * (1.28 * night_w);
    }
    // 3. Tech-structure self-emissive energy cores, reactor vents, psi orbs & hot beacons
    //    Strictly gated on `allow_energy_cores` so trees / foliage / moss NEVER glow emerald-green!
    if allow_energy_cores && !team_pixel && kind != 1u {
        // 3a. Electric cyan/blue energy cores (GAPOWR, NAPOWR, TESLA, ATESLA, GACSPH, GAWEAT, GATECH)
        let is_energy_cyan = smoothstep(0.46, 0.76, encoded.b)
            * smoothstep(0.36, 0.68, encoded.g)
            * (1.0 - smoothstep(0.34, 0.62, encoded.r))
            * smoothstep(0.10, 0.26, encoded.b - encoded.r);
        if is_energy_cyan > 0.01 {
            emit += vec3<f32>(0.34, 0.88, 1.0) * is_energy_cyan * (1.65 * night_w);
        }
        // 3b. Cherenkov emerald-green nuclear/bio reactor vents (NANRCT, NAMISL, YAPOWR, NACLON)
        let is_reactor_green = smoothstep(0.46, 0.76, encoded.g)
            * smoothstep(0.10, 0.26, encoded.g - encoded.r * 1.15)
            * smoothstep(0.06, 0.24, encoded.g - encoded.b * 0.92);
        if is_reactor_green > 0.01 {
            emit += vec3<f32>(0.24, 1.0, 0.46) * is_reactor_green * (1.65 * night_w);
        }
        // 3c. Yuri psychic violet/magenta energy orbs & coils (YAPSYT, YAPPPT, NAPSIS, YACNST)
        let is_psi_violet = smoothstep(0.42, 0.72, encoded.b)
            * smoothstep(0.36, 0.68, encoded.r)
            * smoothstep(0.12, 0.30, min(encoded.r, encoded.b) - encoded.g);
        if is_psi_violet > 0.01 {
            emit += vec3<f32>(0.92, 0.36, 1.0) * is_psi_violet * (1.58 * night_w);
        }
        // 3d. Warm incandescent lit windows (pale warm white/ivory with blue > 0.42; excludes matte yellow cranes!)
        let is_warm_window = smoothstep(0.86, 0.97, encoded.r)
            * smoothstep(0.76, 0.92, encoded.g)
            * smoothstep(0.46, 0.68, encoded.b);
        if is_warm_window > 0.01 {
            emit += vec3<f32>(1.0, 0.86, 0.58) * is_warm_window * (0.95 * night_w);
        }
    }
    return emit;
}

fn sky_radiance(ray: vec3<f32>) -> vec3<f32> {
    if cam.mc_fx.w > 0.5 {
        return mc_sky_radiance(ray);
    }
    let elev = clamp(ray.y, -1.0, 1.0);

    // The same map ambient controls the horizon, clouds and sun. No independent clock.
    let daylight = smoothstep(0.34, 0.98, cam.sky_params.z);
    let snow = cam.sky_params.w == 1.0;
    let desert = cam.sky_params.w == 2.0;
    let urban = cam.sky_params.w == 3.0;
    let lunar = cam.sky_params.w == 4.0;
    let height = max(elev, 0.0);
    var zenith = vec3<f32>(0.22, 0.48, 0.77);
    var horizon = vec3<f32>(0.87, 0.89, 0.88);
    if snow {
        zenith = vec3<f32>(0.43, 0.59, 0.75);
        horizon = vec3<f32>(0.88, 0.93, 0.98);
    } else if desert {
        zenith = vec3<f32>(0.32, 0.53, 0.74);
        horizon = vec3<f32>(0.98, 0.82, 0.62);
    } else if urban {
        zenith = vec3<f32>(0.29, 0.43, 0.58);
        horizon = vec3<f32>(0.82, 0.81, 0.78);
    }
    let day = mix(horizon, zenith, pow(height, 0.61));
    let night = mix(vec3<f32>(0.22,0.29,0.42), vec3<f32>(0.025,0.052,0.13), sqrt(height));
    var sky = select(mix(night, day, daylight), vec3<f32>(0.015,0.019,0.042), lunar);
    let sun = normalize(cam.sun_dir.xyz);
    let facing = max(dot(ray, sun), 0.0);
    let halo = select(0.15 * pow(facing, 12.0) + 0.28 * pow(facing, 84.0), 0.0, lunar);
    let disc = smoothstep(0.99958, 0.99992, facing);
    sky += vec3<f32>(1.0,0.92,0.74) * (halo + disc) * select(daylight, 1.0, lunar);
    if (daylight < 0.94 || lunar) && elev > 0.0 {
        let q = ray * 155.0;
        let star = sky_hash(floor(q.xy) + floor(q.z)*vec2<f32>(61.0,17.0));
        let pin = 1.0 - smoothstep(0.04,0.24,length(fract(q)-vec3<f32>(0.5)));
        sky += vec3<f32>(0.74,0.83,1.0) * step(0.965,star) * pin
            * smoothstep(0.02,0.28,height) * select(1.0-daylight,1.0,lunar);
    }
    if elev > 0.01 && !lunar {
        let plane = ray.xz / (height + 0.11) + vec2<f32>(0.005,0.0018)*cam.sky_params.x;
        let cloud = smoothstep(select(0.49,0.39,snow),0.75,sky_fbm(plane + vec2<f32>(3.7, 7.2)))
            * smoothstep(0.01,0.20,height);
        let silver = vec3<f32>(0.90,0.94,0.99) + vec3<f32>(0.12,0.06,0.0)*pow(facing,4.0);
        sky = mix(sky, mix(vec3<f32>(0.24,0.30,0.41),silver,daylight),cloud*0.72);
    }
    sky *= 1.0 - 0.42 * smoothstep(0.0, 0.5, -elev);

    return clamp(sky, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The filtered layer never grants vision. An unexplored texel always
// hides its material, a gap generator can still black out one single cell,
// and out-of-bounds pixels expose only the already rendered sky.
fn vision_cell(p: vec2<f32>) -> vec4<f32> {
    if cam.fog_info.z == 0.0 { return vec4<f32>(1.0); }
    if any(p < vec2<f32>(0.0)) || any(p >= cam.fog_info.xy) { return vec4<f32>(0.0); }
    let cell = textureLoad(t_fog_map, vec2<i32>(p), 0);
    if cam.fog_info.z < 0.0 { return vec4<f32>(cell.aa, cell.ba); }
    return cell;
}

// x = visibility, y = exploration, z = distance into the map, w = opacity.
// Uses smooth bilinear `mid.b` along the 45-deg playfield border (ZERO cell-grid sawtooth!)
// while keeping exact per-cell Fog-of-War & Gap-Generator security inside the map.
fn field_at(p: vec2<f32>) -> vec4<f32> {
    if cam.fog_info.z == 0.0 { return vec4<f32>(1.0); }
    let step_uv = 1.0 / max(cam.fog_info.xy, vec2<f32>(1.0));
    let uv = p * step_uv;
    let mid = textureSampleLevel(t_fog_map, s_fog_map, uv, 0.0);
    if mid.a < 0.015 || mid.b < 0.015 { return vec4<f32>(0.0); }
    // Outward playfield feathering: playable map interior (`mid.b >= 0.94`) is 100% SOLID (opacity = 1.0)
    // so edge buildings, docks & towers NEVER disappear; only the 3-4 cell outer RA2 skirt fades cleanly!
    let edge = smoothstep(0.02, 0.94, mid.b);
    let opacity = smoothstep(0.02, 0.94, mid.b);
    if cam.fog_info.z < 0.0 { return vec4<f32>(1.0, 1.0, edge, opacity); }

    let cell = vision_cell(p);
    // Strict shroud & gap-generator check for interior cells
    if cell.a >= 0.5 && cell.g < 0.5 { return vec4<f32>(0.0, 0.0, edge, opacity); }

    // Un-premultiply bilinear visibility by playfield alpha `mid.a` so revealed coastlines
    // never darken into gray shroud right at the outer border.
    let norm_mid = mid.rg / max(mid.a, 0.06);
    let d = step_uv * vec2<f32>(0.68, 0.68);
    let s1 = textureSampleLevel(t_fog_map, s_fog_map, uv + d, 0.0);
    let s2 = textureSampleLevel(t_fog_map, s_fog_map, uv - d, 0.0);
    let s3 = textureSampleLevel(t_fog_map, s_fog_map, uv + vec2<f32>(d.x,-d.y), 0.0);
    let s4 = textureSampleLevel(t_fog_map, s_fog_map, uv + vec2<f32>(-d.x,d.y), 0.0);
    let corners = s1.rg / max(s1.a, 0.06) + s2.rg / max(s2.a, 0.06)
        + s3.rg / max(s3.a, 0.06) + s4.rg / max(s4.a, 0.06);
    let coverage = clamp(0.48 * norm_mid + 0.13 * corners, vec2<f32>(0.0), vec2<f32>(1.0));
    let known = smoothstep(0.48, 0.91, coverage.y);
    let clear = smoothstep(0.12, 0.94, coverage.x);
    return vec4<f32>(clear, known, edge, opacity);
}

fn mist_color(p: vec2<f32>, rgb: vec3<f32>, field: vec4<f32>) -> vec3<f32> {
    if min(min(field.x, field.y), field.z) >= 0.999 { return rgb; }
    let day = smoothstep(0.22, 1.0, cam.sky_params.z);
    let snow = cam.sky_params.w == 1.0;
    let desert = cam.sky_params.w == 2.0;
    let lunar = cam.sky_params.w == 4.0;
    let time = cam.sky_params.x;
    let bank = sky_noise(p * 0.19 + vec2<f32>(0.014, -0.009) * time);
    let dark = mix(vec3<f32>(0.002,0.003,0.006), vec3<f32>(0.011,0.015,0.024), bank);
    let grey = dot(rgb, vec3<f32>(0.26,0.64,0.10));
    let memory = mix(vec3<f32>(grey), rgb, 0.28) * vec3<f32>(0.20,0.23,0.29)
        + dark * 0.45;
    let local = mix(dark, mix(memory, rgb, field.x), field.y);

    // Very subtle outer-edge blend matching the live infinite horizon sea/sky color
    // (avoids both the old thick dark border wall and jagged pale-blue edge spikes).
    let to_p = p - cam.water_eye.xz;
    let dist_xz = max(length(to_p), 0.001);
    let horiz_dir = normalize(vec3<f32>(to_p.x, dist_xz * 0.04, to_p.y));
    var horizon_col: vec3<f32>;
    if cam.mc_fx.w > 0.5 {
        horizon_col = clamp(mc_sky_radiance_ex(horiz_dir, 0), vec3<f32>(0.0), vec3<f32>(1.0));
    } else {
        var h_day = vec3<f32>(0.42, 0.54, 0.66);
        if snow { h_day = vec3<f32>(0.58, 0.66, 0.76); }
        if desert { h_day = vec3<f32>(0.68, 0.56, 0.42); }
        horizon_col = mix(vec3<f32>(0.05, 0.08, 0.14), h_day, day);
        if lunar { horizon_col = vec3<f32>(0.015, 0.020, 0.048); }
    }
    let border_fade = smoothstep(0.0, 1.0, clamp(field.z * 2.8, 0.0, 1.0));
    let soft_edge_amt = (1.0 - border_fade) * 0.28;
    return mix(local, horizon_col, soft_edge_amt);
}

// World VFX use exact visibility. The HUD and the held weapon have their
// own camera with the fog field disabled.
fn effect_visibility(p: vec2<f32>) -> f32 {
    let cell = vision_cell(p);
    return cell.r * cell.a * smoothstep(0.10, 0.56, cell.b);
}

fn srgb_encode(c: vec3<f32>) -> vec3<f32> {
    let high = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(high, c * 12.92, c <= vec3<f32>(0.0031308));
}

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// Smooth HDR-preserving sRGB-to-linear decode: preserves values > 1.0 cleanly into Rgba16Float HDR!
fn srgb_decode_hdr(c: vec3<f32>) -> vec3<f32> {
    let p = max(c, vec3<f32>(0.0));
    let sdr = srgb_decode(min(p, vec3<f32>(1.0)));
    let hdr = pow(p, vec3<f32>(2.2));
    return select(hdr, sdr, p <= vec3<f32>(1.0));
}

fn out_scene_rgb(c: vec3<f32>) -> vec3<f32> {
    if cam.mc_fx.w > 0.5 {
        return srgb_decode_hdr(clamp(c, vec3<f32>(0.0), vec3<f32>(6.0)));
    }
    return srgb_decode(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)));
}

// Shared 9-tap rotated Vogel-disk soft PCF shadow lookup for Terrain, Voxels & GLB Meshes!
fn sample_sun_shadow(sc: vec3<f32>, frag_xy: vec2<f32>, bias: f32, fog: f32) -> f32 {
    let edge = max(abs(sc.x), abs(sc.y));
    if edge >= 1.0 || sc.z <= 0.0 || sc.z >= 1.0 || fog <= 0.5 {
        return 0.0;
    }
    let coords = sc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    let inv_dim = 1.0 / f32(textureDimensions(shadow_map).x);
    let rot = fract(52.9829189 * fract(dot(frag_xy, vec2<f32>(0.06711056, 0.00583715)))) * 6.2831853;
    // Per-shaderpack shadow softness: Complementary/MakeUp razor-crisp (0.78..0.92 texels),
    // Photon crisp-physical (1.48), BSL soft dreamy (2.35), SEUS/Bliss wide VPS soft (2.65..2.75)!
    let pack_soft = clamp(cam.mc_fog.w, 0.65, 3.0);
    let radius = select(1.15, pack_soft, cam.mc_fx.w > 0.5) * inv_dim;
    var visible = 0.0;
    const GOLDEN: f32 = 2.3999632;
    for (var i = 0; i < 9; i = i + 1) {
        let fi = f32(i) + 0.5;
        let r = sqrt(fi / 9.0) * radius;
        let a = fi * GOLDEN + rot;
        let off = vec2<f32>(cos(a), sin(a)) * r;
        visible += textureSampleCompareLevel(shadow_map, shadow_sampler, coords + off, sc.z - bias);
    }
    let sh_fade = select(smoothstep(0.28, 0.89, cam.sky_params.z), 1.0, cam.mc_fx.w > 0.5);
    return (1.0 - visible / 9.0) * (1.0 - smoothstep(0.80, 1.0, edge)) * smoothstep(0.50, 0.98, fog) * sh_fade;
}

// Multi-octave organic island shoreline warp: turns straight square map borders
// into natural irregular coves, headlands, beaches, and lapping surf meeting the ocean!
fn island_coast_warp(p: vec2<f32>) -> f32 {
    let macro_bay = (sky_fbm(p * 0.10 + vec2<f32>(4.2, -7.1)) - 0.5) * 0.58;
    let cove = (sky_fbm(p * 0.26 + vec2<f32>(-2.9, 6.4)) - 0.5) * 0.26;
    let rocky = (sky_noise(p * 0.85 + vec2<f32>(9.1, 1.3)) - 0.5) * 0.09;
    return macro_bay + cove + rocky;
}

// ===========================================================================
// 1. 3D Heightmap Terrain Pipeline (Group 1 = BatchRenderer texture BGL)
// ===========================================================================

@group(1) @binding(0) var t_terrain: texture_2d<f32>;
@group(1) @binding(1) var s_terrain: sampler;

@group(2) @binding(0) var<uniform> sunlight: Camera3DUniform;
@group(2) @binding(1) var shadow_map: texture_depth_2d;
@group(2) @binding(2) var shadow_sampler: sampler_comparison;
@group(2) @binding(3) var water_mirror: texture_2d<f32>;
@group(2) @binding(4) var mirror_sampler: sampler;

struct TerrainVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tint: vec3<f32>,
    @location(4) fallback_uv: vec2<f32>,
    @location(5) water: vec2<f32>,
};

struct TerrainVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tint: vec3<f32>,
    @location(3) fallback_uv: vec2<f32>,
    @location(4) world_xz: vec2<f32>,
    @location(5) sun_clip: vec3<f32>,
    @location(6) world_y: f32,
    @location(7) water: vec2<f32>,
};

@vertex
fn vs_terrain(in: TerrainVertexIn) -> TerrainVertexOut {
    let pos = in.pos;
    var out: TerrainVertexOut;
    out.clip_pos = cam.view_proj * vec4<f32>(pos, 1.0);
    out.uv = in.uv;
    out.normal = in.normal;
    out.tint = in.tint;
    out.fallback_uv = in.fallback_uv;
    out.world_xz = pos.xz;
    out.world_y = pos.y;
    out.water = in.water;
    out.sun_clip = (sunlight.view_proj * vec4<f32>(pos, 1.0)).xyz;
    return out;
}

fn adjust_saturation(rgb: vec3<f32>, sat: f32) -> vec3<f32> {
    let lum = dot(rgb, vec3<f32>(0.299, 0.587, 0.114));
    return mix(vec3<f32>(lum), rgb, sat);
}

// Preserve the palette hue under fill light. Bound highlights by the
// brightest channel so remap paint never clips to a white patch.
fn palette_light(base: vec3<f32>, gain: f32, shine: f32, saturation: f32) -> vec3<f32> {
    let peak = max(base.r, max(base.g, base.b));
    let chroma = peak - min(base.r, min(base.g, base.b));
    let lift = 1.0 + 0.16 * (1.0 - smoothstep(0.08,0.56,peak));
    let diffuse = adjust_saturation(base, saturation) * gain * lift;
    let gleam = shine * (1.0 - smoothstep(0.05,0.42,chroma)) * smoothstep(0.02,0.24,peak);
    let rgb = max(base * 0.68, diffuse + vec3<f32>(gleam));
    let hi = max(rgb.r, max(rgb.g,rgb.b));
    let shoulder = 0.88 + 0.12 * (1.0 - exp(-max(hi-0.88,0.0)/0.12));
    return rgb * (min(hi,shoulder) / max(hi,0.00001));
}

fn shade_surface_style(
    base_rgb: vec3<f32>,
    n: vec3<f32>,
    base_amb: f32,
    base_diff: f32,
    is_terrain: bool,
) -> vec3<f32> {
    let style = i32(round(cam.sky_params.y));
    let sun = normalize(cam.sun_dir.xyz);
    let ndotl = max(dot(n, sun), 0.0);
    let view_dir = normalize(cross(cam.camera_right.xyz, cam.camera_up.xyz));
    let ndotv = max(dot(n, view_dir), 0.0);
    let half_v = (sun + view_dir) / max(length(sun + view_dir), 0.001);
    let ndoth = max(dot(n, half_v), 0.0);
    let lum = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));

    if is_terrain {
        // Gentle mood shift per RenderStyle3D so switching style gives clear, immediate feedback
        // while keeping original retail RA2 terrain textures sharp and clean.
        var t_shade = base_amb + base_diff * ndotl;
        var t_tint = vec3<f32>(1.0);
        var t_sat = 1.0;
        if style == 1 {
            t_shade *= 0.94;
            t_sat = 0.92;
        } else if style == 2 {
            t_tint = vec3<f32>(0.97, 1.0, 1.05);
            t_shade *= 1.04;
        } else if style == 5 {
            t_tint = vec3<f32>(1.06, 1.01, 0.93);
            t_sat = 1.12;
        } else if style == 7 {
            t_shade *= 1.09;
            t_sat = 1.10;
        } else if style == 8 {
            t_shade = floor(t_shade * 12.0 + 0.5) / 12.0;
        } else if style == 9 {
            t_shade = pow(max(t_shade, 0.0), 1.32);
            t_sat = 1.14;
        }
        let t_col = mix(vec3<f32>(dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114))), base_rgb, t_sat);
        return clamp(t_col * t_tint * t_shade, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    if style == 1 {
        // Original 3D look for side-by-side comparison
        let shade = base_amb + base_diff * (0.28 + 0.72 * ndotl);
        return clamp(base_rgb * shade, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Styles 6, 7, 8, 9: Westwood RA2 VXL_Init_BlinnPhong (0x00753D00) + VOXELS.VPL curve.
    // Turns dull grey VXL armor into bright metallic silver-lit surfaces while keeping shadow detail:
    //   diffuse = max(dot(N, L_ra2), 0), h = dot(N, H_ra2), specular = max(h / (s - h*s + h), 0)
    //   vpl_bright = diffuse + specular in [0..2] (1.0 = VPL page 16 = 1:1 palette color)
    if style >= 6 {
        let ra2_light = normalize(
            -0.50 * normalize(cam.camera_right.xyz)
            + 0.7071 * normalize(cam.camera_up.xyz)
            + 0.50 * view_dir,
        );
        let l_dir = normalize(mix(sun, ra2_light, 0.72));
        let h_vec = normalize(l_dir + view_dir);
        let diff = max(dot(n, l_dir), 0.0);
        let h = dot(n, h_vec);

        var schlick_s = 3.0;
        var shadow_floor = 0.36;
        var overbright_gain = 1.10;
        var vpl_steps = 0.0;
        var vpl_sat = 1.24;

        if style == 7 {
            // RA2 VPL Bright Tank: stronger silver specular lift for bright tanks & steel roofs
            schlick_s = 2.4;
            shadow_floor = 0.44;
            overbright_gain = 1.32;
            vpl_sat = 1.28;
        } else if style == 8 {
            // RA2 VPL 32-Step Quantized: authentic discrete VOXELS.VPL palette ramp stepping
            schlick_s = 3.0;
            shadow_floor = 0.34;
            overbright_gain = 1.18;
            vpl_steps = 16.0;
            vpl_sat = 1.26;
        } else if style == 9 {
            // RA2 VPL Deep Contrast: dark gunmetal recesses + gleaming top armor highlights
            schlick_s = 2.6;
            shadow_floor = 0.26;
            overbright_gain = 1.28;
            vpl_sat = 1.30;
        }

        let spec = max(h / max(schlick_s - h * schlick_s + h, 0.001), 0.0);
        var vpl_bright = clamp(diff + spec, 0.0, 2.0);
        if vpl_steps > 0.5 {
            vpl_bright = floor(vpl_bright * vpl_steps + 0.5) / vpl_steps;
        }
        let fill = 0.56 + 0.57 * shadow_floor;
        let diffuse = mix(fill, 1.02, min(vpl_bright, 1.0));
        let highlight = max(0.0, vpl_bright - 1.0) * overbright_gain;
        let gain = (diffuse + highlight * 0.20) * mix(0.97, 1.0, ndotv);
        return palette_light(base_rgb, gain, highlight * 0.075, 1.0 + (vpl_sat-1.0)*0.4);
    }

    // Styles 0, 2, 3, 4, 5: five bright-vivid 2D-matched variations (buildings/units only)
    var sat = 1.32;
    var contrast = 1.14;
    var mid_bias = 0.05;
    var spec_pow = 9.0;
    var spec_amt = 1.05;
    var rim_floor = 0.88;
    var ndotl_gamma = 0.90;
    var shadow_tint = vec3<f32>(1.0);
    var key_tint = vec3<f32>(1.0);

    if style == 2 {
        // Variant B: Bright Vivid + Crisp White-Silver Metal Sheen
        sat = 1.28;
        contrast = 1.18;
        mid_bias = 0.06;
        spec_pow = 13.0;
        spec_amt = 1.65;
        rim_floor = 0.86;
        ndotl_gamma = 0.84;
    } else if style == 3 {
        // Variant C: Bright Vivid + Cool Shadow / Warm Sunlit Highlight
        sat = 1.30;
        contrast = 1.16;
        mid_bias = 0.05;
        spec_pow = 11.0;
        spec_amt = 1.20;
        rim_floor = 0.85;
        ndotl_gamma = 0.88;
        shadow_tint = vec3<f32>(0.88, 0.93, 1.08);
        key_tint = vec3<f32>(1.06, 1.03, 0.96);
    } else if style == 4 {
        // Variant D: Bright Vivid + Crisp Edge & Crevice Definition
        sat = 1.34;
        contrast = 1.20;
        mid_bias = 0.05;
        spec_pow = 10.0;
        spec_amt = 1.10;
        rim_floor = 0.74;
        ndotl_gamma = 0.86;
    } else if style == 5 {
        // Variant E: Ultra-Vivid Translucent Daylight
        sat = 1.40;
        contrast = 1.12;
        mid_bias = 0.08;
        spec_pow = 8.5;
        spec_amt = 0.95;
        rim_floor = 0.90;
        ndotl_gamma = 0.94;
    }

    // Model colors already carry the map tint and the class light bonus.
    // Keep side panels visible at eye level without lifting the whole terrain.
    let key = pow(ndotl, ndotl_gamma);
    let fill = 0.66 + 0.22 * base_amb;
    let front = 0.10 * ndotv;
    let rim = mix(0.96 + 0.04 * rim_floor, 1.0, ndotv);
    let shade = (fill + front + base_diff * key * 0.46) * rim;
    let gain = 1.0 + (shade - 1.0) * contrast + mid_bias * 0.55;
    let spec = pow(ndoth, spec_pow) * spec_amt * (0.045 + 0.035 * lum);
    return palette_light(base_rgb * mix(shadow_tint,key_tint,key), gain, spec, 1.0 + (sat-1.0)*0.35);
}

// Surface IDs mirror the instance classes in view_3d.rs.
// 0: unclassified, 1: fabric, 2: masonry, 3: glazing, 4: painted metal.
fn surface_kind(kind: u32, color: vec3<f32>, painted: bool, alpha: f32) -> u32 {
    let glazing = color.b > color.r * 1.24 && color.g > color.r * 1.13
        && color.b > 0.25 && color.g > color.b * 0.72;
    if !painted && (kind == 2u || kind == 4u) && (glazing || alpha < 0.72) {
        return 3u;
    }
    return kind;
}

fn material_response(lit: vec3<f32>, base: vec3<f32>, n: vec3<f32>, kind: u32) -> vec3<f32> {
    if kind == 0u { return lit; }
    let view = normalize(cross(cam.camera_right.xyz,cam.camera_up.xyz));
    let sun = normalize(cam.sun_dir.xyz);
    let ndv = clamp(dot(n,view),0.0,1.0);
    let nl = max(dot(n,sun),0.0);
    let h = (sun + view) / max(length(sun + view),0.001);
    let spec = max(dot(n,h),0.0);
    let level = max(base.r,max(base.g,base.b));
    let daylight = clamp(cam.sky_params.z,0.0,1.0);
    let room = max(vec3<f32>(0.0),1.0-lit);
    let reflectance = smoothstep(0.05,0.35,level) * daylight;
    if kind == 1u {
        // Cloth preserves the ramp but suppresses the glossy VPL peak.
        return mix(lit,base*(0.87+0.17*nl+0.055*(1.0-ndv)),0.48);
    }
    if kind == 2u {
        // Broad, diffuse contrast on concrete.
        return mix(lit,base*(0.82+0.20*nl+0.055*max(n.y,0.0)),0.36);
    }
    if kind == 3u {
        let fresnel = pow(1.0-ndv,3.0);
        let sky = mix(vec3<f32>(0.26,0.45,0.65),vec3<f32>(0.83,0.91,1.0),
            clamp(0.65-reflect(-view,n).y*0.55,0.0,1.0));
        return lit + room*reflectance*(sky*(0.055+0.29*fresnel)+vec3<f32>(0.4*pow(spec,80.0)));
    }
    // Steel catches a narrow highlight without bleaching saturated paint.
    let neutral = 1.0-smoothstep(0.12,0.45,level-min(base.r,min(base.g,base.b)));
    return lit+room*(neutral*reflectance*(0.24*pow(spec,26.0)+0.047*pow(1.0-ndv,3.0)));
}

fn combat_light(pos: vec3<f32>, n: vec3<f32>, lit: vec3<f32>, kind: u32, fog: f32) -> vec3<f32> {
    if cam.light_count.x == 0u || fog <= 0.5 { return lit; }
    var energy = vec3<f32>(0.0);
    let glossy = kind == 3u || kind == 4u;
    let view = normalize(cross(cam.camera_right.xyz,cam.camera_up.xyz));
    for (var i = 0u; i < min(32u,cam.light_count.x); i++) {
        let light = cam.lights[i];
        let line = light.end_power.xyz-light.start_radius.xyz;
        let t = clamp(dot(pos-light.start_radius.xyz,line)/max(dot(line,line),0.0001),0.0,1.0);
        let delta = light.start_radius.xyz+line*t-pos;
        let dist2 = dot(delta,delta);
        let r2 = light.start_radius.w*light.start_radius.w;
        if dist2 >= r2 { continue; }
        let dir = delta*inverseSqrt(max(dist2,0.0001));
        let falloff = 1.0-dist2/r2;
        var response = 0.20 + 0.80*max(dot(n,dir),0.0);
        if glossy {
            let h = dir+view;
            let nh = max(dot(n,h)*inverseSqrt(max(dot(h,h),0.0001)),0.0);
            response += 0.65*pow(nh,18.0) + 0.95*pow(nh,72.0);
        }
        let atten = falloff * falloff * sqrt(max(falloff, 0.0));
        energy += light.color.rgb * (light.end_power.w * atten * response);
    }
    // Focused night boost so combat point lights pop locally without flooding the whole battlefield
    let night_boost = select(1.0, mix(1.32, 1.04, cam.mc_sky.y), cam.mc_fx.w > 0.5);
    energy *= night_boost;
    // A bounded response keeps remap paint legible under overlapping flashes.
    let spill = energy / (vec3<f32>(1.0)+energy);
    let reflectance = 0.42 + 0.44*clamp(lit,vec3<f32>(0.0),vec3<f32>(1.0));
    return lit + max(1.08-lit,vec3<f32>(0.0))*reflectance*spill*smoothstep(0.5,0.95,fog);
}

// Coordinates stay in map cells, independent of tile UVs and zoom.
struct WaterSample {
    color: vec3<f32>,
    normal: vec3<f32>,
};

// The urban/temperate TMP water ramp contains slate-blue, violet, gray, and teal samples too.
// Test encoded, untinted palette colors on coast, cliff-foot, and sea-reef subtiles.
fn shore_water(tex: vec4<f32>) -> bool {
    let c = tex.rgb * 255.0;
    let cool = c.b >= c.r - 1.0 && c.b >= c.g * 0.81 && c.b >= 52.0 && max(c.r, c.g) <= 106.0 && c.b <= 124.0;
    // Dusty slate-blue / indigo water surrounding cliff bases & sea reefs (strictly blue-dominant!)
    let slate_sea = c.b >= c.r + 8.0 && c.b >= c.g + 3.0 && c.b >= 66.0 && c.b <= 164.0 && c.r <= 118.0 && c.g <= 128.0;
    let charcoal = abs(c.r - c.g) < 2.0 && abs(c.g - c.b) < 2.0 && c.b >= 48.0 && c.b <= 102.0;
    return tex.a >= 0.96 && (cool || slate_sea || charcoal);
}

fn mc_raindrop_ripple(p: vec2<f32>, t: f32, wet: f32, detail: f32) -> vec2<f32> {
    if wet <= 0.02 || detail <= 0.01 {
        return vec2<f32>(0.0);
    }
    let rc = p * 2.15;
    let ri = floor(rc);
    let rf = fract(rc) - 0.5;
    let seed = sky_hash(ri);
    let rp = fract(t * 1.45 + seed);
    let center = vec2<f32>(sky_hash(ri + vec2<f32>(3.1, 1.7)) - 0.5, seed - 0.5) * 0.42;
    let dv = rf - center;
    let d_ring = length(dv);
    let ring = sin((d_ring - rp * 0.46) * 44.0) * exp(-abs(d_ring - rp * 0.46) * 18.0) * (1.0 - rp);
    return normalize(dv + vec2<f32>(0.0005, 0.0005)) * ring * wet * detail;
}

// Unified Shaderpack ocean/water kernel shared by BOTH playable map water AND the outer
// infinite ocean (`fs_skybox`) so open sea crosses the map boundary with ZERO visible seam!
// Planar reflection is sampled by caller (`mc_water_surface`) so `fs_skybox` stays @group(0)-only.
fn mc_water_surface_core(
    pos: vec3<f32>,
    shore: f32,
    tint: vec3<f32>,
    allow_local: bool,
    planar_srgb: vec3<f32>,
    planar_alpha_in: f32,
) -> WaterSample {
    let p = pos.xz;
    let t = cam.sky_params.x;
    let delta = cam.water_eye.xyz - pos;
    let distance_eye = max(length(delta), 0.001);
    let view = delta / distance_eye;
    let detail = 1.0 - smoothstep(10.0, 44.0, distance_eye);
    let deep = smoothstep(0.0, 4.0, shore);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let is_rain = cam.mc_env.w > 0.5 && cam.mc_env.w < 2.5;
    let rain_wet = select(0.0, cam.mc_fx.y, is_rain);
    let flash = cam.mc_fx.z;
    let reflect_boost = max(cam.mc_env.y, 0.5);

    let wave_freq = max(cam.mc_water.x, 0.35);
    let wave_amp = max(cam.mc_water.y, 0.15);
    let wave_speed = max(cam.mc_water.z, 0.15);
    let caustic_mult = max(cam.mc_water.w, 0.0);

    // Identical multi-octave Gerstner swells + directional cross-chop on both map & outer sea
    let wt = t * wave_speed;
    let fp = p * wave_freq;
    let flow = vec2<f32>(0.48, -0.34) * wt;
    let drift = vec2<f32>(
        sky_noise(fp * 0.78 + flow * 0.42),
        sky_noise(fp * 1.38 - flow.yx * 0.62),
    ) - 0.5;
    let qw = fp + drift * 0.22;
    let w1 = sky_noise(qw * vec2<f32>(2.4, 3.6) + flow);
    let w2 = sky_noise(qw * vec2<f32>(5.2, 6.8) - flow.yx * 1.35);
    let swell = dot(qw, vec2<f32>(3.2, 6.4)) - 1.95 * wt + w1 * 3.1;
    let ripple = dot(qw, vec2<f32>(-8.5, 13.0)) + 2.6 * wt + w2 * 3.2;
    let short_wave = 1.0 - smoothstep(18.0, 68.0, distance_eye);
    let far_damp = exp(-max(distance_eye - 48.0, 0.0) * 0.0085);
    var slope = vec2<f32>(0.044, 0.070) * cos(swell)
        + vec2<f32>(-0.036, 0.052) * cos(ripple) * short_wave
        + (vec2<f32>(w1, w2) - 0.5) * 0.16;
    var fine_crest = 0.0;
    if detail > 0.001 {
        let silk = sky_noise(fp * vec2<f32>(13.5, 21.0) + flow * 2.4);
        fine_crest = sin(ripple * 1.75 + 4.4 * silk - wt * 1.9) * detail;
        slope += vec2<f32>((silk - 0.5) * detail, fine_crest) * 0.078;
    }
    slope *= wave_amp * (0.62 + 0.38 * detail) * (0.74 + 0.26 * deep) * far_damp;
    slope += mc_raindrop_ripple(p, t, rain_wet, detail) * 0.22;

    var froth = 0.0;
    if allow_local {
        for (var i = 0u; i < min(16u, u32(max(cam.water_params.z, 0.0))); i++) {
            let source = cam.waves[i];
            let offset = p - source.position_size.xz;
            let size = source.position_size.w;
            if abs(pos.y - source.position_size.y) > 0.12 || dot(offset, offset) > 64.0 * size * size {
                continue;
            }
            let q = offset / max(size, 0.001);
            let dir = source.dir_phase.xy;
            let side = vec2<f32>(dir.y, -dir.x);
            let back = -dot(q, dir);
            let lat = dot(q, side);
            let phase = source.dir_phase.z * 6.283;
            // Crisp ship bow breaking wave + twin frothy V-wake rails + prop wash (Parallax Incursion naval feel)
            let bow_mask = exp(-pow((back + 0.32) * 3.4, 2.0)) * exp(-pow(lat * 2.2, 2.0));
            let bow_spray = bow_mask * (0.45 + 0.55 * w2);
            let mask = smoothstep(0.10, 0.88, back) * (1.0 - smoothstep(1.3, 5.2, back));
            let edge = abs(lat) - 0.40 - back * 0.25 + (w1 - 0.5) * 0.26;
            let crest = (1.0 - smoothstep(0.02, 0.28, abs(edge))) * mask;
            let prop_wash = smoothstep(0.14, 0.75, back) * (1.0 - smoothstep(0.9, 3.8, back))
                * exp(-pow(lat * 2.6, 2.0)) * (0.35 + 0.65 * w2);
            slope += side * sign(lat) * crest * 0.12 + dir * bow_spray * 0.10;
            froth += crest * (0.20 + 0.28 * w2 + 0.08 * sin(back * 5.2 - wt * 6.2 + phase))
                + prop_wash * 0.34
                + bow_spray * 0.58;
        }
    }

    let n = normalize(vec3<f32>(-slope.x, 1.0, -slope.y));
    let ray = reflect(-view, n);
    // Live reflection of full shaderpack sky (volumetric clouds, sun, moon, Milky Way, stars, lightning)
    var reflected = mc_sky_radiance_ex(vec3<f32>(ray.x, max(ray.y, 0.02), ray.z), select(4, 6, allow_local));
    let planar_alpha = clamp(planar_alpha_in, 0.0, 0.96);
    if planar_alpha > 0.001 {
        reflected = mix(reflected, planar_srgb, planar_alpha);
    }

    // Pack-distinct Beer-Lambert water optical absorption & wave-glint style!
    let pack_id = cam.mc_sky.w;
    var shallow_day = vec3<f32>(0.048, 0.24, 0.30);
    var deep_day = vec3<f32>(0.018, 0.068, 0.165);
    var shallow_night = vec3<f32>(0.014, 0.042, 0.082);
    var deep_night = vec3<f32>(0.008, 0.022, 0.056);
    var spec_sharp = 260.0;
    var spec_gain = 1.25;
    if pack_id > 1.5 && pack_id < 2.5 {
        // Complementary: crystal-clear bright turquoise shallows + sapphire deep
        shallow_day = vec3<f32>(0.05, 0.38, 0.46);
        deep_day = vec3<f32>(0.015, 0.095, 0.24);
        spec_sharp = 320.0;
        spec_gain = 1.40;
    } else if pack_id > 2.5 && pack_id < 3.5 {
        // Sildur's Vibrant: vivid tropical emerald-teal shallows + sparkling wide sun glints
        shallow_day = vec3<f32>(0.04, 0.36, 0.32);
        deep_day = vec3<f32>(0.012, 0.11, 0.20);
        spec_sharp = 165.0;
        spec_gain = 1.70;
    } else if pack_id > 3.5 && pack_id < 4.5 {
        // SEUS / Bliss: deep dark glassy physical mirror ocean
        shallow_day = vec3<f32>(0.025, 0.14, 0.19);
        deep_day = vec3<f32>(0.008, 0.032, 0.088);
        spec_sharp = 380.0;
        spec_gain = 1.50;
    } else if pack_id > 4.5 && pack_id < 5.5 {
        // Photon: realistic North-Atlantic slate-cerulean ocean with crisp specular glints
        shallow_day = vec3<f32>(0.042, 0.22, 0.28);
        deep_day = vec3<f32>(0.014, 0.058, 0.145);
        spec_sharp = 420.0;
        spec_gain = 1.65;
    } else if pack_id > 5.5 && pack_id < 6.5 {
        // Solas: deep mystical indigo-cyan water
        shallow_day = vec3<f32>(0.038, 0.26, 0.38);
        deep_day = vec3<f32>(0.016, 0.045, 0.185);
        spec_sharp = 240.0;
        spec_gain = 1.55;
    } else if pack_id > 6.5 {
        // MakeUp: clean bright stylized cobalt water
        shallow_day = vec3<f32>(0.08, 0.34, 0.48);
        deep_day = vec3<f32>(0.03, 0.14, 0.32);
        spec_sharp = 210.0;
        spec_gain = 1.15;
    }
    var body = mix(
        mix(shallow_night, shallow_day, daylight),
        mix(deep_night, deep_day, daylight),
        deep,
    );
    body = mix(body, body * vec3<f32>(1.15, 0.78, 0.62) + vec3<f32>(0.024, 0.012, 0.008), twilight * 0.55);

    // Sculpted 3D wave trough/crest subsurface scattering
    let wave_crest = (0.34 * sin(swell) + 0.20 * sin(ripple) * short_wave + 0.14 * fine_crest) * far_damp;
    body += vec3<f32>(0.026, 0.058, 0.088) * max(wave_crest, -0.35) * (0.25 + 0.75 * daylight);

    // Dual-layer animated caustics strictly in shallow coastal water (`1.0 - deep` reaches 0.0 in deep ocean!)
    var caustics = vec3<f32>(0.0);
    if deep < 0.98 && caustic_mult > 0.01 {
        let refr = refract(-view, n, 1.0 / 1.333);
        let bed = p + refr.xz * (0.14 + 0.56 * deep) / max(-refr.y, 0.24);
        let c1 = sky_noise(bed * 4.0 + flow * 0.85);
        let c2 = sky_noise(bed * 6.2 - flow.yx * 1.15);
        let caustic_web = pow(clamp(1.0 - abs(c1 - c2) * 3.8, 0.0, 1.0), 2.8);
        caustics = vec3<f32>(0.12, 0.28, 0.32) * caustic_web * caustic_mult * (1.0 - deep)
            * (0.18 + 0.82 * daylight) * (1.0 - rain_wet * 0.50);
    }

    // Physical Schlick Fresnel reflection
    const R0: f32 = 0.02;
    let ndotv = clamp(dot(n, view), 0.0, 1.0);
    let fresnel = R0 + (1.0 - R0) * pow(1.0 - ndotv, 4.5);
    let refl_mix = clamp(
        fresnel * (0.76 + 0.26 * min(reflect_boost, 1.7)) + planar_alpha * 0.22 * min(reflect_boost, 1.5),
        0.04,
        0.92,
    );
    var rgb = mix((body + caustics) * tint, reflected, refl_mix);

    // Crisp Sun & Moon glitter path stretching seamlessly across map & horizon waves
    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let moon_dir = -true_sun;
    if cam.mc_sun_pos.w > -0.06 {
        let s_spec = max(0.0, dot(true_sun, ray));
        let s_col = mix(vec3<f32>(1.0, 0.56, 0.22), vec3<f32>(1.0, 0.95, 0.84), daylight);
        let vis = smoothstep(-0.06, 0.05, cam.mc_sun_pos.w) * (1.0 - rain_wet * 0.65);
        rgb += s_col * vis * (0.20 * pow(s_spec, 34.0) + spec_gain * pow(s_spec, spec_sharp));
    }
    if daylight < 0.75 {
        let m_spec = max(0.0, dot(moon_dir, ray));
        let m_vis = (1.0 - daylight) * (1.0 - rain_wet * 0.65);
        rgb += vec3<f32>(0.68, 0.80, 1.0) * m_vis * (0.14 * pow(m_spec, 30.0) + 0.68 * pow(m_spec, 210.0));
    }
    if flash > 0.01 {
        rgb += vec3<f32>(0.55, 0.70, 1.0) * flash * 0.36;
    }

    // Subtle shore foam only near actual land coastlines (muted at night so shorelines never glow!)
    let shore_foam = smoothstep(0.22, 0.0, shore) * (0.22 + 0.24 * sin(t * 2.2 + shore * 9.0 + w1 * 5.0));
    let foam_amt = clamp(max(froth, shore_foam * 0.22), 0.0, 0.80);
    let foam_col = mix(vec3<f32>(0.10, 0.14, 0.22), vec3<f32>(0.86, 0.94, 1.0), daylight);
    return WaterSample(mix(rgb, foam_col, foam_amt), n);
}

fn mc_water_surface(pos: vec3<f32>, shore: f32, tint: vec3<f32>) -> WaterSample {
    var eff_shore = shore;
    var eff_tint = tint;
    var border_inner = 1.0;
    // Near the outer map boundary, smoothly transition water shore-depth & tint into pure open ocean
    // so playable sea blends 100% invisibly into the infinite ocean outside the map!
    if cam.fog_info.z != 0.0 {
        let uv_fog = clamp(pos.xz / max(cam.fog_info.xy, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
        let edge_b = textureSampleLevel(t_fog_map, s_fog_map, uv_fog, 0.0).b;
        border_inner = smoothstep(0.12, 0.62, edge_b);
        eff_shore = mix(10.0, shore, border_inner);
        eff_tint = mix(vec3<f32>(1.0), tint, border_inner);
    }
    var planar_srgb = vec3<f32>(0.0);
    var planar_alpha = 0.0;
    if cam.water_params.w > 0.5 && abs(pos.y - cam.water_params.x) < 0.05 && border_inner > 0.05 {
        let wt = cam.sky_params.x * max(cam.mc_water.z, 0.15);
        let fp = pos.xz * max(cam.mc_water.x, 0.35);
        let flow = vec2<f32>(0.48, -0.34) * wt;
        let w1 = sky_noise(fp * vec2<f32>(2.4, 3.6) + flow);
        let swell = dot(fp, vec2<f32>(3.2, 6.4)) - 1.95 * wt + w1 * 3.1;
        let ripple_off = vec2<f32>(0.044, 0.070) * cos(swell) * max(cam.mc_water.y, 0.15);
        let clip = cam.view_proj * vec4<f32>(pos, 1.0);
        let base_uv = clip.xy / max(0.001, clip.w) * vec2<f32>(0.5, -0.5) + 0.5;
        let uv = base_uv + ripple_off * vec2<f32>(0.042, 0.088);
        let model = textureSampleLevel(water_mirror, mirror_sampler, uv, 0.0);
        let fade = smoothstep(0.0, 0.024, min(min(uv.x, uv.y), 1.0 - max(uv.x, uv.y)));
        planar_srgb = srgb_encode(model.rgb);
        let reflect_boost = max(cam.mc_env.y, 0.5);
        planar_alpha = clamp(model.a * fade * border_inner * (0.86 + 0.10 * min(reflect_boost, 1.6)), 0.0, 0.96);
    }
    return mc_water_surface_core(pos, eff_shore, eff_tint, true, planar_srgb, planar_alpha);
}

fn water_surface(pos: vec3<f32>, shore: f32, tint: vec3<f32>, grain: vec3<f32>) -> WaterSample {
    if cam.mc_fx.w > 0.5 {
        return mc_water_surface(pos, shore, tint);
    }
    let p = pos.xz;
    let t = cam.sky_params.x;
    let delta = cam.water_eye.xyz - pos;
    let distance_eye = max(length(delta), 0.001);
    let view = delta / distance_eye;
    let detail = 1.0 - smoothstep(6.0, 30.0, distance_eye);
    let deep = smoothstep(0.0, 4.3, shore);
    // Short, interleaved wave trains as in the native animated sea tiles.
    // Filter the shortest waves in the distance to avoid sparkling at RTS zoom.
    let flow = vec2<f32>(0.43, -0.31) * t;
    let drift = vec2<f32>(
        sky_noise(p*0.93 + flow*0.47),
        sky_noise(p*1.67 - flow.yx*0.68)) - 0.5;
    let q_wave = p + drift * 0.19;
    let chop = sky_noise(q_wave * vec2<f32>(5.4,8.1) + flow);
    let crosswind = sky_noise(q_wave * vec2<f32>(8.3,11.1) - flow.yx * 1.6);
    let swell = dot(q_wave, vec2<f32>(5.6, 10.7)) - 2.0*t + chop*3.6;
    let ripple = dot(q_wave, vec2<f32>(-14.7, 23.4)) + 2.9*t + crosswind*4.1;
    let short_wave = 1.0 - smoothstep(14.0, 55.0, distance_eye);
    var slope = vec2<f32>(0.030,0.049)*cos(swell)
        + vec2<f32>(-0.036,0.049)*cos(ripple)*short_wave
        + (vec2<f32>(chop, crosswind)-0.5)*0.14;
    var fine = 0.0;
    if detail > 0.001 {
        let silk = sky_noise(p * vec2<f32>(17.0, 29.0) + flow*3.2);
        fine = sin(ripple*1.97 + 5.0*silk - t*1.8) * detail;
        slope += vec2<f32>((silk-0.5)*detail, fine) * 0.066;
    }
    slope *= (0.60 + 0.40 * detail) * (0.8 + 0.2 * deep);
    // Raindrop ripples expanding across the water during Rain / Storm weather
    let mc_on = cam.mc_fx.w > 0.5;
    let rain_wet = select(0.0, cam.mc_fx.y, mc_on && cam.mc_env.w > 0.5 && cam.mc_env.w < 2.5);
    if rain_wet > 0.02 && detail > 0.01 {
        let rc = p * 1.85;
        let ri = floor(rc);
        let rf = fract(rc) - 0.5;
        let seed = sky_hash(ri);
        let rp = fract(t * 1.35 + seed);
        let d_ring = length(rf - vec2<f32>(sky_hash(ri + vec2<f32>(3.1, 1.7)) - 0.5, seed - 0.5) * 0.45);
        let ring = sin((d_ring - rp * 0.46) * 42.0) * exp(-abs(d_ring - rp * 0.46) * 18.0) * (1.0 - rp);
        slope += normalize(rf + vec2<f32>(0.001, 0.001)) * ring * rain_wet * 0.14 * detail;
    }
    var froth = 0.0;
    for (var i = 0u; i < min(16u, u32(max(cam.water_params.z, 0.0))); i++) {
        let source = cam.waves[i];
        let offset = p - source.position_size.xz;
        let size = source.position_size.w;
        if abs(pos.y-source.position_size.y) > 0.12 || dot(offset, offset) > 64.0*size*size { continue; }
        let q = offset / size;
        let dir = source.dir_phase.xy;
        let side = vec2<f32>(dir.y, -dir.x);
        let back = -dot(q, dir);
        let lat = dot(q, side);
        // A small, broken V trailing the stern. The underlying sea animation
        // stays continuous, with no concentric rings around the hull.
        let phase = source.dir_phase.z * 6.283;
        let mask = smoothstep(0.16,0.94,back) * (1.0-smoothstep(1.1,4.35,back));
        let edge = abs(lat) - 0.43 - back * 0.24 + (chop-0.5)*0.28;
        let crest = (1.0-smoothstep(0.02,0.32,abs(edge))) * mask;
        slope += side*sign(lat)*crest*0.095;
        froth += crest*(0.12+0.22*crosswind+0.075*sin(back*5.0-t*6.0+phase))
            + mask*(1.0-smoothstep(0.10,0.84,abs(lat)))*crosswind*0.14;
    }
    let n = normalize(vec3<f32>(slope.x, 1.0, slope.y));
    let ray = reflect(-view,n);
    var reflected = sky_radiance(vec3<f32>(ray.x, abs(ray.y), ray.z));
    if cam.water_params.w > 0.5 && abs(pos.y - cam.water_params.x) < 0.03 {
        let clip = cam.view_proj * vec4<f32>(pos,1.0);
        let uv = clip.xy / max(0.001,clip.w) * vec2<f32>(0.5,-0.5) + 0.5
            + slope * vec2<f32>(0.043,0.095);
        let model = textureSampleLevel(water_mirror, mirror_sampler, uv, 0.0);
        let fade = smoothstep(0.0,0.024, min(min(uv.x,uv.y),1.0-max(uv.x,uv.y)));
        let srgb = srgb_encode(model.rgb);
        reflected = mix(reflected, srgb, model.a * fade * 0.93);
    }
    let light = smoothstep(0.24,1.0,cam.sky_params.z);
    let snow = cam.sky_params.w == 1.0;
    // Air -> water. Refract the shallow bed pattern, not the sky or the
    // above-water model reflection. The shore field approximates optical depth.
    const IOR: f32 = 1.333;
    const R0: f32 = ((IOR-1.0)/(IOR+1.0))*((IOR-1.0)/(IOR+1.0));
    let transmitted = refract(-view, n, 1.0/IOR);
    let bed = p + transmitted.xz * (0.10+0.67*deep) / max(-transmitted.y,0.25);
    let bed_tone = (sky_noise(bed*3.7)-0.5) * (1.0-deep);
    // Urban daytime RGB reference (51,57,80), including reflected sky.
    // Keep the same dark indigo at cell boundaries and on mixed shore pixels.
    let overhead = smoothstep(0.24,0.66,view.y);
    let ocean = select(vec3<f32>(45.0,49.0,73.0), vec3<f32>(55.0,66.0,88.0),snow)/255.0;
    let shallow = ocean + vec3<f32>(0.008,0.016,0.012)*(1.0-0.78*overhead);
    let facets = 0.31*sin(swell) + 0.22*sin(ripple)*short_wave + 0.17*fine
        + 0.73*(chop-0.5) + 0.38*(crosswind-0.5);
    let crest = smoothstep(0.22,0.90,facets+0.30*(crosswind-0.5));
    let base = mix(shallow,ocean,deep) * (0.99 + 0.02*chop + 0.045*bed_tone);
    let facets_rgb = vec3<f32>(0.048,0.058,0.074) * facets;
    let fresnel = R0 + (1.0-R0)*pow(1.0-clamp(dot(n,view),0.0,1.0),5.0);
    let reflect_boost = select(1.0, cam.mc_env.y, mc_on);
    let shine = clamp(mix(0.70,0.48,overhead) * reflect_boost, 0.0, 0.96);
    // Subtle MC-style shallow water caustics
    var caustics = vec3<f32>(0.0);
    if mc_on {
        let c1 = sky_noise(bed * 4.5 + flow * 0.9);
        let c2 = sky_noise(bed * 6.2 - flow.yx * 1.1);
        let web = pow(clamp(1.0 - abs(c1 - c2) * 3.8, 0.0, 1.0), 3.0);
        caustics = vec3<f32>(0.08, 0.15, 0.18) * web * (1.0 - deep * 0.65) * light * (1.0 - rain_wet * 0.55);
    }
    var rgb = mix((base + facets_rgb + grain + caustics)*tint, reflected, clamp(fresnel * shine + select(0.0, 0.16 * (reflect_boost - 1.0), mc_on && reflect_boost > 1.0), 0.0, 0.94));
    rgb += vec3<f32>(0.025,0.031,0.048) * crest * tint;
    let spec = max(0.0,dot(normalize(cam.sun_dir.xyz),ray));
    let glitter_mul = select(1.0, 1.35 * (1.0 - rain_wet * 0.55), mc_on);
    rgb += vec3<f32>(1.0,0.94,0.78)*light*(1.0-overhead*0.86)*glitter_mul
        *(0.11*pow(spec,42.0)+0.55*pow(spec,420.0));
    // Shore distance is measured at grid corners, so it must not be
    // used to paint a white line around every whole water cell.
    let white = mix(vec3<f32>(0.29,0.46,0.58),vec3<f32>(0.87,0.98,1.0),light);
    return WaterSample(mix(rgb, white, clamp(froth,0.0,0.89)),n);
}

// Clean, noise-free procedural Terrain Relief (LabPBR/BSL philosophy: NEVER run dpdx on pixel-art albedo
// and NEVER shift UVs across tile-atlas gutters!). All micro-bumps are computed in smooth world space.
fn mc_grass_mask(c: vec3<f32>) -> f32 {
    let g_dom = c.g - max(c.r * 1.02, c.b * 1.12);
    return smoothstep(0.01, 0.10, g_dom) * smoothstep(0.14, 0.30, c.g);
}

// Safe inner-tile surface height matching the user's reference video (ref_06.jpg):
// Raises green grass patches smoothly above flat beige sand with beveled sunlit edges
// and soft warm-brown undercut AO — NEVER sampling transparent/key-blue tile gutters
// (zero black grid lines) and NEVER using raw 1px albedo derivatives (zero pepper noise).
fn mc_safe_terrain_sample(uv: vec2<f32>, fallback_rgb: vec3<f32>) -> vec3<f32> {
    let s = textureSampleLevel(t_terrain, s_terrain, uv, 0.0);
    let is_blue = s.r < 0.14 && s.g < 0.16 && s.b > 0.25 && s.b > (s.g * 2.1 + 0.12);
    if s.a < 0.96 || is_blue {
        return fallback_rgb;
    }
    return s.rgb;
}

fn mc_surface_relief_h(c: vec3<f32>) -> f32 {
    let g = mc_grass_mask(c);
    let lum = dot(c, vec3<f32>(0.299, 0.587, 0.114));
    // Grass plateau (0.70..1.0) rises cleanly above sand/dirt (0.0..0.18) with soft tuft mounds.
    return mix(lum * 0.18, 0.72 + lum * 0.34, g);
}

fn mc_terrain_height(p: vec2<f32>, world_y: f32, grass: f32, cliff: f32) -> f32 {
    let broad = sky_fbm(p * 1.45 + vec2<f32>(1.7, 4.3));
    let medium = sky_noise(p * 3.4 + vec2<f32>(-2.4, 5.1));
    // Gentle rolling turf cushion inside grass zones (zero high-freq speckling)
    let grass_h = 0.62 + (broad - 0.5) * 0.26 + (medium - 0.5) * 0.10;
    let sand_h = 0.18 + (medium - 0.5) * 0.03;
    var h = mix(sand_h, grass_h, grass);
    if cliff > 0.02 {
        // Vertical fluted rock pillars + deep vertical crevices (matches classic RA2 cliffs!)
        let u = p.x + p.y;
        let sway = (sky_noise(vec2<f32>(u * 0.85, world_y * 0.45)) - 0.5) * 0.55;
        let ribs = (1.0 - abs(sin((u + sway) * 5.2))) * 0.34;
        let cracks = sky_fbm(vec2<f32>((u + sway) * 3.4, world_y * 0.85)) - 0.5;
        h = mix(h, 0.46 + ribs + cracks * 0.36, cliff);
    }
    return h;
}

fn cliff_hash22(p: vec2<f32>) -> vec2<f32> {
    let q = vec2<f32>(
        dot(p, vec2<f32>(127.1, 311.7)),
        dot(p, vec2<f32>(269.5, 183.3)),
    );
    return fract(sin(q) * 43758.5453);
}

// Fast 3x3 Voronoi cellular rock-block field: returns (f1_dist, f2_minus_f1_edge, cell_hash).
fn cliff_voronoi_2d(p: vec2<f32>) -> vec3<f32> {
    let n = floor(p);
    let f = fract(p);
    var d1 = 8.0;
    var d2 = 8.0;
    var id_h = 0.5;
    for (var j = -1; j <= 1; j = j + 1) {
        for (var i = -1; i <= 1; i = i + 1) {
            let g = vec2<f32>(f32(i), f32(j));
            let rnd = cliff_hash22(n + g);
            let r = g + (0.12 + 0.76 * rnd) - f;
            let d = dot(r, r);
            if d < d1 {
                d2 = d1;
                d1 = d;
                id_h = fract(rnd.x * 13.7 + rnd.y * 29.3);
            } else if d < d2 {
                d2 = d;
            }
        }
    }
    let f1 = sqrt(d1);
    let f2 = sqrt(d2);
    return vec3<f32>(f1, f2 - f1, id_h);
}

// Non-periodic Domain-Warped Cellular + Fracture Cliff Height/Normal-Map (ZERO repeating sine stripes!).
// Uses dual non-aligned world axes + Voronoi fractured rock slabs + meandering vertical & cross fissures.
fn mc_cliff_rock_height(p: vec3<f32>) -> f32 {
    let u1 = p.x * 1.13 - p.z * 0.87;
    let u2 = p.x * 0.79 + p.z * 1.21;
    let warp_u = (sky_fbm(vec2<f32>(u1 * 0.65 + 4.2, p.y * 0.45 - 1.9)) - 0.5) * 0.85
        + (sky_noise(vec2<f32>(u2 * 1.35 - 3.1, p.y * 0.70)) - 0.5) * 0.35;
    let warp_y = (sky_noise(vec2<f32>(u1 * 0.92 - 2.3, u2 * 0.88 + 5.1)) - 0.5) * 0.45;
    let uv_col = vec2<f32>(u1 + warp_u, (p.y + warp_y) * 0.52);

    // 1. Irregular tall fractured Voronoi rock slabs (non-periodic per-block height & beveled vertical joints)
    let vor_big = cliff_voronoi_2d(uv_col * vec2<f32>(1.65, 0.82) + vec2<f32>(2.7, -1.4));
    let slab_bevel = smoothstep(0.02, 0.22, vor_big.y);
    let slab_h = (vor_big.z - 0.5) * 0.42 + slab_bevel * 0.34 - (1.0 - slab_bevel) * 0.30;

    // 2. Secondary jagged sub-blocks & chipped stone ledges at rotated scale
    let vor_sub = cliff_voronoi_2d(vec2<f32>(u2 * 2.55 + warp_u * 0.6, (p.y - warp_y * 0.5) * 1.45) + vec2<f32>(-5.3, 3.8));
    let sub_bevel = smoothstep(0.02, 0.24, vor_sub.y);
    let sub_h = (vor_sub.z - 0.5) * 0.22 + (sub_bevel - 0.5) * 0.24;

    // 3. Non-periodic meandering vertical shadow fissures + occasional jagged cross-fractures
    let cleft_a = smoothstep(0.02, 0.24, abs(sky_fbm(vec2<f32>(uv_col.x * 2.15 + 7.1, uv_col.y * 0.72)) * 2.0 - 1.0));
    let cleft_b = smoothstep(0.03, 0.22, abs(sky_noise(vec2<f32>(u2 * 3.8 - 1.7, p.y * 1.05 + warp_u)) * 2.0 - 1.0));
    let cross_crack = smoothstep(0.02, 0.16, abs(sky_noise(vec2<f32>(u1 * 1.45, p.y * 2.35 + warp_u * 1.2)) * 2.0 - 1.0));

    // 4. Rough multi-scale chiseled mineral grain
    let rough = (sky_fbm(vec2<f32>(u1 * 3.6 + u2 * 1.2, p.y * 1.85)) - 0.5) * 0.32;
    let grit = (sky_noise(vec2<f32>(u1 * 14.0 - u2 * 6.0, p.y * 7.5)) - 0.5) * 0.12;

    return slab_h + sub_h + rough + grit
        - (1.0 - cleft_a) * 0.42 - (1.0 - cleft_b) * 0.20 - (1.0 - cross_crack) * 0.16;
}

fn mc_ground_normal_height(p: vec2<f32>, grass_m: f32, sand_m: f32, snow_m: f32, slope_m: f32) -> f32 {
    // 1. Grass turf clumps + blade ridges
    let grass_h = (sky_fbm(p * 3.8 + vec2<f32>(1.7, 4.3)) - 0.5) * 0.42
        + (sky_noise(p * 14.5 + vec2<f32>(-2.1, 6.4)) - 0.5) * 0.16;
    // 2. Wind-carved desert sand ripples + fine mineral grain
    let ripple_phase = dot(p, vec2<f32>(7.2, 4.6)) + sky_noise(p * 1.8) * 2.6;
    let sand_h = sin(ripple_phase) * 0.10 + (sky_noise(p * 18.0) - 0.5) * 0.08;
    // 3. Urban concrete / soil / gravel micro-relief
    let concrete_h = (sky_fbm(p * 5.2 + vec2<f32>(6.3, -3.1)) - 0.5) * 0.22
        + (sky_noise(p * 20.0) - 0.5) * 0.12;
    // 4. Wind-sculpted snow drifts
    let snow_h = (sky_fbm(p * 2.4 + vec2<f32>(-4.7, 2.2)) - 0.5) * 0.34
        + sin(dot(p, vec2<f32>(4.0, -5.2)) + sky_noise(p * 1.4) * 2.0) * 0.12;

    var h = mix(concrete_h, grass_h, grass_m);
    h = mix(h, sand_h, sand_m);
    h = mix(h, snow_h, snow_m);
    // Extra rocky erosion ribs on ramps/slopes (eliminates flat stretched ramp look)
    if slope_m > 0.02 {
        let erosion = (sky_fbm(p * 4.8 + vec2<f32>(9.1, 1.8)) - 0.5) * 0.58
            + (sky_noise(p * 11.5) - 0.5) * 0.24;
        h = mix(h, erosion, slope_m);
    }
    return h;
}

// Authentic RA2-TMP-reference-driven cliff relief helpers:
// Combines luminance-to-height extracted directly from the original RA2 TMP cliff tile
// with crisp non-periodic high-frequency sedimentary rock fissures & mineral grain.
fn mc_cliff_tmp_height(rgb: vec3<f32>) -> f32 {
    // Original RA2 cliffs paint sunlit protruding ochre ridges bright and vertical crevices dark umber.
    let lum = dot(rgb, vec3<f32>(0.36, 0.48, 0.16));
    return clamp((lum - 0.12) / 0.58, 0.0, 1.0);
}

fn mc_cliff_micro_detail(p: vec3<f32>) -> f32 {
    let u1 = p.x * 1.13 - p.z * 0.87;
    let u2 = p.x * 0.79 + p.z * 1.21;
    let warp_u = (sky_fbm(vec2<f32>(u1 * 0.75 + 4.2, p.y * 0.50 - 1.9)) - 0.5) * 0.65;
    let uv_col = vec2<f32>(u1 + warp_u, p.y * 0.62);
    // Sharp vertical rock flutes & micro-fissures (aligned with RA2 hand-painted vertical cracks)
    let flute = smoothstep(0.03, 0.28, abs(sky_fbm(vec2<f32>(uv_col.x * 3.1 + 7.1, uv_col.y * 0.82)) * 2.0 - 1.0));
    // Subtle cross-strata sedimentary fracture lines
    let strata = smoothstep(0.04, 0.24, abs(sky_noise(vec2<f32>(u1 * 1.65, p.y * 3.1 + warp_u * 0.9)) * 2.0 - 1.0));
    // Crisp sub-texel mineral rock grain (eliminates low-res mosaic look in first-person closeups!)
    let grain = (sky_fbm(vec2<f32>(u1 * 6.5 + u2 * 2.4, p.y * 3.8)) - 0.5) * 0.34
        + (sky_noise(vec2<f32>(u1 * 18.0 - u2 * 11.0, p.y * 12.0)) - 0.5) * 0.16;
    return clamp(0.56 + grain - (1.0 - flute) * 0.34 - (1.0 - strata) * 0.14, 0.0, 1.0);
}

@fragment
fn fs_terrain(in: TerrainVertexOut) -> @location(0) vec4<f32> {
    // Evaluate screen-space UV & world derivatives BEFORE any non-uniform discard or branch!
    let tex = textureSample(t_terrain, s_terrain, in.uv);
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    let world_pos_pre = vec3<f32>(in.world_xz.x, in.world_y, in.world_xz.y);
    let wp_dx = dpdx(world_pos_pre);
    let wp_dy = dpdy(world_pos_pre);
    let is_water = in.water.x > 0.5
        && (in.water.x < 1.5 || (in.world_y <= cam.water_params.x + 0.035 && shore_water(tex)));
    // Clip underwater & water-plane terrain during the planar reflection pass so only
    // elevated cliffs, hills, and riverbanks reflect into the water mirror.
    if cam.water_params.y > 0.5 && (is_water || in.world_y < cam.water_params.x + 0.015) {
        discard;
    }
    let relief_str = select(0.0, cam.mc_wonders.w, cam.mc_fx.w > 0.5);
    let is_key_blue = tex.r < 0.14 && tex.g < 0.16 && tex.b > 0.25 && tex.b > (tex.g * 2.1 + 0.12);
    var rgb = tex.rgb;
    if tex.a < 0.96 || is_key_blue {
        let fb = textureSampleLevel(t_terrain, s_terrain, in.fallback_uv, 0.0);
        let fb_blue = fb.r < 0.14 && fb.g < 0.16 && fb.b > 0.25 && fb.b > (fb.g * 2.1 + 0.12);
        if fb.a >= 0.96 && !fb_blue {
            rgb = fb.rgb;
        } else {
            rgb = vec3<f32>(0.52, 0.56, 0.60);
        }
    }
    // Clean sea-reef boulder edge guard: if a water-colored TMP texel bleeds onto the elevated
    // 3D slope of a sea-reef rock (`in.water.x > 1.5 && !is_water`), replace it with natural coastal stone!
    if in.water.x > 1.5 && !is_water && shore_water(tex) {
        let stone_n = sky_fbm(in.world_xz * 5.2 + vec2<f32>(1.9, 4.3));
        rgb = mix(vec3<f32>(0.48, 0.40, 0.30), vec3<f32>(0.72, 0.58, 0.38), stone_n);
    }
    let base_n = normalize(in.normal);
    let cliff_mask = smoothstep(0.86, 0.58, base_n.y);
    let world_pos = vec3<f32>(in.world_xz.x, in.world_y, in.world_xz.y);
    var n = base_n;
    var relief_ao = 1.0;
    if relief_str > 0.02 && !is_water {
        let grass = mc_grass_mask(rgb);
        // Smooth 2-radius bilinear taps strictly guarded against tile gutters (matches ref_06.jpg!)
        let step_u = clamp(uv_dx * 1.65, vec2<f32>(-0.0035), vec2<f32>(0.0035));
        let step_v = clamp(uv_dy * 1.65, vec2<f32>(-0.0035), vec2<f32>(0.0035));
        let c_r = mc_safe_terrain_sample(in.uv + step_u, rgb);
        let c_l = mc_safe_terrain_sample(in.uv - step_u, rgb);
        let c_d = mc_safe_terrain_sample(in.uv + step_v, rgb);
        let c_u = mc_safe_terrain_sample(in.uv - step_v, rgb);
        let hr = mc_surface_relief_h(c_r);
        let hl = mc_surface_relief_h(c_l);
        let hd = mc_surface_relief_h(c_d);
        let hu = mc_surface_relief_h(c_u);
        let hc_img = mc_surface_relief_h(rgb);
        // Soft beveled grass-over-sand edge normal projected cleanly into world XZ
        let grad_img = vec2<f32>(hr - hl, hd - hu);
        let edge_mag = clamp(length(grad_img), 0.0, 1.0);
        // World-space smooth rolling cushion + carved horizontal cliff strata
        let eps = 0.16;
        let hc = mc_terrain_height(in.world_xz, in.world_y, grass, cliff_mask);
        let hx = mc_terrain_height(in.world_xz + vec2<f32>(eps, 0.0), in.world_y, grass, cliff_mask);
        let hz = mc_terrain_height(in.world_xz + vec2<f32>(0.0, eps), in.world_y, grass, cliff_mask);
        let bump_gain = mix(0.24 + grass * 0.44, 1.15, cliff_mask) * relief_str;
        let dx = (hx - hc) * bump_gain / eps;
        let dz = (hz - hc) * bump_gain / eps;
        // Combine smooth macro world relief + soft grass/sand lip bevel normal
        let right_xz = normalize(vec2<f32>(cam.camera_right.x, cam.camera_right.z) + vec2<f32>(0.0001, 0.0));
        let fwd_xz = vec2<f32>(-right_xz.y, right_xz.x);
        let lip_xz = (right_xz * grad_img.x + fwd_xz * grad_img.y) * (1.25 * relief_str * (1.0 - cliff_mask * 0.6));
        n = normalize(n + clamp(vec3<f32>(-dx - lip_xz.x, 0.0, -dz - lip_xz.y), vec3<f32>(-0.58), vec3<f32>(0.58)));
        // Crisp warm-shadowed undercut right on grass-to-sand bevels + subtle lifted turf brightness
        let avg_nb = (hr + hl + hd + hu) * 0.25;
        let undercut = smoothstep(0.06, 0.42, avg_nb - hc_img) * edge_mag;
        let turf_lift = mix(0.96, 1.07, grass);
        let macro_ao = mix(1.0, clamp(0.92 + 0.16 * hc, 0.88, 1.08), clamp(relief_str * 0.65, 0.0, 0.85));
        relief_ao = turf_lift * macro_ao * (1.0 - undercut * 0.22 * clamp(relief_str, 0.0, 1.4));
    }
    // Crisp HD World-Space Procedural Normal Mapping + Tri-Planar Rock Cliff Relief
    // Replaces flat/stretched low-res TMP ground & cliff slopes with crisp physical 3D normals + crevice AO!
    let dist_eye_t = length(cam.water_eye.xyz - world_pos);
    let hd_fade = (1.0 - smoothstep(14.0, 46.0, dist_eye_t)) * select(0.0, 1.0, cam.mc_fx.w > 0.5);
    var terrain_spec = 0.05;
    var terrain_shininess = 24.0;
    if hd_fade > 0.01 && !is_water {
        let grass_m = mc_grass_mask(rgb);
        let snow_m = select(0.0, smoothstep(0.55, 0.80, dot(rgb, vec3<f32>(0.33, 0.34, 0.33))), cam.sky_params.w == 1.0);
        let sand_m = smoothstep(0.06, 0.22, rgb.r - rgb.b)
            * (1.0 - grass_m)
            * smoothstep(0.38, 0.62, rgb.r)
            * (1.0 - snow_m);
        let slope_m = smoothstep(0.975, 0.80, base_n.y);
        let rel_gain = clamp(0.65 + relief_str * 0.55, 0.45, 1.55) * hd_fade;

        if cliff_mask > 0.08 {
            // === Authentic 2D-Reference-to-3D Cliff Relief Reconstruction ===
            // 1. Tangent-space Steep Parallax Occlusion Mapping (POM) driven by the ACTUAL original RA2
            //    TMP cliff tile luminance heightfield + high-frequency vertical rock-fissure micro-detail!
            // 2. Sobel-gradient 3D normal map derived directly from the POM-displaced RA2 rock ribs & crevices.
            // 3. 4-step tangent-space self-shadowing inside deep crevices + crisp crevice Ambient Occlusion.
            // 4. Preserves ~85% of the authentic original RA2 cliff art & theater stratification while
            //    eliminating pixel-mosaic blockiness up close!
            let grass_fallback = mc_grass_mask(rgb);
            let tmp_trust = 1.0 - smoothstep(0.32, 0.68, grass_fallback);

            // Orthonormal cliff tangent frame: T = horizontal along cliff, B = vertical up cliff, N = base_n
            let c_tan = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), base_n) + vec3<f32>(1e-5, 0.0, 0.0));
            let c_bitan = normalize(cross(base_n, c_tan));

            // Map world-space tangent steps (T, B) to atlas UV steps (du_t, du_b) via screen Jacobian
            let dtx = dot(wp_dx, c_tan);
            let dbx = dot(wp_dx, c_bitan);
            let dty = dot(wp_dy, c_tan);
            let dby = dot(wp_dy, c_bitan);
            let det = dtx * dby - dbx * dty;
            var uv_per_t = vec2<f32>(0.0);
            var uv_per_b = vec2<f32>(0.0);
            if abs(det) > 1e-6 {
                let inv_det = 1.0 / det;
                uv_per_t = (uv_dx * dby - uv_dy * dbx) * inv_det;
                uv_per_b = (uv_dy * dtx - uv_dx * dty) * inv_det;
                // Clamp atlas UV step so grazing angles never jump across atlas tile boundaries
                let max_rate = 0.028;
                let rt_len = length(uv_per_t);
                if rt_len > max_rate { uv_per_t = uv_per_t * (max_rate / rt_len); }
                let rb_len = length(uv_per_b);
                if rb_len > max_rate { uv_per_b = uv_per_b * (max_rate / rb_len); }
            }

            // View vector in cliff tangent space for 8-step Steep Parallax Occlusion Mapping (POM)
            let view_w = normalize(cam.water_eye.xyz - world_pos);
            let v_t = dot(view_w, c_tan);
            let v_b = dot(view_w, c_bitan);
            let v_n = max(abs(dot(view_w, base_n)), 0.36);
            let pom_fade = (1.0 - smoothstep(10.0, 32.0, dist_eye_t)) * cliff_mask;
            let pom_depth = 0.14 * pom_fade;
            let step_tb = vec2<f32>(v_t, v_b) * (pom_depth / v_n);

            var cur_tb = vec2<f32>(0.0);
            var prev_tb = vec2<f32>(0.0);
            var cur_layer = 1.0;
            var prev_diff = 0.0;
            var cur_h = 0.5;
            var hit_uv = in.uv;
            var hit_p = world_pos;

            if pom_fade > 0.05 {
                let num_steps = 8;
                let d_layer = 1.0 / f32(num_steps);
                let d_tb = step_tb * d_layer;
                for (var si = 0; si < num_steps; si = si + 1) {
                    let s_uv = in.uv - clamp(uv_per_t * cur_tb.x + uv_per_b * cur_tb.y, vec2<f32>(-0.0055), vec2<f32>(0.0055));
                    let s_p = world_pos - c_tan * cur_tb.x - c_bitan * cur_tb.y;
                    let s_rgb = mc_safe_terrain_sample(s_uv, rgb);
                    let h_tmp = mc_cliff_tmp_height(s_rgb);
                    let h_mic = mc_cliff_micro_detail(s_p);
                    cur_h = mix(h_mic, h_tmp * 0.66 + h_mic * 0.34, tmp_trust);
                    let diff = cur_layer - cur_h;
                    if diff <= 0.0 {
                        // Secant interpolation between last two steps eliminates POM layer banding
                        let w_sec = clamp(-diff / max(prev_diff - diff, 0.0001), 0.0, 1.0);
                        cur_tb = mix(cur_tb, prev_tb, w_sec);
                        break;
                    }
                    prev_tb = cur_tb;
                    prev_diff = diff;
                    cur_tb += d_tb;
                    cur_layer -= d_layer;
                }
                hit_uv = in.uv - clamp(uv_per_t * cur_tb.x + uv_per_b * cur_tb.y, vec2<f32>(-0.0055), vec2<f32>(0.0055));
                hit_p = world_pos - c_tan * cur_tb.x - c_bitan * cur_tb.y;
            }

            // 5-tap edge-preserving filtered sample of the POM-displaced RA2 TMP cliff tile:
            // Melts away harsh 30px square mosaic edges while keeping 100% of the authentic RA2 rock color
            // stratification, theater palette, and vertical shading zones!
            let f_du = clamp(uv_per_t * 0.095, vec2<f32>(-0.0032), vec2<f32>(0.0032));
            let f_dv = clamp(uv_per_b * 0.095, vec2<f32>(-0.0032), vec2<f32>(0.0032));
            let s_c = mc_safe_terrain_sample(hit_uv, rgb);
            let s_r = mc_safe_terrain_sample(hit_uv + f_du, s_c);
            let s_l = mc_safe_terrain_sample(hit_uv - f_du, s_c);
            let s_u = mc_safe_terrain_sample(hit_uv + f_dv, s_c);
            let s_d = mc_safe_terrain_sample(hit_uv - f_dv, s_c);
            let pom_rgb = (s_c * 2.0 + s_r + s_l + s_u + s_d) * (1.0 / 6.0);
            let h_center_tmp = mc_cliff_tmp_height(pom_rgb);
            let h_center_mic = mc_cliff_micro_detail(hit_p);
            let h_center = mix(h_center_mic, h_center_tmp * 0.52 + h_center_mic * 0.48, tmp_trust);

            // Sobel / Central-Difference 3D Tangent Normal Map directly from the filtered RA2 TMP + micro-fissure relief!
            let eps_tb = 0.056;
            let du_t = clamp(uv_per_t * eps_tb, vec2<f32>(-0.0024), vec2<f32>(0.0024));
            let du_b = clamp(uv_per_b * eps_tb, vec2<f32>(-0.0024), vec2<f32>(0.0024));
            let h_tr = mix(
                mc_cliff_micro_detail(hit_p + c_tan * eps_tb),
                mc_cliff_tmp_height(mc_safe_terrain_sample(hit_uv + du_t, pom_rgb)) * 0.52 + mc_cliff_micro_detail(hit_p + c_tan * eps_tb) * 0.48,
                tmp_trust,
            );
            let h_tl = mix(
                mc_cliff_micro_detail(hit_p - c_tan * eps_tb),
                mc_cliff_tmp_height(mc_safe_terrain_sample(hit_uv - du_t, pom_rgb)) * 0.52 + mc_cliff_micro_detail(hit_p - c_tan * eps_tb) * 0.48,
                tmp_trust,
            );
            let h_bu = mix(
                mc_cliff_micro_detail(hit_p + c_bitan * eps_tb),
                mc_cliff_tmp_height(mc_safe_terrain_sample(hit_uv + du_b, pom_rgb)) * 0.52 + mc_cliff_micro_detail(hit_p + c_bitan * eps_tb) * 0.48,
                tmp_trust,
            );
            let h_bd = mix(
                mc_cliff_micro_detail(hit_p - c_bitan * eps_tb),
                mc_cliff_tmp_height(mc_safe_terrain_sample(hit_uv - du_b, pom_rgb)) * 0.52 + mc_cliff_micro_detail(hit_p - c_bitan * eps_tb) * 0.48,
                tmp_trust,
            );
            let grad_t = clamp((h_tr - h_tl) / (2.0 * eps_tb), -5.5, 5.5);
            let grad_b = clamp((h_bu - h_bd) / (2.0 * eps_tb), -5.5, 5.5);
            let c_w = cliff_mask * rel_gain;
            let tang_pert = (c_tan * grad_t + c_bitan * grad_b) * (0.14 * c_w);
            n = normalize(n - clamp(tang_pert, vec3<f32>(-0.68), vec3<f32>(0.68)));

            // 4-Step Tangent-Space Self-Shadowing inside deep cliff crevices along sun_dir (balanced, never crushed black!)
            var pom_shadow = 1.0;
            let sun_w = normalize(cam.sun_dir.xyz);
            let s_n = dot(sun_w, base_n);
            if pom_fade > 0.08 && s_n > 0.08 {
                let s_t = dot(sun_w, c_tan);
                let s_b = dot(sun_w, c_bitan);
                let s_step = vec2<f32>(s_t, s_b) * (0.042 / max(s_n, 0.38));
                var sh_occ = 0.0;
                for (var k = 1; k <= 4; k = k + 1) {
                    let fk = f32(k);
                    let k_tb = s_step * fk;
                    let k_uv = hit_uv + clamp(uv_per_t * k_tb.x + uv_per_b * k_tb.y, vec2<f32>(-0.0040), vec2<f32>(0.0040));
                    let k_p = hit_p + c_tan * k_tb.x + c_bitan * k_tb.y;
                    let kh = mix(
                        mc_cliff_micro_detail(k_p),
                        mc_cliff_tmp_height(mc_safe_terrain_sample(k_uv, pom_rgb)) * 0.52 + mc_cliff_micro_detail(k_p) * 0.48,
                        tmp_trust,
                    );
                    let ray_h = h_center + fk * 0.18;
                    sh_occ = max(sh_occ, (kh - ray_h) * (1.15 - fk * 0.20));
                }
                pom_shadow = 1.0 - clamp(sh_occ * 0.72 * pom_fade, 0.0, 0.26);
            }

            // Crisp high-frequency sedimentary rock grain + balanced crevice AO (matches warm RA2 ochre cliffs!)
            let u1 = hit_p.x * 1.13 - hit_p.z * 0.87;
            let u2 = hit_p.x * 0.79 + hit_p.z * 1.21;
            let fine_grain = sky_fbm(vec2<f32>(u1 * 10.5 - u2 * 5.2, hit_p.y * 8.0));
            let micro_speck = sky_noise(vec2<f32>(u1 * 24.0 + u2 * 13.0, hit_p.y * 19.0));
            let detail_mod = (0.88 + 0.24 * fine_grain) * (0.94 + 0.12 * micro_speck);
            // Keep warm sunlit sandstone/ochre body bright & readable even on shaded cliff sides (floor 0.76!)
            let cavity_ao = clamp(0.76 + h_center * 0.34, 0.74, 1.08) * pom_shadow;
            let cool_crevice = mix(vec3<f32>(0.92, 0.93, 0.99), vec3<f32>(1.04, 1.01, 0.96), clamp(h_center * 1.2, 0.0, 1.0));
            // Harmonize low-res TMP color with theater rock sandstone/slate tone to hide pixel staircase artifacts
            let is_snow_c = cam.sky_params.w == 1.0;
            let is_desert_c = cam.sky_params.w == 2.0;
            let is_urban_c = cam.sky_params.w == 3.0;
            var rock_hi = vec3<f32>(0.84, 0.58, 0.30);
            var rock_mid = vec3<f32>(0.62, 0.39, 0.19);
            var rock_lo = vec3<f32>(0.34, 0.20, 0.10);
            if is_snow_c {
                rock_hi = vec3<f32>(0.70, 0.76, 0.84);
                rock_mid = vec3<f32>(0.48, 0.54, 0.62);
                rock_lo = vec3<f32>(0.26, 0.30, 0.36);
            } else if is_desert_c {
                rock_hi = vec3<f32>(0.88, 0.62, 0.32);
                rock_mid = vec3<f32>(0.66, 0.42, 0.20);
                rock_lo = vec3<f32>(0.36, 0.21, 0.10);
            } else if is_urban_c {
                rock_hi = vec3<f32>(0.64, 0.60, 0.55);
                rock_mid = vec3<f32>(0.44, 0.42, 0.38);
                rock_lo = vec3<f32>(0.24, 0.23, 0.21);
            }
            var hd_rock = mix(rock_lo, rock_mid, smoothstep(0.10, 0.52, h_center));
            hd_rock = mix(hd_rock, rock_hi, smoothstep(0.46, 0.88, h_center));
            // Retain authentic filtered RA2 TMP palette & stratification (~65%) blended with crisp HD rock strata (~35%),
            // rising smoothly to ~85% HD rock only if the face fell back to green grass.
            let hd_blend = mix(0.36, 0.88, smoothstep(0.24, 0.64, grass_fallback));
            var authentic_rock = mix(pom_rgb, hd_rock, hd_blend) * detail_mod * cool_crevice * cavity_ao;

            rgb = mix(rgb, authentic_rock, cliff_mask);
            terrain_spec = mix(0.05, 0.13, cliff_mask);
            terrain_shininess = mix(24.0, 36.0, cliff_mask);
        } else {
            // Material-adaptive ground & ramp tangent normal map (grass tufts, sand ripples, concrete, snow)
            let eps = 0.065;
            let hc = mc_ground_normal_height(in.world_xz, grass_m, sand_m, snow_m, slope_m);
            let hx = mc_ground_normal_height(in.world_xz + vec2<f32>(eps, 0.0), grass_m, sand_m, snow_m, slope_m);
            let hz = mc_ground_normal_height(in.world_xz + vec2<f32>(0.0, eps), grass_m, sand_m, snow_m, slope_m);
            let bump_str = mix(0.11, 0.24, slope_m) * rel_gain;
            let gx = clamp((hx - hc) * bump_str / eps, -0.52, 0.52);
            let gz = clamp((hz - hc) * bump_str / eps, -0.52, 0.52);
            n = normalize(n + vec3<f32>(-gx, 0.0, -gz));
            // Subtle crisp micro-albedo variation tied to normal height (makes ground read high-res up close)
            let micro_ao = clamp(1.0 + hc * mix(0.16, 0.26, slope_m) * hd_fade, 0.84, 1.14);
            rgb = clamp(rgb * micro_ao, vec3<f32>(0.0), vec3<f32>(1.0));
            // Subtle sunlit quartz/snow/asphalt micro-glint
            terrain_spec = 0.05 + sand_m * 0.06 + snow_m * 0.12 + (1.0 - grass_m - sand_m - snow_m) * 0.04;
            terrain_shininess = mix(24.0, 48.0, max(snow_m, sand_m * 0.7));
        }
    }

    var styled = shade_surface_style(rgb * in.tint, n, cam.params.x, cam.params.y, true);
    let native_water = shore_water(tex);
    if is_water {
        // Use the source only for fine palette variation. A bridge or dry
        // fallback tile must never tint the water beneath its deck.
        let mean = select(vec3<f32>(66.,68.,89.),vec3<f32>(57.,59.,83.),cam.sky_params.w == 3.0);
        let residual = clamp(tex.rgb - mean/255.0, vec3<f32>(-0.085), vec3<f32>(0.085));
        let grain = select(vec3<f32>(0.), residual * 0.67, native_water);
        let water = water_surface(vec3<f32>(in.world_xz.x,in.world_y,in.world_xz.y), in.water.y, in.tint, grain);
        styled = water.color;
        n = water.normal;
    }
    let field = field_at(in.world_xz);
    if field.w == 0.0 { discard; }
    let fog = field.x * field.y;
    let occlusion = sample_sun_shadow(in.sun_clip, in.clip_pos.xy, 0.00014, fog);
    var ground: vec3<f32>;
    if cam.mc_fx.w > 0.5 && !is_water {
        // True Shaderpack terrain relighting (sun/moon color temp, cool sky shadows, hemisphere ambient)
        let base_ground = rgb * in.tint * relief_ao;
        ground = mc_relight(base_ground, world_pos, n, occlusion, terrain_spec, terrain_shininess, true, 2u);

        // Crisp rain puddles / wet ground mirror reflection ("雨天脚底下的水反")
        let wet = cam.mc_fx.y;
        let puddle_str = cam.mc_fog.z;
        if wet > 0.02 && puddle_str > 0.01 {
            let eye_dir = normalize(cam.water_eye.xyz - world_pos);
            let flat_mask = smoothstep(0.86, 0.96, base_n.y);
            let p_n1 = sky_fbm(in.world_xz * 0.38 + vec2<f32>(2.1, 7.3));
            let p_n2 = sky_noise(in.world_xz * 1.25 - vec2<f32>(5.4, 1.9));
            let puddle_field = p_n1 * 0.72 + p_n2 * 0.28;
            // Clean BSL/Complementary puddle sheen: subtle glassy pools, never blotchy grey smudges
            let puddle = smoothstep(0.56, 0.64, puddle_field) * flat_mask * wet * puddle_str;
            let damp_rim = smoothstep(0.46, 0.57, puddle_field) * flat_mask * wet;
            ground *= 1.0 - wet * 0.14 - damp_rim * 0.10;
            let wet_h = normalize(normalize(cam.sun_dir.xyz) + eye_dir);
            let wet_sheen = pow(max(dot(n, wet_h), 0.0), 56.0) * wet * 0.12;
            ground += cam.mc_light_col.rgb * wet_sheen;

            if puddle > 0.01 {
                let d_eye = length(cam.water_eye.xyz - world_pos);
                let det = 1.0 - smoothstep(10.0, 44.0, d_eye);
                let rip = mc_raindrop_ripple(in.world_xz, cam.sky_params.x, wet, det) * 0.16;
                let pn = normalize(vec3<f32>(-rip.x, 1.0, -rip.y));
                let refl_ray = reflect(-eye_dir, pn);
                let sky_refl = mc_sky_radiance_ex(vec3<f32>(refl_ray.x, max(refl_ray.y, 0.03), refl_ray.z), 6);
                let fresnel = 0.14 + 0.86 * pow(1.0 - clamp(dot(pn, eye_dir), 0.0, 1.0), 4.0);
                let puddle_bed = ground * 0.62;
                var puddle_col = mix(puddle_bed, sky_refl, clamp(fresnel * (0.58 + 0.30 * puddle_str), 0.14, 0.84));
                let s_dot = max(dot(normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0)), refl_ray), 0.0);
                puddle_col += cam.mc_light_col.rgb * pow(s_dot, 140.0) * 0.80 * smoothstep(-0.04, 0.06, cam.mc_sun_pos.w);
                puddle_col += vec3<f32>(0.42, 0.58, 0.92) * cam.mc_fx.z * 0.24;
                ground = mix(ground, puddle_col, clamp(puddle * 0.82, 0.0, 0.82));
            }
        }
    } else {
        ground = styled * (vec3<f32>(1.0) - vec3<f32>(0.32,0.29,0.23) * occlusion);
    }
    // Subtle wet tide-line darkening STRICTLY on elevated 3D sea-reef rocks (`world_y > water + 0.008`),
    // NEVER across flat beach tiles (eliminates blocky polka-dot white foam halos on sandy shores!).
    if cam.mc_fx.w > 0.5 && !is_water && in.water.x > 1.5 && in.world_y > cam.water_params.x + 0.008 {
        let h_above = in.world_y - cam.water_params.x;
        let wet_line = 1.0 - smoothstep(0.0, 0.12, h_above);
        ground *= 1.0 - wet_line * 0.26;
    }
    let out_alpha = field.w;
    let lit_ground = mc_aerial_fog(world_pos, combat_light(world_pos, n, ground, select(2u, 3u, is_water), fog));
    // Under MC mode, seamless adaptive infinite horizon (`t_border_biome`) handles map edges cleanly
    // without a pale border mist band (Fog-of-War & shroud `field.xy` remain 100% intact!).
    let mist_field = select(field, vec4<f32>(field.x, field.y, 1.0, field.w), cam.mc_fx.w > 0.5);
    let final_rgb = mist_color(in.world_xz, lit_ground, mist_field);
    return vec4<f32>(out_scene_rgb(final_rgb), out_alpha);
}

// ===========================================================================
// 2. 3D Voxel Unit Pipeline (Group 1 = PaletteSet BGL)
// ===========================================================================

@group(1) @binding(0) var t_vox_palette: texture_2d<f32>;
@group(1) @binding(1) var t_vox_house_ramp: texture_2d<f32>;

struct VoxelVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color_index: u32,
};

struct VoxelInstanceIn {
    @location(3) model_0: vec4<f32>,
    @location(4) model_1: vec4<f32>,
    @location(5) model_2: vec4<f32>,
    @location(6) model_3: vec4<f32>,
    @location(7) tint_alpha: vec4<f32>,
    @location(8) remap_and_pal: vec2<u32>,
    @location(9) slice_params: vec4<f32>,
};

struct VoxelVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) tint_alpha: vec4<f32>,
    @location(2) @interpolate(flat) color_index: u32,
    @location(3) @interpolate(flat) remap_row: u32,
    @location(4) @interpolate(flat) source_palette: u32,
    @location(5) world_pos: vec3<f32>,
    @location(6) @interpolate(flat) slice_params: vec4<f32>,
};

@vertex
fn vs_voxel(vert: VoxelVertexIn, inst: VoxelInstanceIn) -> VoxelVertexOut {
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    var world_pos = model * vec4<f32>(vert.pos, 1.0);
    // Top-weighted foliage wind sway for 3D VXL trees (bit 15 = VXL_FOLIAGE_SWAY)
    if (inst.remap_and_pal.y & 0x8000u) != 0u && cam.mc_env.z > 0.001 {
        let base_y = model[3].y;
        let h_rel = max(world_pos.y - base_y, 0.0);
        let sway_w = clamp(h_rel * 0.65, 0.0, 1.2);
        let storm_mul = 1.0 + select(0.0, cam.mc_fx.x * 1.15, cam.mc_env.w > 0.5);
        let phase = cam.sky_params.x * (1.85 + 0.55 * storm_mul) + model[3].x * 0.73 + model[3].z * 0.51;
        let gust = sin(phase) + 0.42 * sin(phase * 2.13 + world_pos.y * 1.9);
        world_pos.x += gust * 0.048 * sway_w * sway_w * cam.mc_env.z * storm_mul;
        world_pos.z += cos(phase * 0.87 + 1.1) * 0.032 * sway_w * sway_w * cam.mc_env.z * storm_mul;
    }
    let world_norm = (model * vec4<f32>(vert.normal, 0.0)).xyz;
    var out: VoxelVertexOut;
    out.clip_pos = cam.view_proj * world_pos;
    out.world_normal = world_norm;
    out.tint_alpha = inst.tint_alpha;
    out.color_index = vert.color_index;
    out.remap_row = inst.remap_and_pal.x;
    out.source_palette = inst.remap_and_pal.y;
    out.world_pos = world_pos.xyz;
    out.slice_params = inst.slice_params;
    return out;
}

// Imported buildings may have red or magenta remap paint baked into their
// palette or texture. Select only that paint, preserving masonry and foliage.
fn building_paint_mask(rgb: vec3<f32>) -> f32 {
    let lesser = max(rgb.g, rgb.b);
    let red = smoothstep(0.09, 0.24, rgb.r - lesser)
        * (1.0 - smoothstep(0.46, 0.60, lesser / max(rgb.r, 0.001)));
    let magenta = smoothstep(0.10, 0.24, min(rgb.r, rgb.b) - rgb.g);
    return max(red, magenta);
}

@fragment
fn fs_voxel(in: VoxelVertexOut) -> @location(0) vec4<f32> {
    if cam.water_params.y > 0.5 && in.world_pos.y < cam.water_params.x - 0.01 { discard; }
    let auto_paint = (in.source_palette & 0x100u) != 0u;
    let neutral_building = (in.source_palette & 0x200u) != 0u;
    let garrison_paint = (in.source_palette & 0x400u) != 0u;
    let pal_row = in.source_palette & 0xFFu;
    let native_remap = pal_row == 0u && in.color_index >= 16u && in.color_index < 32u;
    var team_pixel = native_remap;
    var encoded: vec3<f32>;
    if (in.color_index & 0xFF000000u) != 0u {
        encoded = unpack4x8unorm(in.color_index).rgb;
    } else if native_remap {
        encoded = textureLoad(
            t_vox_house_ramp,
            vec2<i32>(i32(in.color_index - 16u), i32(in.remap_row)),
            0,
        ).rgb;
    } else {
        encoded = textureLoad(
            t_vox_palette,
            vec2<i32>(i32(in.color_index), i32(pal_row)),
            0,
        ).rgb;
        if (auto_paint || garrison_paint) && in.remap_row > 0u {
            let house_col = textureLoad(
                t_vox_house_ramp,
                vec2<i32>(3, i32(in.remap_row)),
                0,
            ).rgb;
            let lum = dot(encoded, vec3<f32>(0.299, 0.587, 0.114));
            let max_c = max(encoded.r, max(encoded.g, encoded.b));
            // Recolor ONLY explicit faction marker hues (magenta, pure red e.g. ATESLA, or vivid cobalt blue)
            // on models without native 16..31 remap indices, leaving neutral concrete/metal untouched.
            let mag_excess = min(encoded.r, encoded.b) - encoded.g;
            let mag_mask = smoothstep(0.07, 0.18, mag_excess)
                * smoothstep(0.18, 0.34, max(encoded.r, encoded.b));
            let red_excess = encoded.r - max(encoded.g, encoded.b);
            let red_pure = 1.0 - smoothstep(0.20, 0.34, max(encoded.g, encoded.b) / max(encoded.r, 0.001));
            let red_mask = smoothstep(0.24, 0.40, red_excess)
                * smoothstep(0.32, 0.48, encoded.r)
                * red_pure;
            let blue_excess = encoded.b - max(encoded.r, encoded.g);
            let blue_pure = 1.0 - smoothstep(0.54, 0.68, max(encoded.r, encoded.g) / max(encoded.b, 0.001));
            let blue_mask = smoothstep(0.12, 0.22, blue_excess)
                * smoothstep(0.18, 0.32, encoded.b)
                * blue_pure;
            let original_mask = max(mag_mask, max(red_mask, blue_mask));
            let paint_mask = select(original_mask, building_paint_mask(encoded), garrison_paint);
            let brightness = select(lum, max_c, red_mask > max(mag_mask, blue_mask));
            let painted = house_col * clamp(brightness * 1.32 + 0.16, 0.28, 1.16);
            team_pixel = paint_mask > 0.1;
            encoded = mix(encoded, painted, paint_mask);
        }
    }
    if neutral_building {
        let gray = dot(encoded, vec3<f32>(0.299, 0.587, 0.114));
        encoded = mix(encoded, vec3<f32>(gray), select(building_paint_mask(encoded), 1.0, native_remap));
        team_pixel = false;
    }
    if (in.source_palette & 0x800u) != 0u {
        let luma = dot(encoded, vec3<f32>(0.299, 0.587, 0.114));
        encoded = mix(encoded, luma * vec3<f32>(1.0, 0.96, 0.91), 0.64) * 0.79;
    }
    let n_len = length(in.world_normal);
    let n = select(vec3<f32>(0.0, 1.0, 0.0), in.world_normal / n_len, n_len > 0.0001);
    let material_id = select((in.source_palette >> 12u) & 7u, 2u, (in.source_palette & 0x800u) != 0u);
    let kind = surface_kind(material_id,encoded,team_pixel,1.0);
    let field = field_at(in.world_pos.xz);
    if field.w == 0.0 || field.y == 0.0 { discard; }
    let fog_vis = field.x * field.y;
    // Real self-shadows & inter-object shadows (turrets on hulls, buildings on units, Kirovs on bases!)
    let vox_shadow_pos = in.world_pos + n * 0.048;
    let vox_sc = (sunlight.view_proj * vec4<f32>(vox_shadow_pos, 1.0)).xyz;
    let vox_occ = select(0.0, sample_sun_shadow(vox_sc, in.clip_pos.xy, 0.00055, fog_vis), cam.fog_info.w < 0.5);
    var lit: vec3<f32>;
    if cam.mc_fx.w > 0.5 {
        let base_c = encoded * in.tint_alpha.rgb;
        let sp = select(0.16, 0.42, kind == 3u || kind == 4u);
        let sh = select(28.0, 64.0, kind == 3u || kind == 4u);
        let is_vxl_tree = (in.source_palette & 0x8000u) != 0u;
        let vox_emit = select(
            mc_night_emissive(encoded, in.world_pos, n, kind, team_pixel, !neutral_building),
            vec3<f32>(0.0),
            is_vxl_tree,
        );
        lit = mc_relight(base_c, in.world_pos, n, vox_occ * 0.85, sp, sh, false, kind)
            + vox_emit;
    } else {
        lit = shade_surface_style(encoded * in.tint_alpha.rgb, n, cam.params.z, cam.params.w, false);
        lit = material_response(lit,encoded*in.tint_alpha.rgb,n,kind);
        lit *= vec3<f32>(1.0) - vec3<f32>(0.28, 0.26, 0.22) * vox_occ;
    }
    var alpha = in.tint_alpha.a;

    // Clean first-person roof/hatch cutout (slice_params.w ~= 3.0),
    // waterline clip for swimming / wading units (slice_params.w ~= 2.0), and
    // holographic / welding scanline construction & selling slice (w ~= +/-1.0)
    if in.slice_params.w > 2.5 {
        if in.world_pos.y > in.slice_params.y {
            discard;
        }
    } else if abs(in.slice_params.w - 2.0) < 0.25 {
        let water_y = in.slice_params.y;
        let dy = in.world_pos.y - water_y;
        if dy < 0.0 {
            discard;
        }
        if dy < 0.05 {
            let ripple = (1.0 - dy / 0.05) * 0.36;
            lit = mix(lit, vec3<f32>(0.58, 0.84, 0.98), ripple);
        }
    } else if abs(in.slice_params.w) > 0.5 {
        let cut_y = mix(in.slice_params.y, in.slice_params.z, clamp(in.slice_params.x, 0.0, 1.0));
        let dy = in.world_pos.y - cut_y;
        let is_sell = in.slice_params.w < 0.0;
        let scan_col = select(vec3<f32>(0.38, 0.94, 1.0), vec3<f32>(1.0, 0.45, 0.14), is_sell);
        if dy > 0.14 {
            let g = abs(fract(in.world_pos * 4.5) - vec3<f32>(0.5));
            let line = max(step(0.39, g.x), max(step(0.39, g.y), step(0.39, g.z)));
            if line < 0.5 {
                discard;
            }
            lit = scan_col * 0.85;
            alpha = 0.52;
        } else if abs(dy) <= 0.14 {
            let flash = 1.0 - abs(dy) / 0.14;
            lit = mix(lit, scan_col * 1.45, flash * 0.88);
        }
    }
    // Negative progress on a completed provider identifies its charged
    // material. Keep the base, faction paint and nearby objects untouched.
    if in.slice_params.w == 0.0 && in.slice_params.x < -0.5 && !team_pixel {
        let height = max(0.01, in.slice_params.z - in.slice_params.y);
        let h = clamp((in.world_pos.y - in.slice_params.y) / height, 0.0, 1.0);
        let id = u32(-in.slice_params.x);
        var charge = vec3<f32>(1.0, 0.43, 0.09); // silo hatch
        switch id {
            case 2u: { charge = vec3<f32>(1.0, 0.11, 0.04); } // Iron Curtain
            case 3u: { charge = vec3<f32>(0.44, 0.73, 1.0); } // storm
            case 4u: { charge = vec3<f32>(0.08, 0.96, 1.0); } // chrono
            case 5u: { charge = vec3<f32>(0.99, 0.22, 0.92); } // dominator
            case 6u: { charge = vec3<f32>(0.42, 1.0, 0.22); } // genetic
            default: {}
        }
        let crown = smoothstep(0.54, 0.85, h);
        let pulse = 0.80 + 0.20 * sin(cam.sky_params.x * 3.6);
        let rim = 1.0 - smoothstep(0.016, 0.064, abs(h - 0.76));
        let intensity = clamp((0.50 * crown + 0.52 * rim) * pulse * field.x, 0.0, 0.90);
        // Keep the band saturated even on already bright concrete or snow.
        lit = mix(lit, charge, intensity * 0.64) + charge * intensity * select(0.35, 0.75, cam.mc_fx.w > 0.5);
    }
    let mist_field_v = select(field, vec4<f32>(field.x, field.y, 1.0, field.w), cam.mc_fx.w > 0.5);
    lit = mist_color(in.world_pos.xz, mc_aerial_fog(in.world_pos, combat_light(in.world_pos,n,lit,kind,fog_vis)), mist_field_v);
    alpha *= select(field.w, smoothstep(0.0, 0.10, field.w), cam.mc_fx.w > 0.5);
    return vec4<f32>(out_scene_rgb(lit), alpha);
}

// ===========================================================================
// 3. 3D SHP Billboard Pipeline (Group 1 = BatchRenderer texture BGL w/ R8Uint)
// ===========================================================================

@group(1) @binding(0) var t_shp_palette: texture_2d<f32>;
@group(1) @binding(1) var s_shp: sampler;
@group(1) @binding(3) var t_shp_indices: texture_2d<u32>;

struct BillboardInstanceIn {
    @location(0) anchor_world: vec3<f32>,
    @location(1) size_world: vec2<f32>,
    @location(2) uv_origin: vec2<f32>,
    @location(3) uv_size: vec2<f32>,
    @location(4) tint_alpha: vec4<f32>,
    @location(5) source_palette: u32,
    @location(6) tilt_up_blend: f32,
};

struct BillboardVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint_alpha: vec4<f32>,
    @location(2) @interpolate(flat) source_palette: u32,
    @location(3) world_xz: vec2<f32>,
};

@vertex
fn vs_billboard(
    @builtin(vertex_index) vid: u32,
    inst: BillboardInstanceIn,
) -> BillboardVertexOut {
    var quad_xy = array<vec2<f32>, 6>(
        vec2<f32>(-0.5, 0.0),
        vec2<f32>(0.5, 0.0),
        vec2<f32>(0.5, 1.0),
        vec2<f32>(-0.5, 0.0),
        vec2<f32>(0.5, 1.0),
        vec2<f32>(-0.5, 1.0),
    );
    var quad_uv = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    let q = quad_xy[vid];
    let uv_t = quad_uv[vid];

    var right = cam.camera_right.xyz;
    var up = normalize(mix(vec3<f32>(0.0, 1.0, 0.0), cam.camera_up.xyz, clamp(inst.tilt_up_blend, 0.0, 1.0)));
    if inst.tilt_up_blend < -0.5 {
        // Horizontal isometric plane quad for bridges, ore/gems, rails, and flat overlays
        right = vec3<f32>(0.70710677, 0.0, -0.70710677);
        up = vec3<f32>(-0.70710677, 0.0, -0.70710677);
    }
    let world_pos = inst.anchor_world
        + right * (q.x * inst.size_world.x)
        + up * (q.y * inst.size_world.y);

    var out: BillboardVertexOut;
    out.clip_pos = cam.view_proj * vec4<f32>(world_pos, 1.0);
    out.uv = inst.uv_origin + uv_t * inst.uv_size;
    out.tint_alpha = inst.tint_alpha;
    out.source_palette = inst.source_palette;
    out.world_xz = inst.anchor_world.xz;
    return out;
}

@fragment
fn fs_billboard(in: BillboardVertexOut) -> @location(0) vec4<f32> {
    var encoded: vec4<f32>;
    var bb_team_pixel = false;
    if in.source_palette == 0u {
        encoded = textureSampleLevel(t_shp_palette, s_shp, in.uv, 0.0);
        if encoded.a < 0.05 {
            discard;
        }
    } else {
        let dims_i = vec2<i32>(textureDimensions(t_shp_indices));
        let dims = vec2<f32>(dims_i);
        let texel = clamp(vec2<i32>(in.uv * dims), vec2<i32>(0), dims_i - vec2<i32>(1));
        let index = textureLoad(t_shp_indices, texel, 0).r;
        if index == 0u {
            discard;
        }
        bb_team_pixel = index >= 16u && index < 32u;
        let rgb = textureLoad(
            t_shp_palette,
            vec2<i32>(i32(index), i32(in.source_palette - 1u)),
            0,
        ).rgb;
        encoded = vec4<f32>(rgb, 1.0);
    }
    if encoded.r < 0.05 && encoded.g < 0.05 && encoded.b > 0.78 {
        discard;
    }
    let field = field_at(in.world_xz);
    if field.w == 0.0 || field.y == 0.0 { discard; }
    var bb_col = encoded.rgb * in.tint_alpha.rgb;
    if cam.mc_fx.w > 0.5 {
        let day = cam.mc_sky.y;
        let twi = cam.mc_sky.z;
        let night_lift = max(cam.mc_atmos.w, 0.35);
        let amb = mix(vec3<f32>(0.24, 0.34, 0.58) * night_lift, vec3<f32>(1.08, 1.04, 0.96), day);
        let env_tint = mix(amb, vec3<f32>(1.16, 0.72, 0.44), twi * 0.62)
            + vec3<f32>(0.54, 0.68, 1.0) * cam.mc_fx.z * 0.52;
        let bb_emit = mc_night_emissive(
            encoded.rgb,
            vec3<f32>(in.world_xz.x, 0.5, in.world_xz.y),
            vec3<f32>(0.0, 0.2, 0.98),
            0u,
            bb_team_pixel,
            in.source_palette > 0u,
        );
        // Always-on HDR fire / flame / ember / plasma glow on SHP sprites (burning soldiers,
        // burning buildings, explosions, flamethrowers, missile exhausts) — glows DAY and NIGHT!
        var fire_emit = vec3<f32>(0.0);
        if !bb_team_pixel {
            let fire_orange = smoothstep(0.68, 0.90, encoded.r)
                * smoothstep(0.24, 0.54, encoded.r - encoded.b)
                * smoothstep(0.20, 0.52, encoded.g)
                * (1.0 - smoothstep(0.45, 0.72, encoded.b));
            let fire_core = smoothstep(0.92, 0.99, encoded.r)
                * smoothstep(0.84, 0.96, encoded.g)
                * smoothstep(0.32, 0.65, encoded.r - encoded.b);
            let plasma_cyan = smoothstep(0.76, 0.95, encoded.b)
                * smoothstep(0.72, 0.94, encoded.g)
                * (1.0 - smoothstep(0.48, 0.74, encoded.r));
            let fire_strength = mix(1.55, 1.05, day);
            fire_emit = encoded.rgb * (fire_orange * 0.95 + fire_core * 1.15 + plasma_cyan * 0.95) * fire_strength;
        }
        bb_col = clamp(bb_col * env_tint + bb_emit + fire_emit, vec3<f32>(0.0), vec3<f32>(3.2));
    }
    let lit = mist_color(in.world_xz, bb_col, field);
    return vec4<f32>(out_scene_rgb(lit), encoded.a * in.tint_alpha.a * field.w);
}

// ===========================================================================
// 4. 3D Textured GLB Mesh Pipeline (Group 1 = BatchRenderer texture BGL)
// ===========================================================================

struct MeshVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

struct MeshInstanceIn {
    @location(3) model_0: vec4<f32>,
    @location(4) model_1: vec4<f32>,
    @location(5) model_2: vec4<f32>,
    @location(6) model_3: vec4<f32>,
    @location(7) tint_alpha: vec4<f32>,
    @location(8) house_rgb: vec4<f32>,
};

struct MeshVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint_alpha: vec4<f32>,
    @location(3) world_xz: vec2<f32>,
    @location(4) @interpolate(flat) house_rgb: vec4<f32>,
    @location(5) world_y: f32,
    @location(6) @interpolate(flat) material_id: u32,
    @location(7) local: vec4<f32>,
};

@vertex
fn vs_mesh(vert: MeshVertexIn, inst: MeshInstanceIn) -> MeshVertexOut {
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    var local_pos = vert.pos;
    var local_normal = vert.normal;
    if inst.house_rgb.w < -1.5 && cam.mc_env.z > 0.001 {
        // GLB tree / foliage wind sway (top-weighted, roots anchored)
        let h_rel = max(local_pos.y, 0.0);
        let sway_w = clamp(h_rel * 0.60, 0.0, 1.2);
        let storm_mul = 1.0 + select(0.0, cam.mc_fx.x * 1.15, cam.mc_env.w > 0.5);
        let phase = cam.sky_params.x * (1.8 + 0.5 * storm_mul) + model[3].x * 0.71 + model[3].z * 0.53;
        local_pos.x += (sin(phase) + 0.35 * sin(phase * 2.2)) * 0.045 * sway_w * sway_w * cam.mc_env.z * storm_mul;
        local_pos.z += cos(phase * 0.83 + 1.4) * 0.03 * sway_w * sway_w * cam.mc_env.z * storm_mul;
    } else if inst.house_rgb.w < -0.5 && inst.house_rgb.w > -1.5 {
        let u = vert.uv.x;
        let radians = cam.sky_params.x * 5.0 - u * 7.5 + model[3].x * 0.38;
        let swing = sin(radians);
        local_pos.z += 0.17 * u * u * swing;
        local_pos.y += u * u * (0.045 * sin(radians + vert.uv.y) - 0.11);
        local_normal = normalize(vec3<f32>(
            -0.17 * (2.0 * u * swing - 7.5 * u * u * cos(radians)), 0.0, 1.0,
        ));
    }
    let world_pos = model * vec4<f32>(local_pos, 1.0);
    let world_norm = (model * vec4<f32>(local_normal, 0.0)).xyz;
    var out: MeshVertexOut;
    out.clip_pos = cam.view_proj * world_pos;
    out.world_normal = world_norm;
    out.uv = vert.uv;
    out.tint_alpha = inst.tint_alpha;
    out.world_xz = world_pos.xz;
    out.material_id = u32(max(0.0,floor(inst.house_rgb.w*0.25)));
    out.world_y = world_pos.y;
    let longitudinal = model[0].xz / max(length(model[0].xz),0.00001);
    out.local = vec4<f32>(local_pos, dot(world_pos.xz,longitudinal));
    out.house_rgb = vec4<f32>(inst.house_rgb.rgb,inst.house_rgb.w-f32(out.material_id)*4.0);
    return out;
}

// Only the wear, tint and damage footprint come from the active SHP.
// The road, paint, curb, steel work and separate timber boards are geometry.
fn bridge_uv(in: MeshVertexOut) -> vec2<f32> {
    let width = abs(in.house_rgb.z);
    let dir = sign(in.house_rgb.z);
    let along = in.local.x * 0.91;
    let across = in.local.z * (width-0.095) / max(width,1.0);
    let pixel = vec2<f32>(30.0*(along-dir*across),15.0*(dir*along+across));
    return in.house_rgb.xy + pixel / vec2<f32>(textureDimensions(t_terrain));
}

fn bridge_finish(in: MeshVertexOut, n: vec3<f32>, sample_rgb: vec3<f32>, footprint: f32) -> vec3<f32> {
    let part = u32(round(in.uv.x));
    let x = in.local.w;
    let z = in.local.z;
    let y = in.local.y;
    let half = abs(in.house_rgb.z);
    let up = max(0.0,n.y);
    let face = vec2<f32>(x+z, y);
    let plane = mix(face,vec2<f32>(x,z),abs(n.y));
    let focus = 1.0-smoothstep(0.007,0.048,footprint);
    let grit = (sky_noise(plane*118.0)-0.5)*focus;
    let stain = sky_noise(plane*vec2<f32>(3.8,5.1))-0.5;
    let worn = clamp(dot(sample_rgb,vec3<f32>(0.30,0.59,0.11))-0.36,-0.22,0.30);
    let edge = half-abs(z);
    var albedo = vec3<f32>(0.19,0.18,0.17);
    if part <= 3u || part == 12u {
        let board = floor(x*3.0);
        let seed = sky_hash(vec2<f32>(board,sign(z)*6.0));
        var grain_uv = vec2<f32>(x,z+y);
        if part == 1u {
            grain_uv = vec2<f32>(z, x+y+seed);
        } else if part == 12u {
            grain_uv = vec2<f32>(y, x+z);
        }
        let warp = sky_noise(grain_uv*vec2<f32>(1.6,8.5));
        let ring = grain_uv.y*53.0+1.4*warp;
        let fiber = sky_noise(vec2<f32>(grain_uv.x*3.0,ring))-0.5;
        let streak = sin(ring*2.4 + 2.0*warp)*focus;
        let oak = select(vec3<f32>(0.44,0.28,0.164),vec3<f32>(0.475,0.357,0.244),part==1u);
        let tone = 0.96 + 0.48*fiber + 0.072*streak + 0.20*stain + 0.14*grit;
        albedo = oak * tone;
        if part == 1u {
            let seam = abs(fract(x*3.0)-0.5);
            let shadow = smoothstep(0.0,0.32,edge)*smoothstep(0.03,0.19,abs(z));
            albedo *= (0.78+0.43*seed) * (0.69+0.31*shadow) * (1.0-0.76*smoothstep(0.30,0.48,seam));
            albedo += vec3<f32>(0.08,0.064,0.05)*worn;
        } else if part == 3u {
            albedo = vec3<f32>(0.664,0.422,0.252)*tone;
        } else if part == 12u {
            albedo *= 0.59+0.41*smoothstep(-1.57,-1.10,y);
        }
    } else if part == 4u || part == 8u {
        let steel = select(vec3<f32>(0.245,0.242,0.238),vec3<f32>(0.68,0.70,0.715),part==8u);
        albedo = steel*(0.91+0.16*up+0.11*stain+0.11*grit);
    } else if part == 5u || part == 7u {
        let speckle = sky_noise(plane*32.0)-0.5;
        let stone = select(vec3<f32>(0.644,0.639,0.615),vec3<f32>(0.762,0.755,0.718),part==7u);
        let runoff = sky_noise(face*vec2<f32>(17.,2.1))-0.5;
        albedo = stone * (0.98+0.09*stain+0.13*grit+0.085*speckle+0.09*runoff*(1.-up));
        if part == 7u {
            albedo *= 0.82+0.18*smoothstep(0.04,0.21,edge);
        }
    } else if part == 6u {
        let wheel = abs(fract(z*1.4)-0.5);
        let track = smoothstep(0.06,0.13,abs(wheel-0.26));
        let asphalt = vec3<f32>(0.235,0.243,0.260);
        let gravel = sky_noise(plane*47.0)-0.5;
        albedo = asphalt + vec3<f32>(0.11*grit+0.066*gravel+0.043*stain+0.086*worn+0.024*track);
    } else if part == 9u || part == 10u {
        let paint = select(vec3<f32>(0.83,0.82,0.76),vec3<f32>(0.86,0.647,0.17),part==10u);
        albedo = paint * (0.92+0.19*grit+0.13*stain);
    }
    // Contact darkening at the bearing, underside and waterline.
    let ambient = 0.66+0.34*smoothstep(-0.51,0.03,y);
    return albedo * ambient * in.uv.y * (0.82+0.18*up);
}


@fragment
fn fs_mesh(in: MeshVertexOut) -> @location(0) vec4<f32> {
    let bridge = in.material_id == 5u || in.material_id == 6u;
    let tex = textureSample(t_terrain, s_terrain, select(in.uv,bridge_uv(in),bridge));
    let footprint = length(fwidth(in.world_xz));
    if cam.water_params.y > 0.5 && in.world_y < cam.water_params.x - 0.01 { discard; }
    let part = u32(max(0.,round(in.uv.x)));
    let deck = part == 1u || part == 6u || part == 7u || part == 9u || part == 10u;
    if tex.a < 0.05 && (!bridge || deck) { discard; }
    let n_len = length(in.world_normal);
    let n = select(vec3<f32>(0.0, 1.0, 0.0), in.world_normal / n_len, n_len > 0.0001);
    var base_rgb = tex.rgb;
    if bridge {
        base_rgb = bridge_finish(in,n,srgb_encode(tex.rgb),footprint);
    } else if cam.fog_info.w > 0.5 {
        base_rgb = srgb_encode(tex.rgb);
    }
    var paint_coverage = 0.0;
    if in.house_rgb.w > 2.5 {
        let lum = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));
        let mag_excess = min(base_rgb.r, base_rgb.b) - base_rgb.g;
        let mag_mask = smoothstep(0.10, 0.24, mag_excess)
            * smoothstep(0.22, 0.38, max(base_rgb.r, base_rgb.b));
        let blue_excess = base_rgb.b - max(base_rgb.r, base_rgb.g);
        let blue_pure = 1.0 - smoothstep(0.66, 0.80, max(base_rgb.r, base_rgb.g) / max(base_rgb.b, 0.001));
        let blue_mask = smoothstep(0.14, 0.24, blue_excess)
            * smoothstep(0.26, 0.36, base_rgb.b)
            * blue_pure;
        let paint_mask = max(mag_mask, blue_mask);
        let painted = in.house_rgb.rgb * clamp(lum * 1.45 + 0.22, 0.30, 1.15);
        paint_coverage = paint_mask;
        base_rgb = mix(base_rgb, painted, paint_mask);
    } else if in.house_rgb.w > 0.5 {
        let gray = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));
        let peak = max(base_rgb.r, max(base_rgb.g, base_rgb.b));
        let paint = select(vec3<f32>(gray), in.house_rgb.rgb * (0.32 + 0.68 * peak), in.house_rgb.w > 1.5);
        paint_coverage = building_paint_mask(base_rgb);
        base_rgb = mix(base_rgb, paint, paint_coverage);
    }
    var styled: vec3<f32>;
    if in.house_rgb.w < -0.5 && in.house_rgb.w > -1.5 {
        let cloth_light = 0.81 + 0.19 * abs(dot(n, normalize(cam.sun_dir.xyz)));
        styled = base_rgb * in.tint_alpha.rgb * cloth_light;
    } else {
        styled = shade_surface_style(
            base_rgb * in.tint_alpha.rgb,
            n,
            mix(1.0, cam.params.z, 0.45),
            cam.params.w * 0.45,
            false,
        );
    }
    let field = field_at(in.world_xz);
    if field.w == 0.0 || field.y == 0.0 { discard; }
    let fog_vis = field.x * field.y;
    let bridge_kind = select(2u,4u,part == 4u || part == 8u);
    let kind = select(surface_kind(in.material_id,base_rgb,paint_coverage > 0.1,tex.a),bridge_kind,bridge);
    let pos = vec3<f32>(in.world_xz.x,in.world_y,in.world_xz.y);
    let mesh_shadow_pos = pos + n * 0.048;
    let mesh_sc = (sunlight.view_proj * vec4<f32>(mesh_shadow_pos, 1.0)).xyz;
    let mesh_occ = select(0.0, sample_sun_shadow(mesh_sc, in.clip_pos.xy, 0.00055, fog_vis), cam.fog_info.w < 0.5);
    if cam.mc_fx.w > 0.5 {
        // GLB textures are hardware-sRGB decoded to linear in gameplay (`fog_info.w < 0.5`),
        // while `in.house_rgb` team paint is sRGB; unify cleanly to sRGB domain before `out_scene_rgb`!
        let unpainted_srgb = select(srgb_encode(base_rgb), base_rgb, bridge || cam.fog_info.w > 0.5);
        let enc_mesh = mix(unpainted_srgb, base_rgb, paint_coverage);
        let base_c = enc_mesh * in.tint_alpha.rgb;
        let sp = select(0.14, 0.40, kind == 3u || kind == 4u);
        let sh = select(24.0, 58.0, kind == 3u || kind == 4u);
        let is_foliage_or_flag = in.house_rgb.w < -0.5;
        let is_player_mesh = !bridge && !is_foliage_or_flag && in.house_rgb.w >= 0.5;
        let mesh_emit = select(
            vec3<f32>(0.0),
            mc_night_emissive(enc_mesh, pos, n, kind, paint_coverage > 0.08, is_player_mesh),
            !bridge && !is_foliage_or_flag,
        );
        styled = mc_relight(base_c, pos, n, mesh_occ * 0.85, sp, sh, false, kind) + mesh_emit;
    } else {
        styled = material_response(styled,base_rgb*in.tint_alpha.rgb,n,kind);
        styled *= vec3<f32>(1.0) - vec3<f32>(0.28, 0.26, 0.22) * mesh_occ;
    }
    let mist_field_m = select(field, vec4<f32>(field.x, field.y, 1.0, field.w), cam.mc_fx.w > 0.5);
    let lit = mist_color(in.world_xz, mc_aerial_fog(pos, combat_light(pos,n,styled,kind,fog_vis)), mist_field_m);
    let edge_a_m = select(field.w, smoothstep(0.0, 0.10, field.w), cam.mc_fx.w > 0.5);
    return vec4<f32>(out_scene_rgb(lit), select(tex.a,1.0,bridge) * in.tint_alpha.a * edge_a_m);
}

// ============================================================================
// 3D VFX Pipeline: Volumetric Beams, Lightning Arcs, Fireballs, Shockwaves & Debris
// ============================================================================

struct FxVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv: vec2<f32>,
};

struct FxVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) world_xz: vec2<f32>,
    @location(4) world_y: f32,
};

@vertex
fn vs_fx(in: FxVertexIn) -> FxVertexOut {
    var out: FxVertexOut;
    out.clip_pos = cam.view_proj * vec4<f32>(in.pos, 1.0);
    out.world_normal = in.normal;
    out.world_xz = in.pos.xz;
    out.world_y = in.pos.y;
    out.color = in.color;
    out.uv = in.uv;
    return out;
}

fn fx_hash2(p: vec2<f32>) -> f32 {
    let h = dot(p, vec2<f32>(127.1, 311.7));
    return fract(sin(h) * 43758.5453);
}

fn fx_noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = fx_hash2(i);
    let b = fx_hash2(i + vec2<f32>(1.0, 0.0));
    let c = fx_hash2(i + vec2<f32>(0.0, 1.0));
    let d = fx_hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fx_fbm(p: vec2<f32>) -> f32 {
    var val = 0.0;
    var amp = 0.54;
    var q = p;
    for (var i = 0; i < 3; i = i + 1) {
        val = val + amp * fx_noise2(q);
        q = vec2<f32>(q.x * 1.62 - q.y * 1.18, q.x * 1.18 + q.y * 1.62) + vec2<f32>(11.3, 7.7);
        amp = amp * 0.5;
    }
    return val;
}

@fragment
fn fs_fx_additive(in: FxVertexOut) -> @location(0) vec4<f32> {
    if cam.water_params.y > 0.5 && in.world_y < cam.water_params.x - 0.02 {
        discard;
    }
    var alpha = in.color.a;
    var rgb = in.color.rgb;
    if in.uv.y >= -1.2 {
        // Transverse beam / ribbon / tapered kinetic streak: uv.x in [0, 1], uv.y in [-1, 1]
        let d = abs(in.uv.y);
        let is_tapered = in.world_normal.z > 0.5;
        let halo = exp(-select(2.6, 3.8, is_tapered) * d * d);
        let core = exp(-select(14.0, 18.0, is_tapered) * d * d);
        var along = 1.0;
        if is_tapered {
            // Smooth fade-in from tail (uv.x=0) to hot spearhead near tip (uv.x=0.88..1.0)
            let tail = pow(clamp(in.uv.x, 0.0, 1.0), 1.35);
            let head = 1.0 - smoothstep(0.84, 1.0, in.uv.x);
            along = tail * (0.25 + 0.75 * head);
        }
        rgb = mix(rgb, vec3<f32>(1.0, 0.99, 0.94), core * select(0.72, 0.88, is_tapered));
        alpha = alpha * halo * along;
    } else if in.uv.y >= -3.8 {
        // Soft spherical fireball / glow core: local coords (uv.x, uv.y + 2.5) in [-1, 1]
        let p = vec2<f32>(in.uv.x, in.uv.y + 2.5);
        let r = length(p);
        if r > 1.0 {
            discard;
        }
        let glow = pow(1.0 - r, 1.85);
        let hot = pow(max(0.0, 1.0 - r * 1.55), 2.6);
        rgb = mix(rgb, vec3<f32>(1.0, 0.98, 0.86), hot * 0.82);
        alpha = alpha * glow;
    } else if in.uv.y >= -6.2 {
        // Ground expanding shockwave ring: local coords (uv.x, uv.y + 5.0) in [-1, 1]
        let p = vec2<f32>(in.uv.x, in.uv.y + 5.0);
        let r = length(p);
        if r > 1.0 || r < 0.54 {
            discard;
        }
        let ring = 1.0 - smoothstep(0.015, 0.135, abs(r - 0.78));
        let ang_n = 0.82 + 0.18 * fx_noise2(p * 4.5 + vec2<f32>(in.world_normal.x * 7.0, 2.3));
        alpha = alpha * ring * ring * ang_n;
    } else if in.uv.y >= -8.8 {
        // Multi-spiked directional muzzle flash starburst or optical prism star flare
        // local coords (uv.x, uv.y + 7.5) in [-1, 1]; world_normal = (roll_rad, spikes, flare_kind)
        let raw_p = vec2<f32>(in.uv.x, in.uv.y + 7.5);
        let c = cos(in.world_normal.x);
        let s = sin(in.world_normal.x);
        let p = vec2<f32>(raw_p.x * c - raw_p.y * s, raw_p.x * s + raw_p.y * c);
        let r = length(p);
        if r > 1.0 {
            discard;
        }
        if in.world_normal.z > 0.5 {
            // Optical 4-point Prism / Chrono / Tesla star flare — crisp diffraction spikes, tight core
            let ax = exp(-abs(p.y) * 22.0) * pow(max(0.0, 1.0 - abs(p.x)), 1.6);
            let ay = exp(-abs(p.x) * 22.0) * pow(max(0.0, 1.0 - abs(p.y)), 1.6);
            let diag = exp(-abs(p.x + p.y) * 18.0) * exp(-abs(p.x - p.y) * 3.2) * 0.34;
            let core = exp(-r * r * 26.0);
            let halo = pow(max(0.0, 1.0 - r), 3.6) * 0.20;
            let inten = clamp(core * 0.95 + (ax + ay) * 0.50 + diag * 0.38 + halo, 0.0, 1.0);
            rgb = mix(rgb, vec3<f32>(1.0, 1.0, 1.0), clamp(core * 0.85 + (ax + ay) * 0.42, 0.0, 1.0));
            alpha = alpha * inten;
        } else {
            // Firearm / tank cannon starburst muzzle flash — sharp radial spikes, no bulky round blob
            let ang = atan2(p.y, p.x);
            let spikes = max(4.0, in.world_normal.y);
            let wave = 0.5 + 0.5 * cos(ang * spikes);
            let sub_wave = 0.5 + 0.5 * cos(ang * (spikes * 2.0) + 1.1);
            let reach = 0.22 + 0.52 * pow(wave, 3.0) + 0.10 * sub_wave;
            let petal = pow(max(0.0, 1.0 - r / max(0.18, reach)), 1.95);
            let core = exp(-r * r * 28.0);
            let inten = clamp(petal * 0.78 + core * 0.92, 0.0, 1.0);
            rgb = mix(rgb, vec3<f32>(1.0, 0.98, 0.86), clamp(core * 0.88, 0.0, 1.0));
            alpha = alpha * inten;
        }
    } else {
        // Screen-aligned HUD / cockpit / reticle quads (uv.y < -9.0): pure flat additive color.
    }
    alpha *= effect_visibility(in.world_xz);
    if alpha < 0.01 {
        discard;
    }
    // Punchy HDR emission for sharp directional muzzle starbursts, forward cannon jets & tracers
    // (no bulky round sphere; crisp spiky star & jet bloom cleanly!)
    var hdr_boost = 1.0;
    if cam.mc_fx.w > 0.5 && in.uv.y >= -8.8 {
        if in.uv.y >= -1.2 {
            hdr_boost = 2.15;
        } else if in.uv.y >= -3.8 {
            hdr_boost = 1.38;
        } else if in.uv.y >= -6.2 {
            hdr_boost = 1.50;
        } else {
            hdr_boost = 2.25;
        }
    }
    return vec4<f32>(out_scene_rgb(rgb * hdr_boost), alpha);
}

@group(1) @binding(0) var t_fx_scene_depth: texture_depth_2d;

fn fx_linear_dist(ndc_xy: vec2<f32>, raw_d: f32) -> f32 {
    let w = cam.inv_view_proj * vec4<f32>(ndc_xy, raw_d, 1.0);
    let wp = w.xyz / max(abs(w.w), 1e-5) * sign(w.w + 1e-7);
    return length(wp - cam.water_eye.xyz);
}

@fragment
fn fs_fx_soft_smoke(in: FxVertexOut) -> @location(0) vec4<f32> {
    if cam.water_params.y > 0.5 && in.world_y < cam.water_params.x - 0.02 {
        discard;
    }
    // Shoreline-clipped water-only concentric wave ripple annulus (world_normal.z > 5.5):
    // uv.x = angular phase around ring, uv.y = radial 0 (inner trailing wake) .. 1 (outer leading crest)
    if in.world_normal.z > 5.5 {
        let seed = in.world_normal.x;
        let age_t = clamp(in.world_normal.y, 0.0, 1.0);
        let u = in.uv.x;
        let v = clamp(in.uv.y, 0.0, 1.0);
        let n1 = fx_noise2(vec2<f32>(u * 6.5 + seed * 3.1, v * 3.2 - age_t * 2.0));
        let n2 = fx_noise2(vec2<f32>(u * 14.0 - seed * 5.7, v * 5.5 + age_t * 1.4));
        // Sharp bright leading wave crest near v = 0.78 + softer secondary foam wake behind it
        let crest = exp(-pow((v - 0.78) / 0.14, 2.0));
        let trail = exp(-pow((v - 0.40) / 0.22, 2.0)) * 0.42;
        let edge_fade = smoothstep(0.0, 0.14, v) * (1.0 - smoothstep(0.88, 1.0, v));
        let breakup = clamp(0.55 + 0.55 * n1 + 0.25 * (n2 - 0.5), 0.20, 1.25);
        let foam_a = in.color.a * clamp((crest + trail) * edge_fade * breakup, 0.0, 1.0);
        if foam_a < 0.015 {
            discard;
        }
        let lit_w = select(1.0, mix(0.28, 1.08, cam.mc_sky.y), cam.mc_fx.w > 0.5);
        let crest_rgb = mix(in.color.rgb * 0.82, vec3<f32>(0.96, 0.99, 1.0), clamp(crest * 0.78, 0.0, 1.0));
        return vec4<f32>(out_scene_rgb(crest_rgb * lit_w), foam_a);
    }
    // Ground contact shadows & tank tread marks use the depth-tested alpha pass, before smoke.
    if in.world_normal.z > 4.5 {
        let p = abs(in.uv);
        let corner = length(p*p);
        let d = select(dot(p,p),corner,in.world_normal.x > 0.5);
        let alpha = in.color.a * (1.0-smoothstep(0.13,1.06,d));
        return vec4<f32>(in.color.rgb,alpha);
    }
    // Procedural volumetric alpha-blended billboards (smoke, fire plumes, flak puffs, toxic mist, water splash).
    // in.uv in [-1, 1]^2; in.world_normal = (seed, age_t, style_id)
    let p = in.uv;
    let r = length(p);
    if r > 1.0 {
        discard;
    }
    let seed = in.world_normal.x;
    let age_t = clamp(in.world_normal.y, 0.0, 1.0);
    let style = in.world_normal.z;

    // Gentle per-puff organic swirl rotation
    let ang = seed * 6.28318 + age_t * select(0.55, -0.55, fract(seed * 13.7) > 0.5);
    let cs = cos(ang);
    let sn = sin(ang);
    let rp = vec2<f32>(p.x * cs - p.y * sn, p.x * sn + p.y * cs);

    let sun2 = normalize(vec2<f32>(cam.sun_dir.x * 0.7 + 0.35, 0.75));
    var rgb = in.color.rgb;
    var alpha = in.color.a;

    if style > 3.5 {
        // Style 4: Frothy water splash / torpedo wake spray
        let np = vec2<f32>(p.x * 3.2, p.y * 2.2 - age_t * 1.4) + vec2<f32>(seed * 19.0, seed * 7.0);
        let n = fx_fbm(np);
        let n2 = fx_noise2(np * 2.8);
        let mask = smoothstep(0.96, 0.18, r + (0.52 - n) * 0.65);
        let droplets = smoothstep(0.32, 0.78, n2);
        alpha = alpha * mask * (0.45 + 0.55 * droplets);
        rgb = mix(rgb * 0.82, vec3<f32>(0.96, 0.99, 1.0), clamp(0.35 + n * 0.55, 0.0, 1.0));
    } else if style > 2.5 {
        // Style 3: Toxic radiation / virus / chaos gas cloud
        let np = rp * 2.4 + vec2<f32>(seed * 23.1, -age_t * 0.85);
        let n = fx_fbm(np);
        let wisps = fx_fbm(np * 1.8 + vec2<f32>(n * 1.4, -n * 0.9));
        let mask = smoothstep(0.98, 0.12, r + (0.48 - n) * 0.62);
        alpha = alpha * mask * (0.55 + 0.45 * wisps);
        let core_glow = smoothstep(0.42, 0.82, wisps) * (1.0 - r * 0.65);
        rgb = mix(rgb * 0.62, min(rgb * 1.35 + vec3<f32>(0.18, 0.24, 0.12), vec3<f32>(1.0)), core_glow);
    } else if style > 1.5 {
        // Style 2: Dense gritty Flak AA airburst cloud with initial hot spark core
        let np = rp * 3.1 + vec2<f32>(seed * 17.3, seed * 11.9);
        let n = fx_fbm(np);
        let mask = smoothstep(0.95, 0.20, r + (0.46 - n) * 0.58);
        let lit = 0.68 + 0.32 * clamp(dot(p, sun2) * 0.7 + n * 0.5, 0.0, 1.0);
        let flash = max(0.0, 1.0 - age_t * 3.4) * exp(-r * r * 5.0) * (0.55 + 0.45 * n);
        rgb = mix(rgb * lit, vec3<f32>(1.0, 0.62, 0.18), clamp(flash * 1.35, 0.0, 1.0));
        alpha = alpha * mask;
    } else if style > 0.5 {
        // Style 1: Turbulent blackbody explosion fireball / burning flame plume (HDR incandescent core!)
        let np = vec2<f32>(p.x * 2.5, p.y * 2.2 - age_t * 1.8) + vec2<f32>(seed * 31.7, seed * 9.3);
        let n = fx_fbm(np);
        let shape = smoothstep(0.96, 0.14, r + (0.48 - n) * 0.60);
        let heat = clamp((1.0 - r * 0.92) * (0.65 + 0.55 * n) * (1.0 - age_t * 0.68), 0.0, 1.0);
        let soot = vec3<f32>(0.10, 0.09, 0.10);
        let crimson = vec3<f32>(0.84, 0.18, 0.03) * select(1.0, 1.35, cam.mc_fx.w > 0.5);
        let orange = mix(vec3<f32>(1.0, 0.50, 0.08), in.color.rgb, 0.45) * select(1.0, 1.75, cam.mc_fx.w > 0.5);
        let white_hot = vec3<f32>(1.0, 0.96, 0.78) * select(1.0, 2.55, cam.mc_fx.w > 0.5);
        var col = mix(soot, crimson, smoothstep(0.06, 0.30, heat));
        col = mix(col, orange, smoothstep(0.28, 0.62, heat));
        col = mix(col, white_hot, smoothstep(0.62, 0.92, heat));
        rgb = col;
        alpha = alpha * shape;
    } else {
        // Style 0: Sunlit 3D-shaded billowing volumetric dust / smoke / rocket contrail
        let np = rp * 2.35 + vec2<f32>(seed * 29.3, seed * 13.7 - age_t * 0.45);
        let n = fx_fbm(np);
        let mask = smoothstep(0.98, 0.16, r + (0.50 - n) * 0.62);
        let nz = sqrt(max(0.0, 1.0 - r * r));
        let hemi = normalize(vec3<f32>(p.x + (n - 0.5) * 0.55, p.y + (n - 0.5) * 0.55, nz));
        let sun_l = normalize(vec3<f32>(sun2.x, sun2.y, 0.65));
        let ndotl = clamp(dot(hemi, sun_l) * 0.5 + 0.5, 0.0, 1.0);
        if cam.mc_fx.w > 0.5 {
            // Directional warm sunlit top + cool shaded belly + subtle silver-gold rim scatter (Parallax Incursion smoke)
            let day = cam.mc_sky.y;
            let twi = cam.mc_sky.z;
            let sun_tint = cam.mc_light_col.rgb * mix(0.42, 1.24, day);
            let amb_tint = mix(vec3<f32>(0.10, 0.15, 0.28), vec3<f32>(0.40, 0.46, 0.58), day);
            let rim = smoothstep(0.45, 0.95, r) * (0.22 + 0.34 * twi) * smoothstep(0.10, 0.85, ndotl);
            var smoke_lit = rgb * mix(amb_tint, sun_tint, smoothstep(0.15, 0.92, ndotl)) + sun_tint * rim * 0.28;
            // Real-time combat-light scattering inside volumetric smoke clouds (Parallax Incursion 00:32 night bridge!):
            // Explosions, fires, Tesla arcs & plasma blasts illuminate billowing smoke from underneath!
            let s_pos = vec3<f32>(in.world_xz.x, in.world_y, in.world_xz.y);
            let l_count = min(cam.light_count.x, 32u);
            var dyn_scatter = vec3<f32>(0.0);
            for (var li = 0u; li < l_count; li = li + 1u) {
                let l = cam.lights[li];
                let rad = max(l.start_radius.w, 0.5);
                let l_mid = (l.start_radius.xyz + l.end_power.xyz) * 0.5;
                let d_l = length(s_pos - l_mid);
                if d_l < rad * 1.45 {
                    let att = pow(max(0.0, 1.0 - d_l / (rad * 1.45)), 1.75);
                    dyn_scatter += l.color.rgb * (l.end_power.w * att * 0.85);
                }
            }
            rgb = smoke_lit + dyn_scatter * (0.35 + 0.65 * (1.0 - r * 0.45));
        } else {
            let lit = mix(0.56, 1.12, ndotl);
            rgb = clamp(rgb * lit, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        alpha = alpha * mask;
    }

    // True GPU Depth-Buffer Soft Particles: smoothly fade smoke/fire/dust where billboards
    // intersect terrain, water, tank hulls, or buildings (ZERO hard paper-cut edges!).
    if cam.mc_fx.w > 0.5 && cam.water_params.y < 0.5 {
        let d_dims = textureDimensions(t_fx_scene_depth);
        if d_dims.x > 1u && d_dims.y > 1u {
            let px = clamp(vec2<i32>(in.clip_pos.xy), vec2<i32>(0), vec2<i32>(d_dims) - vec2<i32>(1));
            let scene_d = textureLoad(t_fx_scene_depth, px, 0);
            if scene_d < 0.99995 {
                let uv_s = in.clip_pos.xy / vec2<f32>(d_dims);
                let ndc_xy = vec2<f32>(uv_s.x * 2.0 - 1.0, (1.0 - uv_s.y) * 2.0 - 1.0);
                let scene_dist = fx_linear_dist(ndc_xy, scene_d);
                let frag_dist = fx_linear_dist(ndc_xy, in.clip_pos.z);
                let dz = scene_dist - frag_dist;
                alpha *= smoothstep(0.0, 0.62, dz);
            }
        }
    }

    alpha *= effect_visibility(in.world_xz);
    if alpha < 0.015 {
        discard;
    }
    return vec4<f32>(out_scene_rgb(rgb), alpha);
}

@fragment
fn fs_fx_solid(in: FxVertexOut) -> @location(0) vec4<f32> {
    let n_len = length(in.world_normal);
    let n = select(vec3<f32>(0.0, 1.0, 0.0), in.world_normal / n_len, n_len > 0.0001);
    let ndotl = max(dot(n, normalize(cam.sun_dir.xyz)), 0.0);
    let shade = select(cam.params.z + cam.params.w * ndotl,
        0.84 + 0.16 * abs(dot(n, normalize(cam.sun_dir.xyz))), in.uv.y < -10.5);
    let lit = clamp(in.color.rgb * shade, vec3<f32>(0.0), vec3<f32>(1.0));
    let field = field_at(in.world_xz);
    if field.w == 0.0 || field.y == 0.0 { discard; }
    return vec4<f32>(srgb_decode(mist_color(in.world_xz, lit, field)), in.color.a * field.w);
}


// Depth-only terrain shadow caster so elevated 3D cliffs & ridges cast real 2048px sun shadows!
@vertex
fn vs_shadow_terrain(in: TerrainVertexIn) -> @builtin(position) vec4<f32> {
    return cam.view_proj * vec4<f32>(in.pos, 1.0);
}

// Alpha-tested casters use the same transforms as the main view.
@fragment
fn fs_shadow_voxel(in: VoxelVertexOut) {
    if in.tint_alpha.a < 0.55 || effect_visibility(in.world_pos.xz) < 0.5 { discard; }
    let slice = in.slice_params;
    if abs(slice.w - 2.0) < 0.25 && in.world_pos.y < slice.y { discard; }
    if abs(slice.w) > 0.5 && abs(slice.w) < 1.5
        && in.world_pos.y > mix(slice.y, slice.z, clamp(slice.x,0.0,1.0)) { discard; }
}

@fragment
fn fs_shadow_mesh(in: MeshVertexOut) {
    let bridge = in.material_id == 5u || in.material_id == 6u;
    let alpha = textureSample(t_terrain, s_terrain, select(in.uv,bridge_uv(in),bridge)).a;
    let part = u32(max(0.,round(in.uv.x)));
    let deck = part == 1u || part == 6u || part == 7u || part == 9u || part == 10u;
    if effect_visibility(in.world_xz) < 0.5 || ((!bridge || deck) && alpha * in.tint_alpha.a < 0.55) { discard; }
}
