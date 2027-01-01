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
    mc_pack_sky: vec4<f32>,     // rgb = extracted day sky zenith tint, w = mie_strength
    mc_pack_horizon: vec4<f32>, // rgb = extracted day horizon tint, w = sun_size
    mc_pack_dusk: vec4<f32>,    // rgb = extracted dusk/sunset tint, w = sky_horizon_sharpness
    mc_pack_night: vec4<f32>,   // rgb = extracted night sky zenith tint, w = sun_squareness
    mc_pack_water: vec4<f32>,   // rgb = extracted water tint/absorption, w = water_clarity
    mc_pack_water2: vec4<f32>,  // x = water_foam, y = water_sharpness, z = water_stylize, w = star_density
    mc_pack_cloud: vec4<f32>,   // x = cloud_blockiness, y = cloud_cirrus, z = cloud_thickness, w = cloud_detail
    mc_pack_star: vec4<f32>,    // x = star_size, y = star_color_var, z = nebula_hue, w = aurora_hue
    mc_pack_ambient: vec4<f32>, // rgb = extracted ambient/shadow fill tint, w = reserved
};

@group(0) @binding(0) var<uniform> cam: Camera3DUniform;
@group(0) @binding(1) var t_fog_map: texture_2d<f32>;
@group(0) @binding(2) var s_fog_map: sampler;
@group(0) @binding(3) var t_border_biome: texture_2d<f32>;
@group(0) @binding(4) var t_pack_cloud: texture_2d<f32>;
@group(0) @binding(5) var t_pack_water: texture_2d<f32>;
@group(0) @binding(6) var t_pack_galaxy: texture_2d<f32>;
@group(0) @binding(7) var s_pack_tex: sampler;

fn mc_pack_tex_flags() -> u32 {
    return u32(round(max(cam.mc_pack_ambient.w, 0.0))) & 15u;
}

// Quality tier unpacked from bits 4..6 of `mc_pack_ambient.w`:
// 0 = Low, 1 = Medium, 2 = High (default when unset), 3 = Ultra.
fn mc_quality_tier() -> u32 {
    let raw = (u32(round(max(cam.mc_pack_ambient.w, 0.0))) >> 4u) & 7u;
    if raw == 0u {
        return 2u;
    }
    return min(raw - 1u, 3u);
}

fn mc_pack_cloud_is_raw_noise() -> bool {
    return (u32(round(max(cam.mc_pack_ambient.w, 0.0))) & 128u) != 0u;
}

fn mc_pack_water_is_raw_noise() -> bool {
    return (u32(round(max(cam.mc_pack_ambient.w, 0.0))) & 256u) != 0u;
}

fn mc_pack_cloud_cycles() -> f32 {
    let raw = (u32(round(max(cam.mc_pack_ambient.w, 0.0))) >> 9u) & 127u;
    if raw == 0u {
        return select(8.0, 28.0, mc_pack_cloud_is_raw_noise());
    }
    return f32(raw);
}

fn mc_use_classic_water() -> bool {
    return (u32(round(max(cam.mc_pack_ambient.w, 0.0))) & 65536u) != 0u;
}

// Universal user lighting overrides packed into unused `.w` slots (work in BOTH MC & SDR modes).
fn user_shadow_strength() -> f32 {
    return select(0.72, clamp(cam.camera_right.w, 0.25, 0.95), cam.camera_right.w > 0.05);
}

fn user_ambient_fill() -> f32 {
    return select(1.0, clamp(cam.camera_up.w, 0.40, 2.00), cam.camera_up.w > 0.05);
}

fn user_sun_intensity() -> f32 {
    return select(1.0, clamp(cam.sun_dir.w, 0.40, 2.00), cam.sun_dir.w > 0.05);
}

fn user_fow_lift() -> f32 {
    return select(0.26, clamp(cam.water_eye.w, 0.15, 0.45), cam.water_eye.w > 0.05 && cam.water_eye.w < 0.80);
}

// Continuous frequency-normalized, mipmapped sampling of the active shaderpack's REAL cloud PNG
// (`clouds.png`, `clouds_natural_512_R_8bit.png`, `cloud-water.png`, or `noisetex.png`).
// Continuously scales UV frequency by `0.38 / cycles_per_tile` and samples hardware trilinear
// mipmaps (`mip_lod`) so ALL 7 shaderpacks produce broad, cohesive, ripple-free cloud decks
// while preserving each pack's authentic PNG cloud shapes!
fn mc_pack_cloud_sample_lod(uv: vec2<f32>, mip_lod: f32) -> f32 {
    let flags = mc_pack_tex_flags();
    let suv = uv * vec2<f32>(0.76, 1.24);
    if (flags & 1u) != 0u {
        let cyc = mc_pack_cloud_cycles();
        let f0 = clamp(0.42 / max(cyc, 3.8), 0.012, 0.078);
        let l0 = clamp(mip_lod, 0.0, 3.2);
        let l1 = clamp(mip_lod + 0.5, 0.0, 3.6);
        let l2 = clamp(mip_lod + 1.0, 0.0, 4.0);
        // Channel R is mean/variance-normalized at upload time for every pack's authentic cloud PNG!
        let v0 = textureSampleLevel(t_pack_cloud, s_pack_tex, suv * f0 + vec2<f32>(0.11, 0.23), l0).r;
        let v1 = textureSampleLevel(t_pack_cloud, s_pack_tex, suv * (f0 * 2.15) - vec2<f32>(0.29, 0.17), l1).r;
        let v2 = textureSampleLevel(t_pack_cloud, s_pack_tex, suv * (f0 * 4.10) + vec2<f32>(0.41, -0.33), l2).r;
        let raw = v0 * 0.64 + v1 * 0.27 + v2 * 0.09;
        return smoothstep(0.24, 0.76, raw);
    }
    return sky_noise(suv * 0.52) * 0.60
        + sky_noise(suv * 1.12 + vec2<f32>(3.1, -1.7)) * 0.28
        + sky_noise(suv * 2.28 + vec2<f32>(-4.7, 5.3)) * 0.12;
}

fn mc_pack_cloud_sample(uv: vec2<f32>) -> f32 {
    return mc_pack_cloud_sample_lod(uv, 0.5);
}

// Fast 2-tap broad mipmapped cloud lookup for sun self-occlusion, cirrus & reflections
fn mc_pack_cloud_fast_lod(uv: vec2<f32>, mip_lod: f32) -> f32 {
    let flags = mc_pack_tex_flags();
    let suv = uv * vec2<f32>(0.76, 1.24);
    if (flags & 1u) != 0u {
        let cyc = mc_pack_cloud_cycles();
        let f0 = clamp(0.42 / max(cyc, 3.8), 0.012, 0.078);
        let l0 = clamp(mip_lod, 0.0, 3.2);
        let l1 = clamp(mip_lod + 0.6, 0.0, 3.8);
        let v0 = textureSampleLevel(t_pack_cloud, s_pack_tex, suv * f0 + vec2<f32>(0.11, 0.23), l0).r;
        let v1 = textureSampleLevel(t_pack_cloud, s_pack_tex, suv * (f0 * 2.25) - vec2<f32>(0.29, 0.17), l1).r;
        return smoothstep(0.22, 0.78, v0 * 0.70 + v1 * 0.30);
    }
    return sky_noise(suv * 0.52) * 0.66 + sky_noise(suv * 1.15 + vec2<f32>(3.1, -1.7)) * 0.34;
}

fn mc_pack_cloud_fast(uv: vec2<f32>) -> f32 {
    return mc_pack_cloud_fast_lod(uv, 0.8);
}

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

fn sky_fbm2(p: vec2<f32>) -> f32 {
    let q = vec2<f32>(0.8 * p.x - 0.6 * p.y, 0.6 * p.x + 0.8 * p.y) * 2.03 + vec2<f32>(17.3, 9.7);
    return 0.64 * sky_noise(p) + 0.36 * sky_noise(q);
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
    var col = select(
        sky_radiance(ray),
        mc_sky_radiance_px(ray, 12, in.clip_pos.xy),
        cam.mc_fx.w > 0.5,
    );

    // Seamless Adaptive Infinite Horizon (Option A):
    // Water edges extend seamlessly into infinite ocean (exact shared mc_water_surface_core),
    // while Urban/Temperate/Desert/Snow inland edges extend seamlessly into matching endless landscape!
    if ray.y < -0.002 && cam.fog_info.w < 0.5 {
        let plane_y = cam.water_params.x;
        let eye_y = cam.water_eye.y;
        let dist_plane = (plane_y - eye_y) / ray.y;
        if dist_plane > 0.0 && dist_plane < 1800.0 {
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
            var surface_col = mix(land_col, ocean_col, water_w);
            surface_col = high_altitude_clouds(far_pos, surface_col);
            let h_scale = max(1.0, eye_y / 50.0);
            let far_horizon = select(
                smoothstep(70.0 * h_scale, 290.0 * h_scale, dist_plane),
                smoothstep(130.0 * h_scale, 420.0 * h_scale, dist_plane),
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
    let star_dens = clamp(cam.mc_pack_water2.w, 0.25, 2.0);
    let star_sz = clamp(cam.mc_pack_star.x, 0.50, 1.80);
    let star_cvar = clamp(cam.mc_pack_star.y, 0.0, 1.0);
    let neb_hue = clamp(cam.mc_pack_star.z, 0.0, 1.0);
    var out_col = vec3<f32>(0.0);

    // Real Shaderpack Galaxy / Milky Way PNG ONLY (`Solas` milkyWay.png when MILKY_WAY is active,
    // or `Photon` galaxy.png when user turns GALAXY on).
    // Uses Solas's exact stereographic sky-dome projection + alpha mask `pow(a, 5.0)` so there is
    // ZERO polar pinch cone and ZERO jagged cutout edge!
    let mw_str = cam.mc_wonders.y;
    let has_galaxy_tex = (mc_pack_tex_flags() & 8u) != 0u;
    if has_galaxy_tex && mw_str > 0.01 {
        var p_coord = ray.zx / (abs(ray.y) + 1.0);
        p_coord += vec2<f32>(time_secs * 0.0001, time_secs * 0.0001);
        p_coord = p_coord * 0.75;
        p_coord.x = p_coord.x * 2.0 - 0.2;
        p_coord.y = p_coord.y - 0.7;
        let g_uv = p_coord * 0.5 + vec2<f32>(0.6, 0.6);
        let gal = textureSampleLevel(t_pack_galaxy, s_pack_tex, g_uv, 0.0);
        // Smooth edge mask from PNG alpha channel (when alpha < 0.999, e.g. Solas milkyWay.png uses pow(a, 6))
        // and luminance rolloff so dark background never creates a hard pixelated boundary.
        let alpha_w = select(1.0, pow(clamp(gal.a, 0.0, 1.0), 5.0), gal.a < 0.995);
        let lum = length(gal.rgb);
        let soft_lum = smoothstep(0.06, 0.42, lum);
        let gal_col = gal.rgb * alpha_w * soft_lum * (0.45 + 0.85 * lum);
        out_col += gal_col * (0.92 * mw_str);
    }

    // Primary stars driven by pack-extracted density, point size, and spectral color variation
    let grid1 = mix(195.0, 125.0, clamp((star_sz - 0.5) / 1.3, 0.0, 1.0));
    let p1 = ray * grid1;
    let id1 = floor(p1);
    let f1 = fract(p1) - 0.5;
    let r1 = mc_hash31(id1);
    let thresh1 = clamp(0.985 - 0.028 * star_dens, 0.915, 0.985);
    if r1 > thresh1 {
        let off = (vec3<f32>(fract(r1 * 19.3), fract(r1 * 37.7), fract(r1 * 71.1)) - 0.5) * 0.48;
        let d_vec = abs(f1 - off);
        // Square-ish crisp stars when pack uses vanilla sun/stars (`sun_squareness`), else pinpoint round stars
        let d_round = length(d_vec);
        let d_sq = max(max(d_vec.x, d_vec.y), d_vec.z);
        let d = mix(d_round, d_sq * 1.15, cam.mc_pack_night.w * 0.75);
        let tw = 0.65 + 0.35 * sin(time_secs * (1.8 + fract(r1 * 11.3) * 2.8) + r1 * 41.0);
        let rad = 0.18 + 0.11 * star_sz;
        let star_mask = smoothstep(rad, rad * 0.14, d);
        let temp = fract(r1 * 13.9);
        let spec_col = mix(
            mix(vec3<f32>(0.56, 0.78, 1.0), vec3<f32>(1.0, 0.96, 0.88), smoothstep(0.15, 0.55, temp)),
            vec3<f32>(1.0, 0.74, 0.44),
            smoothstep(0.55, 0.92, temp),
        );
        let s_col = mix(vec3<f32>(0.90, 0.94, 1.0), spec_col, star_cvar);
        let mag = 0.90 + 1.75 * smoothstep(thresh1, 0.998, r1);
        out_col += s_col * star_mask * tw * mag;
    }

    // Secondary fine dense background starfield (scales strongly with pack star_density)
    if star_dens > 0.65 {
        let p2 = ray * 310.0;
        let id2 = floor(p2);
        let f2 = fract(p2) - 0.5;
        let r2 = mc_hash31(id2 + vec3<f32>(19.1, 7.3, 3.7));
        let thresh2 = clamp(0.988 - 0.032 * star_dens, 0.910, 0.985);
        if r2 > thresh2 {
            let d2 = length(f2);
            let temp2 = fract(r2 * 23.7);
            let c2 = mix(vec3<f32>(0.82, 0.88, 1.0), mix(vec3<f32>(0.65, 0.84, 1.0), vec3<f32>(1.0, 0.86, 0.68), temp2), star_cvar * 0.75);
            out_col += c2 * smoothstep(0.24 * star_sz, 0.03, d2) * (0.48 + 0.30 * clamp(star_dens - 0.6, 0.0, 1.2));
        }
    }

    return out_col * horizon_fade * night_vis * max(cam.mc_atmos.z, 0.0);
}

fn mc_aurora(ray: vec3<f32>, night_vis: f32, rain_dim: f32, time_secs: f32) -> vec3<f32> {
    let str = cam.mc_wonders.x;
    let vis = night_vis * str * max(1.0 - rain_dim * 1.45, 0.0);
    if vis <= 0.01 || ray.y <= 0.03 {
        return vec3<f32>(0.0);
    }
    let a_hue = clamp(cam.mc_pack_star.w, 0.0, 1.0);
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
        // Pack-authentic aurora tint driven by extracted AURORA_LR/LG/LB hue
        let low_col = mix(vec3<f32>(0.10, 0.96, 0.54), vec3<f32>(0.22, 0.68, 1.0), smoothstep(0.3, 0.8, a_hue));
        let mid_col = mix(vec3<f32>(0.14, 0.72, 1.0), vec3<f32>(0.54, 0.34, 0.98), smoothstep(0.2, 0.85, a_hue));
        let high_col = mix(vec3<f32>(0.62, 0.24, 0.94), vec3<f32>(0.96, 0.32, 0.66), smoothstep(0.4, 0.95, a_hue));
        let a_col = mix(mix(low_col, mid_col, grad), high_col, smoothstep(0.46, 0.84, h));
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
    if cloud_steps <= 0 {
        return mc_sky_atmosphere(ray, false);
    }
    return mc_sky_radiance_fast(ray);
}

// Fast loop-free sky + planar cloud deck for water reflections & distant horizon fade.
// Keeps the exact same atmospheric colors, sun/moon, stars, overcast rain/storm/snow deck,
// and lightning flash while keeping `fs_terrain` / `fs_outer_terrain` completely free of the
// 16-step DDA and 24-step volumetric cloud loops (which otherwise hang FXC & old GLSL compilers).
fn mc_sky_radiance_fast(ray: vec3<f32>) -> vec3<f32> {
    let elev = clamp(ray.y, -1.0, 1.0);
    let height = max(elev, 0.0);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let lunar = cam.sky_params.w == 4.0;
    let t_secs = cam.sky_params.x;
    let is_snow_biome = cam.sky_params.w == 1.0;
    let is_precip = cam.mc_env.w > 0.5 && !lunar;
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5;
    let w_int = clamp(cam.mc_fx.x, 0.0, 1.0);
    let w_curve = smoothstep(0.0, 0.25, w_int) * (0.76 + 0.24 * w_int);
    let rain_dim_base = select(select(0.84, 0.74, is_snow_biome || cam.mc_env.w >= 2.5), 0.98, is_storm);
    let rain_dim = select(0.0, clamp(rain_dim_base * w_curve, 0.0, 1.0), is_precip);
    let flash = cam.mc_fx.z;
    let overcast_w = select(0.0, clamp(w_curve * select(0.94, 1.0, is_storm), 0.0, 1.0), is_precip);

    var sky = mc_sky_atmosphere(ray, true);
    if elev > 0.004 && !lunar && (cam.mc_env.x > 0.01 || overcast_w > 0.05) {
        let cloud_spd = max(cam.mc_atmos.y, 0.0);
        let cloud_h = clamp(cam.mc_atmos.x, 0.15, 2.0);
        let wind = vec2<f32>(0.022, 0.009) * t_secs * cloud_spd * (1.0 + cam.mc_fx.x * select(0.0, 0.95, cam.mc_env.w > 0.5));
        let denom = height + 0.16 + 0.08 * height * height;
        let t_bot = (1.00 * cloud_h) / denom;
        let base_mip = clamp(log2(max(t_bot * 0.30, 1.0)), 0.0, 2.4);
        let deck_uv = ray.xz * (t_bot * 0.62) + wind * 0.85 + vec2<f32>(1.4, -2.8);
        let d1 = mc_pack_cloud_fast_lod(deck_uv, base_mip);
        let d2 = mc_pack_cloud_fast_lod(deck_uv * 2.15 - wind * 1.15, base_mip + 0.8);
        let billow = clamp(d1 * 0.64 + d2 * 0.36, 0.0, 1.0);

        let night_lift = max(cam.mc_atmos.w, 0.35);
        let dusk_hor = clamp(cam.mc_pack_dusk.rgb, vec3<f32>(0.25, 0.15, 0.08), vec3<f32>(1.25, 1.05, 0.95));
        let night_zen = clamp(cam.mc_pack_night.rgb * night_lift, vec3<f32>(0.012, 0.020, 0.045), vec3<f32>(0.22, 0.28, 0.42));
        let night_hor = clamp((cam.mc_pack_night.rgb * 2.35 + vec3<f32>(0.018, 0.028, 0.055)) * night_lift, vec3<f32>(0.03, 0.05, 0.10), vec3<f32>(0.36, 0.44, 0.62));
        let top_day = mix(vec3<f32>(1.00, 0.99, 0.96), cam.mc_light_col.rgb * 1.04, 0.45);
        let bot_day = mix(vec3<f32>(0.42, 0.54, 0.72), cam.mc_pack_ambient.rgb * 0.85, 0.60);
        let top_dusk = mix(vec3<f32>(1.00, 0.70, 0.40), dusk_hor * 1.08, 0.65);
        let bot_dusk = mix(vec3<f32>(0.28, 0.22, 0.36), dusk_hor * 0.45, 0.55);
        var c_top = mix(mix(night_hor * 1.65, top_day, daylight), top_dusk, twilight * 0.88);
        var c_bot = mix(mix(night_zen * 1.15, bot_day, daylight), bot_dusk, twilight * 0.86);
        let storm_top_day = select(
            select(vec3<f32>(0.36, 0.40, 0.46), vec3<f32>(0.54, 0.58, 0.64), is_snow_biome),
            vec3<f32>(0.18, 0.21, 0.27),
            is_storm,
        );
        let storm_bot_day = select(
            select(vec3<f32>(0.16, 0.19, 0.24), vec3<f32>(0.28, 0.32, 0.38), is_snow_biome),
            vec3<f32>(0.075, 0.095, 0.135),
            is_storm,
        );
        let storm_top = mix(select(vec3<f32>(0.08, 0.11, 0.17), vec3<f32>(0.05, 0.07, 0.12), is_storm), storm_top_day, daylight);
        let storm_bot = mix(select(vec3<f32>(0.035, 0.05, 0.085), vec3<f32>(0.022, 0.032, 0.058), is_storm), storm_bot_day, daylight);
        let cloud_overcast_mix = clamp(rain_dim * 1.15, 0.0, 0.98);
        c_top = mix(c_top, storm_top, cloud_overcast_mix);
        c_bot = mix(c_bot, storm_bot, cloud_overcast_mix);

        let night_vis = clamp(1.0 - daylight * 1.05 - twilight * 0.35, 0.0, 1.0);
        let coverage = clamp(0.26 + cam.mc_env.x * 0.40 + overcast_w * 0.55 - select(0.16 * night_vis, 0.0, overcast_w > 0.05), 0.10, 0.98);
        let thresh = mix(0.74 - coverage * 0.44, 0.06, overcast_w);
        let clear_a = smoothstep(thresh, thresh + 0.28, billow) * 0.85;
        let deck_a = clamp(overcast_w * (0.94 + 0.06 * billow), 0.0, 1.0);
        let c_alpha = max(clear_a, deck_a) * smoothstep(0.008, select(0.18, 0.06, overcast_w > 0.25), height);
        let c_col = mix(c_bot * 0.90, c_top * 0.98, smoothstep(0.18, 0.84, billow))
            + vec3<f32>(0.55, 0.72, 1.0) * flash * (0.28 + 0.44 * billow) * overcast_w;
        sky = mix(sky, c_col, clamp(c_alpha, 0.0, 0.96));
    }
    if flash > 0.01 {
        sky += vec3<f32>(0.38, 0.52, 0.78) * flash * 0.16;
    }
    sky *= 1.0 - 0.38 * smoothstep(0.0, 0.48, -elev);
    return clamp(sky, vec3<f32>(0.0), vec3<f32>(1.6));
}

// Loop-free analytical atmosphere (gradient, twilight, overcast darkening, sun disc, optional stars/moon).
fn mc_sky_atmosphere(ray: vec3<f32>, include_stars: bool) -> vec3<f32> {
    let elev = clamp(ray.y, -1.0, 1.0);
    let height = max(elev, 0.0);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let lunar = cam.sky_params.w == 4.0;
    let t_secs = cam.sky_params.x;

    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let moon_dir = -true_sun;
    let sun_dot = max(dot(ray, true_sun), 0.0);

    let is_snow_biome = cam.sky_params.w == 1.0;
    let is_precip = cam.mc_env.w > 0.5 && !lunar;
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5;
    let w_int = clamp(cam.mc_fx.x, 0.0, 1.0);
    let w_curve = smoothstep(0.0, 0.25, w_int) * (0.76 + 0.24 * w_int);
    let rain_dim_base = select(select(0.84, 0.74, is_snow_biome || cam.mc_env.w >= 2.5), 0.98, is_storm);
    let rain_dim = select(0.0, clamp(rain_dim_base * w_curve, 0.0, 1.0), is_precip);
    let flash = cam.mc_fx.z;
    let night_vis = clamp(1.0 - daylight * 1.05 - twilight * 0.35, 0.0, 1.0);

    // 100% pack-driven atmospheric sky & scattering from real GLSL-extracted uniforms +
    // RA2 Theater -> Minecraft Biome atmospheric analogy (Plains / Snowy Taiga / Desert / Cool Taiga)!
    let night_lift = max(cam.mc_atmos.w, 0.35);
    let is_desert_biome = cam.sky_params.w == 2.0;
    let is_urban_biome = cam.sky_params.w == 3.0;
    let biome_sky_mul = select(
        select(
            select(vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(0.92, 0.96, 1.06), is_urban_biome),
            vec3<f32>(1.08, 1.00, 0.86),
            is_desert_biome,
        ),
        vec3<f32>(0.90, 0.98, 1.12),
        is_snow_biome,
    );
    let biome_hor_mul = select(
        select(
            select(vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(0.95, 0.96, 0.99), is_urban_biome),
            vec3<f32>(1.14, 0.98, 0.78),
            is_desert_biome,
        ),
        vec3<f32>(0.94, 1.00, 1.08),
        is_snow_biome,
    );
    let day_zen = clamp(cam.mc_pack_sky.rgb * vec3<f32>(0.42, 0.68, 0.92) * biome_sky_mul, vec3<f32>(0.02, 0.08, 0.20), vec3<f32>(0.92, 0.98, 1.18));
    let day_hor = clamp(cam.mc_pack_horizon.rgb * biome_hor_mul, vec3<f32>(0.18, 0.25, 0.35), vec3<f32>(1.25, 1.25, 1.25));
    let dusk_hor = clamp(cam.mc_pack_dusk.rgb, vec3<f32>(0.25, 0.15, 0.08), vec3<f32>(1.25, 1.05, 0.95));
    let dusk_zen = clamp(day_zen * vec3<f32>(0.45, 0.38, 0.62) + dusk_hor * 0.08, vec3<f32>(0.04, 0.05, 0.14), vec3<f32>(0.40, 0.38, 0.65));
    let dusk_anti = clamp(mix(day_zen * 0.65, dusk_hor * 0.55, 0.45), vec3<f32>(0.10, 0.12, 0.24), vec3<f32>(0.70, 0.60, 0.78));
    let night_zen = clamp(cam.mc_pack_night.rgb * night_lift, vec3<f32>(0.012, 0.020, 0.045), vec3<f32>(0.22, 0.28, 0.42));
    let night_hor = clamp((cam.mc_pack_night.rgb * 2.35 + vec3<f32>(0.018, 0.028, 0.055)) * night_lift, vec3<f32>(0.03, 0.05, 0.10), vec3<f32>(0.36, 0.44, 0.62));

    let horiz_sharp = clamp(cam.mc_pack_dusk.w, 0.55, 2.2);
    let rayleigh_pow = clamp(0.58 / horiz_sharp, 0.28, 0.95);
    let mie_str = clamp(cam.mc_pack_sky.w, 0.20, 2.2);
    let mie_exp = mix(9.5, 3.0, clamp((mie_str - 0.3) / 1.5, 0.0, 1.0));
    let mie_gain = 0.14 + mie_str * 0.22;

    let day_sky = mix(day_hor, day_zen, pow(height, rayleigh_pow));
    let sun_az_factor = pow(max(dot(normalize(vec3<f32>(ray.x, 0.0, ray.z) + vec3<f32>(0.0001, 0.0, 0.0)), normalize(vec3<f32>(true_sun.x, 0.0, true_sun.z) + vec3<f32>(0.0001, 0.0, 0.0))), 0.0), 2.2);
    let dusk_band = mix(dusk_anti, dusk_hor, sun_az_factor);
    let dusk_sky = mix(dusk_band, dusk_zen, pow(height, 0.48));
    let night_sky = mix(night_hor, night_zen, pow(height, 0.58));

    // Clean dark End / Lunar sky (no fabricated rings, no rotating swirls)
    let end_zen = vec3<f32>(0.012, 0.012, 0.022);
    let end_hor = vec3<f32>(0.032, 0.026, 0.048);
    let end_sky_base = mix(end_hor, end_zen, pow(height, 0.56));
    var sky = select(mix(night_sky, day_sky, daylight), end_sky_base, lunar);
    if !lunar {
        sky = mix(sky, dusk_sky, twilight * 0.86 * (1.0 - rain_dim * 0.78));
        // Upper-atmosphere scattering band driven by pack zenith-horizon chromatic contrast
        let clear_atm = max(1.0 - rain_dim * 1.45, 0.0);
        let ozone_band = exp(-pow((height - 0.22) * 4.5, 2.0)) * (1.0 - sun_az_factor * 0.55);
        let ozone_tint = max(day_zen - day_hor * 0.45, vec3<f32>(0.0)) * vec3<f32>(0.40, 0.28, 0.72);
        sky += ozone_tint * ozone_band * (0.20 + 0.65 * twilight) * clear_atm;
        // Pack-driven Mie forward scattering lobe around sun (completely blocked by overcast rain/storm clouds)
        let mie = pow(sun_dot, mie_exp) * (mie_gain + twilight * 0.55) * clear_atm;
        let mie_col = mix(vec3<f32>(1.0, 0.92, 0.76), dusk_hor, twilight * 0.85);
        sky += mie_col * mie * clamp(daylight + twilight, 0.0, 1.0);
        // True overcast grey sky darkening (distinct Rain misty grey vs dark Storm charcoal-slate vs Snow overcast)
        let overcast_day = select(
            select(vec3<f32>(0.29, 0.33, 0.39), vec3<f32>(0.46, 0.50, 0.56), is_snow_biome),
            vec3<f32>(0.14, 0.17, 0.23),
            is_storm,
        );
        let overcast_night = select(vec3<f32>(0.06, 0.08, 0.13), vec3<f32>(0.035, 0.048, 0.085), is_storm);
        let storm_base = mix(overcast_night, overcast_day, daylight);
        let sky_overcast_mix = clamp(rain_dim * 1.18, 0.0, 0.98);
        sky = mix(sky, storm_base * (0.74 + 0.26 * (1.0 - height)), sky_overcast_mix);
    }

    // Sun disc & corona strictly driven by extracted `sun_squareness` (0=round, 1=vanilla square) & `sun_size`
    if !lunar && cam.mc_sun_pos.w > -0.10 {
        let sun_vis = smoothstep(-0.08, 0.04, cam.mc_sun_pos.w) * max(1.0 - rain_dim * 1.50, 0.0);
        let sun_tint = mix(dusk_hor, cam.mc_light_col.rgb, daylight);
        let sun_sz = clamp(cam.mc_pack_horizon.w, 0.50, 2.0);
        let sun_sq = clamp(cam.mc_pack_night.w, 0.0, 1.0);

        let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(true_sun.y) > 0.95);
        let s_r = normalize(cross(up_ref, true_sun));
        let s_u = cross(true_sun, s_r);
        let s_ang = acos(clamp(sun_dot, -1.0, 1.0));
        let sq_ang = max(abs(dot(ray, s_r)), abs(dot(ray, s_u)));
        let eff_ang = mix(s_ang, sq_ang, sun_sq);
        let disc_r = 0.024 * sun_sz;
        let disc = select(0.0, 1.0 - smoothstep(disc_r * 0.82, disc_r * 1.18, eff_ang), sun_dot > 0.4) * 2.4;
        let halo = (0.14 * mie_str * pow(sun_dot, mix(16.0, 7.0, clamp(sun_sz * 0.5, 0.0, 1.0)))
                  + 0.38 * pow(sun_dot, mix(115.0, 46.0, clamp(sun_sz * 0.5, 0.0, 1.0)))) * sun_vis;
        sky += sun_tint * (halo + disc * sun_vis);
    }

    // Strictly authentic night sky: real stars + real galaxy PNG (ONLY if pack ships one) + moon.
    // ZERO hand-fabricated aurora curtains or shooting-star gimmicks!
    let true_night = smoothstep(0.22, 0.02, daylight) * smoothstep(0.28, 0.02, twilight);
    let night_wonders_vis = true_night * max(1.0 - rain_dim * 1.4, 0.0);
    if include_stars {
        if !lunar {
            sky += mc_starfield_and_milkyway(ray, night_wonders_vis, t_secs);
            sky += mc_moon_disc(ray, moon_dir, clamp(night_vis + (1.0 - daylight) * 0.25, 0.0, 1.0), rain_dim);
        } else {
            sky += mc_starfield_and_milkyway(ray, 1.0, t_secs);
        }
    }
    return clamp(sky, vec3<f32>(0.0), vec3<f32>(1.6));
}

// Full volumetric/voxel-cloud sky dome radiance — called ONLY by `fs_skybox`.
fn mc_sky_radiance_px(ray: vec3<f32>, cloud_steps: i32, frag_xy: vec2<f32>) -> vec3<f32> {
    let elev = clamp(ray.y, -1.0, 1.0);
    let height = max(elev, 0.0);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let lunar = cam.sky_params.w == 4.0;
    let t_secs = cam.sky_params.x;
    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let moon_dir = -true_sun;
    let is_snow_biome = cam.sky_params.w == 1.0;
    let is_precip = cam.mc_env.w > 0.5 && !lunar;
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5;
    let w_int = clamp(cam.mc_fx.x, 0.0, 1.0);
    let w_curve = smoothstep(0.0, 0.25, w_int) * (0.76 + 0.24 * w_int);
    let rain_dim_base = select(select(0.84, 0.74, is_snow_biome || cam.mc_env.w >= 2.5), 0.98, is_storm);
    let rain_dim = select(0.0, clamp(rain_dim_base * w_curve, 0.0, 1.0), is_precip);
    let flash = cam.mc_fx.z;
    let night_vis = clamp(1.0 - daylight * 1.05 - twilight * 0.35, 0.0, 1.0);
    let night_lift = max(cam.mc_atmos.w, 0.35);
    let dusk_hor = clamp(cam.mc_pack_dusk.rgb, vec3<f32>(0.25, 0.15, 0.08), vec3<f32>(1.25, 1.05, 0.95));
    let is_desert_biome = cam.sky_params.w == 2.0;
    let is_urban_biome = cam.sky_params.w == 3.0;
    let biome_sky_mul = select(
        select(
            select(vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(0.92, 0.96, 1.06), is_urban_biome),
            vec3<f32>(1.08, 1.00, 0.86),
            is_desert_biome,
        ),
        vec3<f32>(0.90, 0.98, 1.12),
        is_snow_biome,
    );
    let day_zen = clamp(cam.mc_pack_sky.rgb * vec3<f32>(0.42, 0.68, 0.92) * biome_sky_mul, vec3<f32>(0.02, 0.08, 0.20), vec3<f32>(0.92, 0.98, 1.18));
    let dusk_zen = clamp(day_zen * vec3<f32>(0.45, 0.38, 0.62) + dusk_hor * 0.08, vec3<f32>(0.04, 0.05, 0.14), vec3<f32>(0.40, 0.38, 0.65));
    let night_zen = clamp(cam.mc_pack_night.rgb * night_lift, vec3<f32>(0.012, 0.020, 0.045), vec3<f32>(0.22, 0.28, 0.42));
    let night_hor = clamp((cam.mc_pack_night.rgb * 2.35 + vec3<f32>(0.018, 0.028, 0.055)) * night_lift, vec3<f32>(0.03, 0.05, 0.10), vec3<f32>(0.36, 0.44, 0.62));
    let mie_str = clamp(cam.mc_pack_sky.w, 0.20, 2.2);
    var sky = mc_sky_atmosphere(ray, cloud_steps > 0);

    // 100% Pack-driven 3D Clouds: smoothly controlled by extracted `cloud_blockiness`, `cloud_cirrus`,
    // `cloud_thickness`, `cloud_detail`, `cloud_density`, `cloud_height` and `cloud_speed`!
    // During Rain / Storm / Snow, overcast stratus clouds blanket the ENTIRE sky dome (zero sunny blue holes!).
    let overcast_w = select(
        0.0,
        clamp(w_curve * select(0.94, 1.0, is_storm), 0.0, 1.0),
        is_precip,
    );
    if cloud_steps > 0 && elev > 0.004 && !lunar && (cam.mc_env.x > 0.01 || overcast_w > 0.05) {
        let weather_cov = overcast_w * 0.55;
        let night_clear = select(0.0, -0.16 * night_vis, overcast_w <= 0.05);
        let coverage = clamp(0.26 + cam.mc_env.x * 0.40 + weather_cov + night_clear, 0.10, 0.98);
        let active_light = normalize(select(moon_dir, true_sun, cam.mc_sun_pos.w >= -0.02));
        let l_dot = max(dot(ray, active_light), 0.0);
        let hg = (1.0 - 0.56 * 0.56) / max(pow(1.0 + 0.56 * 0.56 - 2.0 * 0.56 * l_dot, 1.5), 0.16);
        let cloud_spd = max(cam.mc_atmos.y, 0.0);
        let cloud_h = clamp(cam.mc_atmos.x, 0.15, 2.0);
        let wind = vec2<f32>(0.022, 0.009) * t_secs * cloud_spd * (1.0 + cam.mc_fx.x * select(0.0, 0.95, cam.mc_env.w > 0.5));

        let c_block = clamp(cam.mc_pack_cloud.x, 0.0, 1.0);
        let c_cirrus = clamp(cam.mc_pack_cloud.y, 0.0, 1.0);
        let c_thick = clamp(cam.mc_pack_cloud.z, 0.4, 2.0);
        let c_detail = clamp(cam.mc_pack_cloud.w, 0.3, 1.8);

        let dome_t = cloud_h / (height + 0.16 + 0.09 * height * height);
        let uv = ray.xz * (dome_t * 1.32) + wind + vec2<f32>(3.7, 7.2);

        let top_day = mix(vec3<f32>(1.00, 0.99, 0.96), cam.mc_light_col.rgb * 1.04, 0.45);
        let bot_day = mix(vec3<f32>(0.42, 0.54, 0.72), cam.mc_pack_ambient.rgb * 0.85, 0.60);
        let top_dusk = mix(vec3<f32>(1.00, 0.70, 0.40), dusk_hor * 1.08, 0.65);
        let bot_dusk = mix(vec3<f32>(0.28, 0.22, 0.36), dusk_zen * 1.15, 0.55);
        let top_night = night_hor * 1.65;
        let bot_night = night_zen * 1.15;

        var c_top = mix(top_night, top_day, daylight);
        var c_bot = mix(bot_night, bot_day, daylight);
        c_top = mix(c_top, top_dusk, twilight * 0.88);
        c_bot = mix(c_bot, bot_dusk, twilight * 0.86);

        let storm_top_day = select(
            select(vec3<f32>(0.36, 0.40, 0.46), vec3<f32>(0.54, 0.58, 0.64), is_snow_biome),
            vec3<f32>(0.18, 0.21, 0.27),
            is_storm,
        );
        let storm_bot_day = select(
            select(vec3<f32>(0.16, 0.19, 0.24), vec3<f32>(0.28, 0.32, 0.38), is_snow_biome),
            vec3<f32>(0.075, 0.095, 0.135),
            is_storm,
        );
        let storm_top = mix(select(vec3<f32>(0.08, 0.11, 0.17), vec3<f32>(0.05, 0.07, 0.12), is_storm), storm_top_day, daylight);
        let storm_bot = mix(select(vec3<f32>(0.035, 0.05, 0.085), vec3<f32>(0.022, 0.032, 0.058), is_storm), storm_bot_day, daylight);
        let cloud_overcast_mix = clamp(rain_dim * 1.15, 0.0, 0.98);
        c_top = mix(c_top, storm_top, cloud_overcast_mix);
        c_bot = mix(c_bot, storm_bot, cloud_overcast_mix);

        let silver_tint = mix(
            mix(vec3<f32>(0.56, 0.74, 1.0), cam.mc_light_col.rgb, daylight),
            dusk_hor,
            twilight * 0.88,
        ) * max(1.0 - rain_dim * 1.35, 0.0);

        let thresh = mix(0.74 - coverage * 0.44, 0.06, overcast_w);
        let sun_xz = normalize(active_light.xz + vec2<f32>(0.0001, 0.0));
        let _frag_unused = frag_xy;
        var cloud_col = vec3<f32>(0.0);
        var cloud_alpha = 0.0;
        var cirrus = 0.0;

        // Compact physical 3D cloud slab thickness for broad, cohesive stretched cumulus decks
        // with ZERO slice banding and ZERO IGN comb-hatching ripples!
        let y_bot = 1.00 * cloud_h;
        let y_thick = select(
            (0.034 + 0.022 * c_thick) * cloud_h,
            (0.048 + 0.038 * c_thick) * cloud_h,
            c_block > 0.5,
        );
        let denom = height + 0.16 + 0.08 * height * height;
        let t_bot = y_bot / denom;
        let t_top = (y_bot + y_thick) / denom;
        let base_mip = clamp(log2(max(t_bot * 0.30, 1.0)), 0.0, 2.4);

        let q_tier = mc_quality_tier();
        if c_block > 0.5 {
            // Exact analytical 2D DDA grid-slab ray-box march for crisp 3D Minecraft Story-Mode
            // voxel clouds (SuperDuperVanilla CLOUD_TYPE=1) — ZERO horizontal slicing ripples!
            let grid_s = mix(2.1, 1.6, clamp((c_thick - 0.6) * 0.65, 0.0, 1.0));
            let p_start = (ray.xz * (t_bot * 0.85) + wind + vec2<f32>(3.7, 7.2)) * grid_s;
            let p_end = (ray.xz * (t_top * 0.85) + wind + vec2<f32>(3.7, 7.2)) * grid_s;
            let dp = p_end - p_start;
            var cell = floor(p_start);
            let step_d = vec2<f32>(select(-1.0, 1.0, dp.x >= 0.0), select(-1.0, 1.0, dp.y >= 0.0));
            let inv_dp = vec2<f32>(
                select(1e6, 1.0 / abs(dp.x), abs(dp.x) > 1e-5),
                select(1e6, 1.0 / abs(dp.y), abs(dp.y) > 1e-5),
            );
            let next_b = cell + max(step_d, vec2<f32>(0.0));
            var t_max = abs(next_b - p_start) * inv_dp;
            var cur_u = 0.0;
            var hit = false;
            var hit_face = 0u; // 0 = bottom, 1 = X-side, 2 = Z-side
            let voxel_thresh = max(thresh - 0.04, 0.36);
            for (var i = 0; i < 16; i = i + 1) {
                let macro_n = mc_pack_cloud_sample_lod(cell / grid_s, min(base_mip, 1.2));
                if macro_n > voxel_thresh {
                    let sun_n = mc_pack_cloud_fast_lod((cell + sign(sun_xz)) / grid_s, min(base_mip + 0.3, 1.5));
                    let sun_open = step(sun_n, voxel_thresh);
                    let side_lit = select(
                        clamp(0.68 + 0.16 * cur_u + 0.16 * sun_open, 0.44, 1.0),
                        clamp(0.56 + 0.14 * cur_u + 0.18 * sun_open, 0.38, 0.96),
                        hit_face == 2u,
                    );
                    let shade = select(side_lit, clamp(0.46 + 0.16 * sun_open, 0.34, 0.76), hit_face == 0u);
                    cloud_col = mix(c_bot * 0.92, c_top * 1.04, shade);
                    cloud_col += silver_tint * clamp(hg * 0.14, 0.0, 0.36) * sun_open * (1.0 - rain_dim * 0.7);
                    cloud_alpha = 0.92;
                    hit = true;
                    break;
                }
                if t_max.x < t_max.y {
                    cur_u = t_max.x;
                    if cur_u > 1.0 { break; }
                    cell.x += step_d.x;
                    t_max.x += inv_dp.x;
                    hit_face = 1u;
                } else {
                    cur_u = t_max.y;
                    if cur_u > 1.0 { break; }
                    cell.y += step_d.y;
                    t_max.y += inv_dp.y;
                    hit_face = 2u;
                }
            }
            if !hit {
                cloud_alpha = 0.0;
            }
            if c_cirrus > 0.20 {
                let uv2 = ray.xz * (t_top * 1.10) + wind * 0.55 + vec2<f32>(9.3, -5.1);
                let c2_id = floor(uv2 * 2.2);
                let in_l2 = step(thresh + 0.14, mc_pack_cloud_fast_lod(c2_id / 2.2, base_mip + 0.8));
                cirrus = in_l2 * (0.30 * c_cirrus) * (1.0 - rain_dim * 0.7) * (1.0 - cloud_alpha);
            }
        } else {
            // Smooth Unjittered Analytic-Midpoint 3D Volumetric Cumulus Raymarch:
            // - Continuous `cycles_per_tile` pack texture scaling + trilinear mipmaps -> ZERO horizon moire!
            // - Unjittered 16..24 midpoint slices + wide soft edge transition -> ZERO IGN `////` comb ripples
            //   AND ZERO discrete pancake slice bands (even without TAA)!
            let scale_uv = mix(0.66, 0.48, clamp((c_thick - 0.5) / 1.3, 0.0, 1.0));
            let deep_bot = c_bot * mix(1.02, 0.72, clamp((c_thick - 0.7) / 1.1, 0.0, 1.0));
            let edge_soft = mix(0.24, 0.34, clamp(1.30 - c_detail * 0.40, 0.0, 1.0));
            var trans = 1.0;
            var acc_col = vec3<f32>(0.0);
            let tier_steps = select(select(select(8, 14, q_tier == 1u), 20, q_tier == 2u), 24, q_tier >= 3u);
            let m_steps = select(min(cloud_steps, tier_steps), tier_steps, cloud_steps >= 10);
            let inv_steps = 1.0 / f32(max(m_steps, 1));

            for (var i = 0; i < 24; i = i + 1) {
                if i >= m_steps || trans < 0.03 { break; }
                let h_frac = (f32(i) + 0.5) * inv_steps;
                let t_cur = mix(t_bot, t_top, h_frac);
                let p_xz = ray.xz * (t_cur * 0.86) * scale_uv + wind + vec2<f32>(3.7, 7.2);

                let base_in = smoothstep(0.0, 0.28, h_frac);
                let top_round = 1.0 - smoothstep(0.38, 1.0, h_frac);
                let v_profile = base_in * (0.28 + 0.72 * top_round);

                let base_n = mc_pack_cloud_sample_lod(p_xz, base_mip);
                let h_bias = (1.0 - v_profile) * 0.16;
                let shaped = base_n - h_bias;
                let dens = smoothstep(thresh, thresh + edge_soft, shaped) * v_profile;

                if dens > 0.004 {
                    let s1_xz = p_xz + sun_xz * (0.14 * scale_uv);
                    let s1 = smoothstep(thresh, thresh + 0.26, mc_pack_cloud_fast_lod(s1_xz, base_mip + 0.5) - max(0.0, h_frac - 0.20) * 0.16);
                    var sun_occ = s1 * 0.85 + (1.0 - h_frac) * 0.36;
                    if q_tier >= 2u && cloud_steps >= 10 {
                        let s2_xz = p_xz + sun_xz * (0.32 * scale_uv);
                        let s2 = smoothstep(thresh, thresh + 0.28, mc_pack_cloud_fast_lod(s2_xz, base_mip + 0.9) - max(0.0, h_frac - 0.10) * 0.20);
                        sun_occ = s1 * 0.52 + s2 * 0.48 + (1.0 - h_frac) * 0.36;
                    }
                    let beer = exp(-sun_occ * (0.92 + c_thick * 0.55));
                    let powder = 1.0 - 0.26 * exp(-dens * 4.0);
                    let lit_w = clamp(beer * 0.70 + h_frac * 0.44, 0.0, 1.0);
                    var step_col = mix(deep_bot, c_top, lit_w) * (0.88 + 0.18 * powder);
                    step_col += silver_tint * clamp(hg * (0.22 + mie_str * 0.16), 0.0, 0.92) * beer * (0.35 + 0.65 * h_frac) * (1.0 - rain_dim * 0.78);
                    step_col += vec3<f32>(0.68, 0.84, 1.0) * flash * (0.32 + 0.48 * dens) * rain_dim;

                    let step_a = 1.0 - exp(-dens * (1.70 + c_thick * 0.90) * inv_steps * 4.4);
                    acc_col += trans * step_col * step_a;
                    trans *= (1.0 - step_a);
                }
            }
            cloud_alpha = clamp(1.0 - trans, 0.0, 0.95);
            cloud_col = acc_col / max(cloud_alpha, 0.0001);

            if c_cirrus > 0.05 && q_tier >= 1u {
                let cir_uv = vec2<f32>(ray.xz.x * 0.55 + ray.xz.y * 0.25, ray.xz.y * 1.05 - ray.xz.x * 0.22) * (t_top * 0.72) + wind * 0.45;
                cirrus = smoothstep(0.52, 0.86, mc_pack_cloud_fast_lod(cir_uv, base_mip + 1.0)) * (0.34 * c_cirrus) * (1.0 - rain_dim) * (1.0 - cloud_alpha * 0.85);
            }
        }

        let cirrus_col = mix(c_top, silver_tint, 0.35);

        // Full-sky overcast cloud deck during Rain / Storm / Snow so the entire sky is blanketed
        // with rolling dark moody clouds from horizon to zenith (ZERO clear blue holes & ZERO ripples!).
        if overcast_w > 0.05 {
            let deck_uv = ray.xz * (t_bot * 0.62) + wind * 0.85 + vec2<f32>(1.4, -2.8);
            let d1 = mc_pack_cloud_sample_lod(deck_uv, base_mip);
            let d2 = mc_pack_cloud_fast_lod(deck_uv * 2.15 - wind * 1.15, base_mip + 0.8);
            let billow = clamp(d1 * 0.64 + d2 * 0.36, 0.0, 1.0);
            let deck_col = mix(c_bot * 0.90, c_top * 0.98, smoothstep(0.18, 0.84, billow))
                + vec3<f32>(0.55, 0.72, 1.0) * flash * (0.28 + 0.44 * billow);
            let deck_a = clamp(overcast_w * (0.94 + 0.06 * billow), 0.0, 1.0);
            cloud_col = mix(deck_col, cloud_col, clamp(cloud_alpha * (1.0 - overcast_w * 0.62), 0.0, 1.0));
            cloud_alpha = max(cloud_alpha, deck_a);
        }

        // Smooth atmospheric horizon extinction so distant clouds blend naturally into sky
        let horiz_fade = smoothstep(0.008, select(0.18, 0.06, overcast_w > 0.25), height);
        let total_a = clamp((cloud_alpha + cirrus) * horiz_fade, 0.0, 0.98);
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
    let n = mc_pack_cloud_sample(proj_xz * 0.055 + wind);
    let cov = clamp(0.28 + cam.mc_env.x * 0.38, 0.12, 0.88);
    let thresh = 1.0 - cov * 0.82;
    return smoothstep(thresh - 0.16, thresh + 0.34, n) * cs_str * cam.mc_sky.y;
}

// Pack-driven directional atmospheric scattering (Rayleigh horizon tint + Mie sun-side glow)
// High-altitude world-space 3D cumulus cloud deck visible when zooming out above the battlefield
// (works in both F8 MC-shader mode and standard 3D mode; altitude scales with `cloud_height` 0.15..2.0).
fn high_altitude_clouds(world_pos: vec3<f32>, rgb: vec3<f32>) -> vec3<f32> {
    if cam.fog_info.w > 0.5 || cam.sky_params.w == 4.0 {
        return rgb;
    }
    let eye = cam.water_eye.xyz;
    let mc_on = cam.mc_fx.w > 0.5;
    let cloud_h = select(1.0, clamp(cam.mc_atmos.x, 0.15, 2.0), mc_on);
    let cloud_y = 26.0 * cloud_h;
    if eye.y <= cloud_y * 0.80 {
        return rgb;
    }
    let delta = world_pos - eye;
    if delta.y >= -0.02 || world_pos.y >= cloud_y {
        return rgb;
    }
    let t_bot = (cloud_y - eye.y) / delta.y;
    if t_bot <= 0.0 || t_bot >= 1.0 {
        return rgb;
    }
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5;
    let is_precip = cam.mc_env.w > 0.5 && cam.mc_fx.x > 0.01;
    let storm_w = select(0.0, clamp(cam.mc_fx.x, 0.0, 1.0), is_storm);
    let cloud_spd = select(1.0, max(cam.mc_atmos.y, 0.0), mc_on);
    let wind = vec2<f32>(0.65, 0.28) * cam.sky_params.x * cloud_spd * (1.0 + storm_w * 1.4);

    // Dual-layer parallax cumulus deck (cloud base at `cloud_y`, sunlit crown at `cloud_y + 3.2`)
    let hit_bot = eye.xz + delta.xz * t_bot;
    let uv_bot = hit_bot * 0.014 + wind * 0.012;
    let n_bot = sky_cloud_fbm(uv_bot + vec2<f32>(3.7, 7.2));

    let t_top = clamp((cloud_y + 3.2 - eye.y) / delta.y, 0.0, 0.99);
    let hit_top = eye.xz + delta.xz * t_top;
    let uv_top = hit_top * 0.014 + wind * 0.012;
    let n_top = sky_cloud_fbm(uv_top + vec2<f32>(3.7, 7.2));

    let base_cov = select(0.48, clamp(0.18 + cam.mc_env.x * 0.56, 0.0, 0.92), mc_on);
    let precip_boost = select(0.0, clamp(cam.mc_fx.x, 0.0, 1.0) * 0.30, is_precip);
    let cov = clamp(base_cov + precip_boost, 0.0, 0.95);
    if cov <= 0.01 {
        return rgb;
    }
    // Calibrated to `sky_cloud_fbm` true range (~0.38..0.76) for crisp puffs + clear battlefield gaps
    let lo = mix(0.69, 0.45, cov);
    let hi = min(lo + 0.16, 0.90);
    let puff_bot = smoothstep(lo, hi, n_bot);
    let puff_top = smoothstep(lo + 0.02, hi + 0.02, n_top);
    let puff = max(puff_bot, puff_top * 0.92);
    if puff <= 0.002 {
        return rgb;
    }

    let daylight = select(smoothstep(0.18, 0.85, cam.sky_params.z), cam.mc_sky.y, mc_on);
    let twilight = select(0.0, cam.mc_sky.z, mc_on);
    let sun_ridge = clamp((puff_top - puff_bot * 0.45) * 1.35 + 0.42, 0.0, 1.0);
    let day_bot = vec3<f32>(0.62, 0.70, 0.82);
    let day_top = vec3<f32>(1.00, 0.99, 0.96);
    let day_col = mix(day_bot, day_top, sun_ridge);
    let night_col = mix(vec3<f32>(0.09, 0.13, 0.22), vec3<f32>(0.18, 0.24, 0.36), sun_ridge);
    let dusk_col = mix(vec3<f32>(0.54, 0.34, 0.44), vec3<f32>(1.00, 0.72, 0.46), sun_ridge);
    var col = mix(night_col, day_col, daylight);
    col = mix(col, dusk_col, twilight * 0.78);
    if is_precip {
        let rain_col = mix(vec3<f32>(0.09, 0.12, 0.18), vec3<f32>(0.34, 0.39, 0.46), daylight);
        let flash = select(0.0, cam.mc_fx.z * 0.48, is_storm);
        col = mix(col, rain_col + vec3<f32>(0.40, 0.54, 0.84) * flash, clamp(cam.mc_fx.x * 0.85, 0.0, 0.92));
    }

    let alt_fade = smoothstep(cloud_y * 0.80, cloud_y * 1.18, eye.y);
    let pass_fade = smoothstep(0.004, 0.06, t_bot) * smoothstep(1.0, 0.88, t_bot);
    let max_alpha = mix(0.76, 0.88, storm_w);
    let alpha = clamp(puff * alt_fade * pass_fade * max_alpha, 0.0, max_alpha);
    return mix(rgb, col, alpha);
}

fn mc_aerial_fog(world_pos: vec3<f32>, rgb: vec3<f32>) -> vec3<f32> {
    if cam.mc_fx.w <= 0.5 || cam.fog_info.w > 0.5 {
        return high_altitude_clouds(world_pos, rgb);
    }
    let delta = world_pos - cam.water_eye.xyz;
    let dist = length(delta);
    let view = delta / max(dist, 0.001);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let sun_align = max(dot(view, true_sun), 0.0);

    let mie_str = clamp(cam.mc_pack_sky.w, 0.2, 2.2);
    let rayleigh_col = clamp(cam.mc_pack_horizon.rgb * 0.85, vec3<f32>(0.18, 0.28, 0.42), vec3<f32>(1.0, 1.0, 1.0));
    let mie_col = mix(cam.mc_light_col.rgb, cam.mc_pack_dusk.rgb, twilight * 0.80);
    let mie_pow = mix(9.0, 3.0, clamp((mie_str - 0.3) / 1.5, 0.0, 1.0));
    let scatter_amt = clamp(0.06 + cam.mc_fog.x * 1.15, 0.04, 0.26);

    let dens = clamp(cam.mc_fog.x * 8.0 + 0.35, 0.25, 2.0);
    let dist_f = (1.0 - exp(-max(dist - 16.0, 0.0) * 0.012 * dens)) * scatter_amt;
    let night_haze = clamp(cam.mc_pack_night.rgb * 2.2, vec3<f32>(0.03, 0.05, 0.10), vec3<f32>(0.35, 0.42, 0.60));
    let is_end_dim = cam.sky_params.w == 4.0;
    let haze_col = select(
        mix(
            mix(night_haze, rayleigh_col, daylight),
            mie_col,
            clamp(pow(sun_align, mie_pow) * (0.35 + 0.55 * twilight) * clamp(mie_str * 0.75, 0.3, 1.2), 0.0, 0.85),
        ),
        vec3<f32>(0.032, 0.028, 0.048),
        is_end_dim,
    );
    let fogged = mix(rgb, haze_col, clamp(dist_f, 0.0, 0.42));
    return high_altitude_clouds(world_pos, fogged);
}

// Unified Shaderpack lighting driven by real GLSL-extracted ambient, sun color, shadow softness & cloud shadows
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
    let key_dir = normalize(cam.sun_dir.xyz);
    let key_col = cam.mc_light_col.rgb * cam.mc_light_col.w;
    let eye_vec = cam.water_eye.xyz - world_pos;
    let eye_len = max(length(eye_vec), 0.001);
    let view_dir = eye_vec / eye_len;

    let is_rain = cam.mc_env.w > 0.5 && cam.mc_env.w < 2.5 && cam.sky_params.w != 1.0 && cam.sky_params.w != 4.0;
    let is_precip = cam.mc_env.w > 0.5 && cam.sky_params.w != 4.0;
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5;
    let w_int = clamp(cam.mc_fx.x, 0.0, 1.0);
    let w_curve = smoothstep(0.0, 0.25, w_int) * (0.76 + 0.24 * w_int);
    let overcast_dim = select(0.0, clamp(select(0.84, 0.98, is_storm) * w_curve, 0.0, 1.0), is_precip);
    let wet = select(0.0, cam.mc_fx.y, is_rain);
    let flash = cam.mc_fx.z;

    // Sky hemisphere ambient directly from pack's extracted `ambient_day_rgb` and `sky_night_rgb`
    // + MC Biome ground-bounce analogy (Snowy Taiga bright cold bounce, Desert warm ochre bounce, Plains grassy bounce)
    let night_lift = max(cam.mc_atmos.w, 0.35);
    let pack_amb = clamp(cam.mc_pack_ambient.rgb, vec3<f32>(0.18, 0.24, 0.36), vec3<f32>(1.1, 1.1, 1.2));
    var sky_amb = mix(
        clamp(cam.mc_pack_night.rgb * 1.9 + vec3<f32>(0.04, 0.06, 0.11), vec3<f32>(0.05, 0.08, 0.15), vec3<f32>(0.24, 0.30, 0.46)) * night_lift,
        pack_amb * 0.56,
        daylight,
    );
    let is_end_biome = cam.sky_params.w == 4.0;
    let biome_gnd_day = select(
        select(
            select(
                select(vec3<f32>(0.135, 0.155, 0.110), vec3<f32>(0.135, 0.140, 0.150), cam.sky_params.w == 3.0),
                vec3<f32>(0.195, 0.155, 0.105),
                cam.sky_params.w == 2.0,
            ),
            vec3<f32>(0.185, 0.205, 0.235),
            cam.sky_params.w == 1.0,
        ),
        vec3<f32>(0.095, 0.092, 0.112),
        is_end_biome,
    );
    if is_end_biome {
        sky_amb = mix(sky_amb, vec3<f32>(0.11, 0.10, 0.14), 0.55);
    }
    let gnd_amb = mix(
        vec3<f32>(0.048, 0.060, 0.098) * night_lift,
        mix(biome_gnd_day, pack_amb * 0.24, 0.35),
        daylight,
    );
    let direct_boost = select(1.68, 1.48, is_terrain) * user_sun_intensity();
    let user_sh = user_shadow_strength();
    let base_shadow_depth = select(user_sh * 0.96, user_sh, is_terrain);
    // Soften razor-sharp sunny midday shadows into diffused overcast shadows during Rain / Storm
    let shadow_depth = mix(base_shadow_depth, select(0.30, 0.20, is_storm), overcast_dim * 0.88);
    sky_amb = mix(sky_amb, cam.mc_pack_dusk.rgb * 0.42, twilight * 0.72 * (1.0 - overcast_dim * 0.75));
    let overcast_sky_amb = mix(
        vec3<f32>(0.08, 0.11, 0.17) * night_lift,
        select(vec3<f32>(0.26, 0.30, 0.36), vec3<f32>(0.18, 0.21, 0.27), is_storm),
        daylight,
    );
    sky_amb = mix(sky_amb, overcast_sky_amb, overcast_dim * 0.78);
    let hemi = mix(gnd_amb, sky_amb, n.y * 0.5 + 0.5);

    let ndotl = max(dot(n, key_dir), 0.0);
    // Crisp directional modeling with slight subtle wrap on vertical unit faces
    let eff_ndotl = select(ndotl, max(ndotl, 0.08 * max(dot(n, key_dir) * 0.5 + 0.5, 0.0)), !is_terrain);
    // Decouple cloud shadows from hard geometry shadows so clouds softly dim without crushing to black
    let cloud_sh = clamp(mc_cloud_shadow(world_pos) * (1.0 - overcast_dim), 0.0, 0.75);
    let direct_vis = (1.0 - clamp(shadow_occ, 0.0, 1.0) * shadow_depth) * (1.0 - cloud_sh);
    let direct = key_col * (eff_ndotl * direct_vis) * direct_boost;
    let flash_fill = vec3<f32>(0.58, 0.74, 1.0) * flash * 0.42 * (0.45 + 0.55 * max(n.y, 0.0));

    let amb_mul = select(0.92, 0.82, is_terrain) * (1.0 - wet * 0.12) * user_ambient_fill();
    var col = base_rgb * (hemi * amb_mul + direct + flash_fill);
    // MC foliage subsurface translucency on grass/trees (mat_kind == 1u) under backlit sun (suppressed in overcast)
    if mat_kind == 1u && daylight > 0.05 && overcast_dim < 0.75 {
        let sss = pow(max(dot(-view_dir, key_dir), 0.0), 3.0) * direct_vis * daylight * max(1.0 - overcast_dim * 1.35, 0.0);
        col += base_rgb * key_col * (0.28 * sss);
    }

    // Punchy specular sheen + sharp metallic highlight glint + rain clearcoat + live skybox IBL reflection!
    let h_vec = normalize(key_dir + view_dir);
    let ndoth = max(dot(n, h_vec), 0.0);
    let dry_spec_mul = 1.0 - overcast_dim * 0.58;
    let eff_spec = spec_amt * select(1.45, 2.15, !is_terrain) * dry_spec_mul + wet * 0.42;
    let eff_pow = mix(shininess, 64.0, wet * 0.78);
    let spec_vis = (0.42 + 0.58 * max(n.y, 0.0)) * direct_vis;
    let spec_broad = pow(ndoth, eff_pow) * eff_spec;
    let spec_glint = select(0.0, pow(ndoth, eff_pow * 2.4) * eff_spec * 0.72, !is_terrain);
    col += key_col * (spec_broad + spec_glint) * spec_vis;

    if !is_terrain {
        let fresnel = pow(1.0 - clamp(dot(n, view_dir), 0.0, 1.0), 3.0);
        // Dramatic grazing rim light separates tanks, ships & aircraft cleanly from the battlefield!
        let rim_sun = mix(vec3<f32>(0.42, 0.64, 1.0), key_col * 1.28, clamp(daylight * 0.55 + twilight * 0.90, 0.0, 1.0));
        col += rim_sun * fresnel * (0.24 + twilight * 0.30 + wet * 0.18) * (0.40 + 0.60 * direct_vis);
        // Live skybox environment reflection on glazed windows (kind 3) and metallic armor (kind 4)
        if mat_kind == 3u || mat_kind == 4u {
            let refl_ray = reflect(-view_dir, n);
            let env_sky = mc_sky_radiance_ex(vec3<f32>(refl_ray.x, max(refl_ray.y, 0.03), refl_ray.z), 0);
            let up_vis = 0.52 + 0.48 * max(n.y, 0.0);
            if mat_kind == 3u {
                let glass_w = clamp((0.20 + 0.50 * fresnel) * up_vis, 0.0, 0.64);
                col = mix(col, env_sky * 1.24, glass_w) + env_sky * (0.18 * fresnel);
            } else {
                let max_c = max(base_rgb.r, max(base_rgb.g, base_rgb.b));
                let chroma = max_c - min(base_rgb.r, min(base_rgb.g, base_rgb.b));
                let metallic_w = (1.0 - smoothstep(0.22, 0.62, chroma)) * (0.14 + 0.34 * fresnel + wet * 0.18) * up_vis;
                col += env_sky * metallic_w * mix(vec3<f32>(0.82), base_rgb + vec3<f32>(0.32), 0.5);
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
    // 1. Restrained, readable tactical faction-color self-emissive on team-painted units & buildings
    //    (subdued so Soviet Red / Allied Blue stay clearly identifiable at night without glowing like neon LEDs!)
    if team_pixel {
        let max_c = max(encoded.r, max(encoded.g, encoded.b));
        let min_c = min(encoded.r, min(encoded.g, encoded.b));
        let sat = max_c - min_c;
        let norm_hue = encoded / max(max_c, 0.24);
        let team_rgb = mix(encoded, norm_hue * clamp(max_c * 0.92 + 0.16, 0.26, 0.72), 0.42);
        let team_boost = (0.26 + 0.16 * smoothstep(0.08, 0.50, sat)) * night_w;
        emit += team_rgb * team_boost;
    }
    // 2. Building glass / windows glow richly warm-amber or cool-cyan (HDR > 1.0 -> soft bloom halo!)
    if allow_energy_cores && kind == 3u && abs(n.y) < 0.84 {
        let cell_seed = sky_hash(floor(world_pos.xz * 2.5) + vec2<f32>(floor(world_pos.y * 2.2), 1.7));
        let warm = mix(vec3<f32>(1.00, 0.78, 0.38), vec3<f32>(0.44, 0.88, 1.00), smoothstep(0.58, 0.86, cell_seed));
        let lit_on = smoothstep(0.12, 0.30, cell_seed);
        emit += warm * lit_on * (1.22 * night_w);
    }
    // 3. Tech-structure self-emissive energy cores, reactor vents, psi orbs & hot beacons
    //    Strictly gated on `allow_energy_cores` and high chromatic purity so blue-grey steel on NAPOWR never bleeds!
    if allow_energy_cores && !team_pixel && kind != 1u {
        // 3a. Vivid electric cyan/blue energy cores ONLY (excludes cool steel pipes/domes on NAPOWR!)
        let is_energy_cyan = smoothstep(0.58, 0.84, encoded.b)
            * smoothstep(0.46, 0.76, encoded.g)
            * (1.0 - smoothstep(0.28, 0.48, encoded.r))
            * smoothstep(0.24, 0.42, encoded.b - encoded.r);
        if is_energy_cyan > 0.01 {
            emit += vec3<f32>(0.34, 0.88, 1.0) * is_energy_cyan * (1.35 * night_w);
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
        // 3d. Warm incandescent lit windows (strictly warm ivory/yellow where r > b + 0.14; excludes cool white/blue spheres!)
        let is_warm_window = smoothstep(0.86, 0.97, encoded.r)
            * smoothstep(0.76, 0.92, encoded.g)
            * smoothstep(0.42, 0.64, encoded.b)
            * smoothstep(0.08, 0.22, encoded.r - encoded.b);
        if is_warm_window > 0.01 {
            emit += vec3<f32>(1.0, 0.86, 0.58) * is_warm_window * (0.90 * night_w);
        }
    }
    return emit;
}

fn sky_radiance(ray: vec3<f32>) -> vec3<f32> {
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
    let is_storm = cam.mc_env.w > 1.5 && cam.mc_env.w < 2.5 && !lunar;
    let storm_w = select(0.0, clamp(cam.mc_fx.x, 0.0, 1.0), is_storm);
    let storm_flash = select(0.0, cam.mc_fx.z, is_storm);
    if storm_w > 0.005 {
        let storm_hor = mix(vec3<f32>(0.09, 0.12, 0.19), vec3<f32>(0.22, 0.27, 0.36), daylight);
        let storm_zen = mix(vec3<f32>(0.03, 0.045, 0.09), vec3<f32>(0.10, 0.13, 0.20), daylight);
        let storm_grad = mix(storm_hor, storm_zen, pow(height, 0.55));
        sky = mix(sky, storm_grad, storm_w * 0.92);
    }
    let sun = normalize(cam.sun_dir.xyz);
    let facing = max(dot(ray, sun), 0.0);
    let halo = select(0.15 * pow(facing, 12.0) + 0.28 * pow(facing, 84.0), 0.0, lunar);
    let disc = smoothstep(0.99958, 0.99992, facing);
    sky += vec3<f32>(1.0,0.92,0.74) * (halo + disc) * select(daylight * (1.0 - storm_w * 0.95), 1.0, lunar);
    if (daylight < 0.94 || lunar) && elev > 0.0 {
        let q = ray * 155.0;
        let star = sky_hash(floor(q.xy) + floor(q.z)*vec2<f32>(61.0,17.0));
        let pin = 1.0 - smoothstep(0.04,0.24,length(fract(q)-vec3<f32>(0.5)));
        sky += vec3<f32>(0.74,0.83,1.0) * step(0.965,star) * pin
            * smoothstep(0.02,0.28,height) * select((1.0 - daylight) * (1.0 - storm_w * 0.92), 1.0, lunar);
    }
    if elev > 0.01 && !lunar {
        let wind_mul = 1.0 + storm_w * 1.8;
        let plane = ray.xz / (height + 0.11) + vec2<f32>(0.005,0.0018) * cam.sky_params.x * wind_mul;
        let cloud_lo = mix(select(0.49, 0.39, snow), 0.14, storm_w);
        let cloud_hi = mix(0.75, 0.56, storm_w);
        let cloud_n = sky_fbm(plane + vec2<f32>(3.7, 7.2));
        let cloud = smoothstep(cloud_lo, cloud_hi, cloud_n)
            * smoothstep(0.01, mix(0.20, 0.07, storm_w), height);
        let silver = vec3<f32>(0.90,0.94,0.99) + vec3<f32>(0.12,0.06,0.0)*pow(facing,4.0);
        let clear_cloud = mix(vec3<f32>(0.24,0.30,0.41), silver, daylight);
        let storm_cloud = mix(vec3<f32>(0.05, 0.07, 0.12), vec3<f32>(0.14, 0.18, 0.25), daylight)
            + vec3<f32>(0.42, 0.58, 0.92) * storm_flash * (0.28 + 0.45 * cloud_n);
        let cloud_col = mix(clear_cloud, storm_cloud, storm_w);
        let cloud_a = mix(0.72, 0.96, storm_w);
        sky = mix(sky, cloud_col, cloud * cloud_a);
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
    // Strict shroud & gap-generator check strictly for playable interior cells (`cell.a >= 0.98`)
    // so out-of-bounds feathered skirt cells (`a = 0.75 / 0.50 / 0.25`) NEVER show a razor-sharp
    // nearest-neighbor dark shroud sawtooth along the 45-deg diamond playfield edge!
    if cell.a >= 0.98 && cell.g < 0.5 { return vec4<f32>(0.0, 0.0, edge, opacity); }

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
    let fow_scale = clamp(user_fow_lift() / 0.23, 0.55, 2.1);
    let memory = mix(vec3<f32>(grey), rgb, 0.28) * (vec3<f32>(0.20,0.23,0.29) * fow_scale)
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
    let sh_fade = select(smoothstep(0.28, 0.89, cam.sky_params.z), 1.0, cam.mc_fx.w > 0.5);
    let q_tier = select(2u, mc_quality_tier(), cam.mc_fx.w > 0.5);
    let taps = select(select(1, 5, q_tier == 1u), 9, q_tier >= 2u);
    var visible = 0.0;
    if taps == 1 {
        visible = textureSampleCompareLevel(shadow_map, shadow_sampler, coords, sc.z - bias);
    } else {
        const GOLDEN: f32 = 2.3999632;
        for (var i = 0; i < 9; i = i + 1) {
            if i >= taps { break; }
            let fi = f32(i) + 0.5;
            let r = sqrt(fi / f32(taps)) * radius;
            let a = fi * GOLDEN + rot;
            let off = vec2<f32>(cos(a), sin(a)) * r;
            visible += textureSampleCompareLevel(shadow_map, shadow_sampler, coords + off, sc.z - bias);
        }
        visible /= f32(taps);
    }
    return (1.0 - visible) * (1.0 - smoothstep(0.80, 1.0, edge)) * smoothstep(0.50, 0.98, fog) * sh_fade;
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
    // Organic multi-octave noise perturbation on coarse cell-corner `shore` distance so
    // shallow-to-deep transitions NEVER trace 90-deg grid squares around sea-rocks or coasts!
    let shore_jitter = (sky_noise(p * 0.45) - 0.5) * 0.90 + (sky_noise(p * 1.18 + vec2<f32>(7.3, -4.1)) - 0.5) * 0.36;
    let organic_shore = max(0.0, shore + shore_jitter);
    let deep = smoothstep(0.0, 5.8, organic_shore);
    let daylight = cam.mc_sky.y;
    let twilight = cam.mc_sky.z;
    let is_rain = cam.mc_env.w > 0.5 && cam.mc_env.w < 2.5 && cam.sky_params.w != 1.0 && cam.sky_params.w != 4.0;
    let rain_wet = select(0.0, cam.mc_fx.y, is_rain);
    let flash = cam.mc_fx.z;
    let reflect_boost = max(cam.mc_env.y, 0.5);

    let wave_freq = max(cam.mc_water.x, 0.35);
    let wave_amp = max(cam.mc_water.y, 0.15);
    let wave_speed = max(cam.mc_water.z, 0.15);
    let caustic_mult = max(cam.mc_water.w, 0.0);

    // Pure Shaderpack Water Surface Waves:
    // When the active shaderpack provides its OWN real water normal/noise PNG (`t_pack_water`),
    // drive wave normals & surface undulation 100% from the pack's own texture (ZERO forced
    // universal procedural wave/spiderweb overlay!) so every shaderpack has unmistakably unique water!
    let wt = t * wave_speed;
    let fp = p * wave_freq;
    let flow = vec2<f32>(0.48, -0.34) * wt;
    let short_wave = 1.0 - smoothstep(18.0, 68.0, distance_eye);
    let far_damp = exp(-max(distance_eye - 48.0, 0.0) * 0.0085);
    let w_tex_flags = mc_pack_tex_flags();
    let use_classic = mc_use_classic_water();
    var slope = vec2<f32>(0.0);
    var wave_h = 0.0;
    var fine_crest = 0.0;
    var classic_swell = 0.0;
    var classic_ripple = 0.0;
    var w1 = 0.5;
    var w2 = 0.5;
    if use_classic || (w_tex_flags & 2u) == 0u {
        // Restored built-in classic procedural Gerstner swells + directional cross-chop + silk ripples!
        let drift = vec2<f32>(
            sky_noise(fp * 0.78 + flow * 0.42),
            sky_noise(fp * 1.38 - flow.yx * 0.62),
        ) - 0.5;
        let qw = fp + drift * 0.22;
        w1 = sky_noise(qw * vec2<f32>(2.4, 3.6) + flow);
        w2 = sky_noise(qw * vec2<f32>(5.2, 6.8) - flow.yx * 1.35);
        classic_swell = dot(qw, vec2<f32>(3.2, 6.4)) - 1.95 * wt + w1 * 3.1;
        classic_ripple = dot(qw, vec2<f32>(-8.5, 13.0)) + 2.6 * wt + w2 * 3.2;
        slope = vec2<f32>(0.044, 0.070) * cos(classic_swell)
            + vec2<f32>(-0.036, 0.052) * cos(classic_ripple) * short_wave
            + (vec2<f32>(w1, w2) - 0.5) * 0.16;
        if use_classic && detail > 0.001 {
            let silk = sky_noise(fp * vec2<f32>(13.5, 21.0) + flow * 2.4);
            fine_crest = sin(classic_ripple * 1.75 + 4.4 * silk - wt * 1.9) * detail;
            slope += vec2<f32>((silk - 0.5) * detail, fine_crest) * 0.078;
        }
        wave_h = 0.34 * sin(classic_swell) + 0.20 * sin(classic_ripple) * short_wave + 0.14 * fine_crest;
    } else if (w_tex_flags & 2u) != 0u {
        if (w_tex_flags & 4u) != 0u {
            // Direct RG tangent-space water normal map (e.g. MakeUp water_256_RG_8bit.png)
            let uv_a = fp * 0.14 + flow * 0.075;
            let uv_b = fp * 0.25 - flow.yx * 0.095;
            let s_a = textureSampleLevel(t_pack_water, s_pack_tex, uv_a, 0.0);
            let s_b = textureSampleLevel(t_pack_water, s_pack_tex, uv_b, 0.0);
            let n_a = s_a.rg * 2.0 - 1.0;
            let n_b = s_b.rg * 2.0 - 1.0;
            slope = (n_a * 0.62 + n_b * 0.38) * 0.34;
            wave_h = ((s_a.b + s_b.b) * 0.5 - 0.5) * 0.7;
            w1 = s_a.r;
            w2 = s_b.g;
        } else if mc_pack_water_is_raw_noise() {
            // Uncorrelated raw noise texture (BSL/Photon/Solas/Bliss/SDV `noisetex.png`):
            // Authentic low-frequency bilinear multi-octave wave heightmap (eliminates TV-static sparkle!)
            let uv0 = fp * vec2<f32>(0.015, 0.022) + flow * 0.011;
            let uv1 = fp * vec2<f32>(0.036, 0.028) - flow.yx * 0.016;
            let uv2 = fp * vec2<f32>(0.074, 0.082) + flow * 0.022;
            let w2_wt = 0.14 * short_wave;
            let eps0 = 0.0020;
            let eps1 = 0.0032;
            let eps2 = 0.0050;
            let h0 = textureSampleLevel(t_pack_water, s_pack_tex, uv0, 0.0).r * 0.58
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv1, 0.0).g * 0.28
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv2, 0.0).b * w2_wt;
            let hx = textureSampleLevel(t_pack_water, s_pack_tex, uv0 + vec2<f32>(eps0, 0.0), 0.0).r * 0.58
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv1 + vec2<f32>(eps1, 0.0), 0.0).g * 0.28
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv2 + vec2<f32>(eps2, 0.0), 0.0).b * w2_wt;
            let hz = textureSampleLevel(t_pack_water, s_pack_tex, uv0 + vec2<f32>(0.0, eps0), 0.0).r * 0.58
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv1 + vec2<f32>(0.0, eps1), 0.0).g * 0.28
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv2 + vec2<f32>(0.0, eps2), 0.0).b * w2_wt;
            slope = vec2<f32>(h0 - hx, h0 - hz) * 1.45;
            wave_h = (h0 - 0.5) * 1.1;
            w1 = h0;
            w2 = fract(h0 * 2.1 + 0.19);
        } else {
            // Smooth pre-baked wave heightmap (Complementary cloud-water.png) — 100% pure pack texture!
            let uv_a = fp * 0.14 + flow * 0.075;
            let uv_b = fp * 0.25 - flow.yx * 0.095;
            let eps = 0.010;
            let h0 = textureSampleLevel(t_pack_water, s_pack_tex, uv_a, 0.0).r * 0.62
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv_b, 0.0).g * 0.38;
            let hx = textureSampleLevel(t_pack_water, s_pack_tex, uv_a + vec2<f32>(eps, 0.0), 0.0).r * 0.62
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv_b + vec2<f32>(eps, 0.0), 0.0).g * 0.38;
            let hz = textureSampleLevel(t_pack_water, s_pack_tex, uv_a + vec2<f32>(0.0, eps), 0.0).r * 0.62
                   + textureSampleLevel(t_pack_water, s_pack_tex, uv_b + vec2<f32>(0.0, eps), 0.0).g * 0.38;
            slope = vec2<f32>(h0 - hx, h0 - hz) * 3.8;
            wave_h = (h0 - 0.5) * 0.9;
            w1 = h0;
            w2 = fract(h0 * 2.3 + 0.17);
        }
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
    // Quality-scaled live reflection of shaderpack sky & clouds:
    // Outer open ocean (`!allow_local`) caps at 2 steps (zero distant waste); playable water scales 0/2/4/6 by quality!
    let q_tier = mc_quality_tier();
    let refl_cloud_steps = select(
        select(0, 2, q_tier >= 2u),
        select(select(select(0, 2, q_tier == 1u), 4, q_tier == 2u), 6, q_tier >= 3u),
        allow_local,
    );
    var reflected = mc_sky_radiance_ex(vec3<f32>(ray.x, max(ray.y, 0.02), ray.z), refl_cloud_steps);
    let planar_alpha = clamp(planar_alpha_in, 0.0, 0.96);
    if planar_alpha > 0.001 {
        reflected = mix(reflected, planar_srgb, planar_alpha);
    }

    // 100% Pack-driven water optics from extracted GLSL `WATER_R/G/B`, `Water_Absorb_*`,
    // `WATER_COLOR`, `WATER_FOAM`, `WATER_SHARPNESS`, `WATER_STYLIZE_ABSORPTION`!
    let w_tint = clamp(cam.mc_pack_water.rgb, vec3<f32>(0.02, 0.05, 0.08), vec3<f32>(1.0, 1.0, 1.0));
    let w_clarity = clamp(cam.mc_pack_water.w, 0.30, 2.0);
    let w_foam = clamp(cam.mc_pack_water2.x, 0.0, 1.5);
    let w_sharp = clamp(cam.mc_pack_water2.y, 0.40, 2.0);
    let w_stylize = clamp(cam.mc_pack_water2.z, 0.0, 1.0);

    // Optional stylized tile/blocky wave modulation ONLY when pack enables WATER_NOISE / WATER_STYLIZE_ABSORPTION
    var style_mod = 1.0;
    if w_stylize > 0.05 {
        let cell_w = floor(p * 3.5 + flow * 0.35);
        let blk = sky_hash(cell_w);
        style_mod = mix(1.0, 0.80 + 0.40 * blk, w_stylize * 0.75 * far_damp);
    }

    let shallow_day_raw = clamp(w_tint * (0.50 + 0.28 * w_clarity), vec3<f32>(0.035, 0.095, 0.14), vec3<f32>(0.65, 0.85, 0.92));
    let deep_day_raw = clamp(w_tint * (0.28 + 0.16 * w_clarity), vec3<f32>(0.022, 0.058, 0.105), vec3<f32>(0.32, 0.48, 0.62));
    // Built-in Classic DIY water (matches RedShift-5D 1.1.0 emerald-turquoise river & sea palette!)
    let shallow_day = select(shallow_day_raw, vec3<f32>(0.055, 0.34, 0.39), use_classic);
    let deep_day = select(deep_day_raw, vec3<f32>(0.015, 0.135, 0.22), use_classic);
    let shallow_night = shallow_day * 0.22 + cam.mc_pack_night.rgb * 0.14;
    let deep_night = deep_day * 0.26 + cam.mc_pack_night.rgb * 0.10;
    let spec_sharp = mix(140.0, 440.0, clamp((w_sharp - 0.4) / 1.5, 0.0, 1.0));
    let spec_gain = 0.95 + w_sharp * 0.45;
    var body = mix(
        mix(shallow_night, shallow_day, daylight),
        mix(deep_night, deep_day, daylight),
        deep,
    ) * style_mod;
    body = mix(body, body * vec3<f32>(1.15, 0.78, 0.62) + cam.mc_pack_dusk.rgb * 0.03, twilight * 0.55 * (1.0 - rain_wet * 0.75));
    // Cool, moody overcast water absorption during Rain / Storm
    body = mix(body, body * vec3<f32>(0.52, 0.58, 0.68), clamp(rain_wet * 0.95, 0.0, 0.82));

    // Subtle pack-driven subsurface crest highlight (derived from the pack's own water texture,
    // with NO universal glowing turquoise spiderweb caustic overlay!)
    body += w_tint * 0.11 * max(wave_h * far_damp, -0.25) * (0.25 + 0.75 * daylight) * w_clarity * (1.0 - rain_wet * 0.70);

    // Shallow seabed sunlight refraction: restored dual-layer classic caustics when DIY classic
    // water is toggled ON, or pack-texture-driven caustics otherwise.
    // Match 1.1.0 look: crisp Voronoi caustics near the camera/foreground, fading smoothly out
    // into clean deep reflective water in the mid-far distance and at low grazing angles.
    var caustics = vec3<f32>(0.0);
    if use_classic {
        if caustic_mult > 0.01 {
            let ndotv_c = clamp(dot(n, view), 0.0, 1.0);
            let caustic_dist = 1.0 - smoothstep(10.0, 30.0, distance_eye);
            let caustic_angle = smoothstep(0.24, 0.68, ndotv_c);
            let near_caustic = caustic_dist * caustic_angle;
            if near_caustic > 0.004 {
                let refr = refract(-view, n, 1.0 / 1.333);
                let bed = p + refr.xz * (0.16 + 0.44 * deep) / max(-refr.y, 0.24);
                let c1 = sky_noise(bed * 3.6 + flow * 0.85);
                let c2 = sky_noise(bed * 5.8 - flow.yx * 1.15);
                let caustic_web = pow(clamp(1.0 - abs(c1 - c2) * 3.9, 0.0, 1.0), 2.35);
                let depth_keep = 1.0 - deep * 0.42;
                let caustic_col = mix(vec3<f32>(0.08, 0.42, 0.46), vec3<f32>(0.24, 0.92, 0.88), 0.72);
                caustics = caustic_col * caustic_web * caustic_mult * 1.15 * depth_keep * near_caustic
                    * (0.18 + 0.82 * daylight) * (1.0 - rain_wet * 0.50);
            }
        }
    } else if deep < 0.92 && caustic_mult > 0.01 && (w_tex_flags & 2u) != 0u {
        let refr = refract(-view, n, 1.0 / 1.333);
        let bed = (p + refr.xz * (0.14 + 0.48 * deep) / max(-refr.y, 0.26)) * wave_freq;
        let ct = textureSampleLevel(t_pack_water, s_pack_tex, bed * 0.18 + flow * 0.06, 0.0);
        let c_val = smoothstep(0.55, 0.92, max(ct.r, ct.g));
        caustics = w_tint * 0.28 * c_val * min(caustic_mult, 1.0) * (1.0 - deep)
            * (0.15 + 0.85 * daylight) * max(1.0 - rain_wet * 1.35, 0.0);
    }

    // Physical Schlick Fresnel reflection (clear water shows more body tint; deep glassy water mirrors more sky)
    const R0: f32 = 0.02;
    let ndotv = clamp(dot(n, view), 0.0, 1.0);
    let fresnel = R0 + (1.0 - R0) * pow(1.0 - ndotv, mix(3.8, 5.2, clamp(w_clarity * 0.5, 0.0, 1.0)));
    let refl_mix = clamp(
        fresnel * (0.68 + 0.26 * min(reflect_boost, 1.7)) + planar_alpha * 0.22 * min(reflect_boost, 1.5),
        0.04,
        mix(0.92, 0.80, clamp((w_clarity - 0.8) * 0.5, 0.0, 1.0)),
    );
    var rgb = mix((body + caustics) * tint, reflected, refl_mix);

    // Crisp Sun & Moon glitter path stretching seamlessly across map & horizon waves (blocked by overcast rain/storm)
    let true_sun = normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0));
    let moon_dir = -true_sun;
    if cam.mc_sun_pos.w > -0.06 {
        let s_spec = max(0.0, dot(true_sun, ray));
        let s_col = mix(cam.mc_pack_dusk.rgb, cam.mc_light_col.rgb, daylight);
        let vis = smoothstep(-0.06, 0.05, cam.mc_sun_pos.w) * max(1.0 - rain_wet * 1.45, 0.0);
        rgb += s_col * vis * (0.20 * pow(s_spec, 34.0) + spec_gain * pow(s_spec, spec_sharp));
    }
    if daylight < 0.75 {
        let m_spec = max(0.0, dot(moon_dir, ray));
        let m_vis = (1.0 - daylight) * max(1.0 - rain_wet * 1.45, 0.0);
        rgb += vec3<f32>(0.68, 0.80, 1.0) * m_vis * (0.14 * pow(m_spec, 30.0) + 0.68 * pow(m_spec, 210.0));
    }
    if flash > 0.01 {
        rgb += vec3<f32>(0.55, 0.70, 1.0) * flash * 0.36;
    }

    // Wave-crest whitecaps & ship wakes; when DIY classic water is ON, restore classic coastal surf foam too.
    let shore_foam = select(
        0.0,
        smoothstep(0.24 + w_foam * 0.16, 0.0, organic_shore) * (0.26 + 0.28 * sin(t * 2.2 + organic_shore * 9.0 + w1 * 5.0)),
        use_classic,
    );
    let crest_foam = smoothstep(0.28, 0.56, wave_h * w_sharp) * max(w_foam - 0.45, 0.0) * 0.22;
    let foam_amt = clamp(max(froth, shore_foam * (0.18 + 0.45 * w_foam) + crest_foam), 0.0, 0.85);
    let foam_col = mix(vec3<f32>(0.10, 0.14, 0.22), vec3<f32>(0.88, 0.95, 1.0), daylight);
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
        var ripple_off: vec2<f32>;
        if (mc_pack_tex_flags() & 2u) != 0u {
            let r_scale = select(0.14, 0.020, mc_pack_water_is_raw_noise());
            let r_flow = select(0.075, 0.012, mc_pack_water_is_raw_noise());
            let s_r = textureSampleLevel(t_pack_water, s_pack_tex, fp * r_scale + flow * r_flow, 0.0);
            ripple_off = (s_r.rg - 0.5) * 0.18 * max(cam.mc_water.y, 0.15);
        } else {
            let w1 = sky_noise(fp * vec2<f32>(2.4, 3.6) + flow);
            let swell = dot(fp, vec2<f32>(3.2, 6.4)) - 1.95 * wt + w1 * 3.1;
            ripple_off = vec2<f32>(0.044, 0.070) * cos(swell) * max(cam.mc_water.y, 0.15);
        }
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
    let dist_ripple_damp = 1.0 - smoothstep(28.0, 95.0, distance_eye) * 0.65;
    slope *= (0.60 + 0.40 * detail) * (0.8 + 0.2 * deep) * dist_ripple_damp;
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
    let warp_u = (sky_noise(vec2<f32>(u1 * 0.75 + 4.2, p.y * 0.50 - 1.9)) - 0.5) * 0.65;
    let uv_col = vec2<f32>(u1 + warp_u, p.y * 0.62);
    // Sharp vertical rock flutes & micro-fissures (aligned with RA2 hand-painted vertical cracks)
    let flute = smoothstep(0.03, 0.28, abs(sky_fbm2(vec2<f32>(uv_col.x * 3.1 + 7.1, uv_col.y * 0.82)) * 2.0 - 1.0));
    // Subtle cross-strata sedimentary fracture lines
    let strata = smoothstep(0.04, 0.24, abs(sky_noise(vec2<f32>(u1 * 1.65, p.y * 3.1 + warp_u * 0.9)) * 2.0 - 1.0));
    // Crisp sub-texel mineral rock grain (eliminates low-res mosaic look in first-person closeups!)
    let grain = (sky_fbm2(vec2<f32>(u1 * 6.5 + u2 * 2.4, p.y * 3.8)) - 0.5) * 0.34
        + (sky_noise(vec2<f32>(u1 * 18.0 - u2 * 11.0, p.y * 12.0)) - 0.5) * 0.16;
    return clamp(0.56 + grain - (1.0 - flute) * 0.34 - (1.0 - strata) * 0.14, 0.0, 1.0);
}

// Directly sample the current map's REAL RA2 clear ground tile (`TileKey(0,0,0)` inside `t_terrain`)
// using seamless mirror-folded UV strictly inside the safe opaque diamond (`|dx|/30 + |dy|/15 <= 0.87`)
// so outer terrain uses the EXACT SAME ground texture grain & palette as playable inner terrain!
fn sample_outer_ra2_ground(p: vec2<f32>, center_uv: vec2<f32>) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(t_terrain));
    let tu = abs(fract(p.x * 0.5 + p.y * 0.5) * 2.0 - 1.0) - 0.5;
    let tv = abs(fract(p.x * 0.5 - p.y * 0.5) * 2.0 - 1.0) - 0.5;
    let off = vec2<f32>(tu * 26.0, tv * 13.0) / max(dims, vec2<f32>(64.0));
    return textureSampleLevel(t_terrain, s_terrain, center_uv + off, 0.0).rgb;
}

// Seamless 3D Procedural Noise Outer-Map Terrain Fragment Shader (`in.water.x < -0.5`):
// Anchors the near-to-mid outer landscape directly to the current map's REAL `t_terrain` RA2 ground
// texture & exact color palette (eliminating inside-vs-outside color/style seams!), transitions
// Urban borders through realistic city outskirts (asphalt streets/sidewalks/courtyards -> greenbelt
// -> grassy hills), and matches playable coastal shallow-to-deep water gradients seamlessly!
fn outer_terrain_land_3d(
    world_pos: vec3<f32>,
    base_n: vec3<f32>,
    dist_out: f32,
    rel_h: f32,
    road_w: f32,
    biome_rgb: vec3<f32>,
    clear_uv: vec2<f32>,
    map_tint: vec3<f32>,
    shadow_occ: f32,
    mc_on: bool,
) -> vec3<f32> {
    let p = world_pos.xz;
    let is_snow = cam.sky_params.w == 1.0;
    let is_desert = cam.sky_params.w == 2.0;
    let is_urban = cam.sky_params.w == 3.0;
    let is_lunar = cam.sky_params.w == 4.0;
    let dist_eye = length(cam.water_eye.xyz - world_pos);
    let close_detail = 1.0 - smoothstep(14.0, 68.0, dist_eye);
    let mid_detail = 1.0 - smoothstep(32.0, 175.0, dist_eye);

    let has_atlas = clear_uv.x > 0.0001 || clear_uv.y > 0.0001;
    let ra2_tile = select(biome_rgb, sample_outer_ra2_ground(p, clear_uv), has_atlas);
    // Right outside the map border (`0..14` cells), stay 100% locked to the real RA2 tile texture &
    // exact luminance so there is ZERO visible seam between playable ground and outer ground!
    let macro_in = smoothstep(2.5, 22.0, dist_out);
    let far_biome_w = smoothstep(10.0, 38.0, dist_out);

    let macro_n = sky_fbm(p * 0.055 + vec2<f32>(3.1, -5.7));
    let clump_n = sky_fbm(p * 0.32 + vec2<f32>(-4.2, 7.9));
    let turf_n = sky_fbm(p * 2.15 + vec2<f32>(1.7, 2.3));
    let blade_n = sky_noise(p * 10.5 + vec2<f32>(6.4, -3.8));

    // Directly use the real RA2 inner land texture (`t_terrain`) across outer terrain
    // so inside and outside match 1:1 in material feel & color (no mismatched procedural ground!).
    var albedo = ra2_tile;
    let slope_rock = smoothstep(0.955, 0.78, base_n.y);
    let cliff_strata = sin(world_pos.y * 10.5 + macro_n * 4.8 + clump_n * 2.6) * 0.16;
    let cliff_vert = sky_fbm(vec2<f32>(p.x * 1.65 - p.y * 1.35, world_pos.y * 0.82));

    if is_snow {
        let alpine_granite = vec3<f32>(0.34, 0.39, 0.46) * (0.76 + 0.40 * cliff_vert + cliff_strata);
        albedo = mix(albedo, alpine_granite, slope_rock * 0.88);
    } else if is_desert {
        let sandstone = vec3<f32>(0.56, 0.36, 0.19) * (0.78 + 0.38 * cliff_vert + cliff_strata);
        albedo = mix(albedo, sandstone, slope_rock * 0.90);
    } else if is_urban {
        let slate_cliff = vec3<f32>(0.32, 0.33, 0.35) * (0.74 + 0.42 * cliff_vert + cliff_strata);
        albedo = mix(albedo, slate_cliff, slope_rock * 0.90);
    } else if is_lunar {
        let dark_basalt = ra2_tile * 0.44 * (0.76 + 0.40 * cliff_vert + cliff_strata);
        albedo = mix(albedo, dark_basalt, slope_rock * 0.88);
    } else {
        let ochre_cliff = vec3<f32>(0.46, 0.30, 0.16) * (0.76 + 0.44 * cliff_vert + cliff_strata);
        albedo = mix(albedo, ochre_cliff, slope_rock * 0.90);
    }
    if road_w > 0.10 && !is_lunar && dist_out < 4.5 {
        let shoulder_fade = (1.0 - smoothstep(0.6, 3.2 + (clump_n - 0.5) * 1.4, dist_out))
            * smoothstep(0.32, 0.72, road_w)
            * (1.0 - slope_rock);
        let warm_gravel = mix(ra2_tile, vec3<f32>(0.50, 0.48, 0.43) * (0.86 + 0.24 * turf_n), 0.55);
        albedo = mix(albedo, warm_gravel, shoulder_fade * 0.65);
    }
    albedo = clamp(albedo, vec3<f32>(0.04), vec3<f32>(0.96)) * map_tint;

    // Unified material pipeline matching `fs_terrain` 1:1 (identical normal map, micro_ao,
    // specular & shininess for grass, sand, concrete, and snow right across the border!).
    let grass_m = mc_grass_mask(albedo);
    let snow_m = select(0.0, smoothstep(0.55, 0.80, dot(albedo, vec3<f32>(0.33, 0.34, 0.33))), is_snow);
    let sand_m = smoothstep(0.06, 0.22, albedo.r - albedo.b)
        * (1.0 - grass_m)
        * smoothstep(0.38, 0.62, albedo.r)
        * (1.0 - snow_m);
    let slope_m = smoothstep(0.975, 0.80, base_n.y);
    let relief_str = select(0.0, cam.mc_wonders.w, mc_on);
    let hd_fade = (1.0 - smoothstep(14.0, 46.0, dist_eye)) * select(0.0, 1.0, mc_on);
    let rel_gain = clamp(0.65 + relief_str * 0.55, 0.45, 1.55) * hd_fade;

    let eps_g = 0.065;
    let hc = mc_ground_normal_height(p, grass_m, sand_m, snow_m, slope_m);
    let hx_g = mc_ground_normal_height(p + vec2<f32>(eps_g, 0.0), grass_m, sand_m, snow_m, slope_m);
    let hz_g = mc_ground_normal_height(p + vec2<f32>(0.0, eps_g), grass_m, sand_m, snow_m, slope_m);
    let bump_g = mix(0.11, 0.24, slope_m) * rel_gain;
    let gx = clamp((hx_g - hc) * bump_g / eps_g, -0.52, 0.52);
    let gz = clamp((hz_g - hc) * bump_g / eps_g, -0.52, 0.52);
    let micro_ao = clamp(1.0 + hc * mix(0.16, 0.26, slope_m) * hd_fade, 0.84, 1.14);
    albedo = clamp(albedo * micro_ao, vec3<f32>(0.0), vec3<f32>(1.0));

    // Gently layer macro hill normal modulation further outside so distant hills stay crisp
    let eps_m = 0.70;
    let h0 = sky_fbm2(p * 0.11 + vec2<f32>(3.1, -5.7));
    let hx = sky_fbm2((p + vec2<f32>(eps_m, 0.0)) * 0.11 + vec2<f32>(3.1, -5.7));
    let hz = sky_fbm2((p + vec2<f32>(0.0, eps_m)) * 0.11 + vec2<f32>(3.1, -5.7));
    let bump_m = select(0.28, 0.14, is_urban) * (0.35 + 0.65 * mid_detail) * macro_in;
    let cliff_rib = (sky_noise(vec2<f32>(p.x * 2.1 - p.y * 1.7 + macro_n * 2.0, world_pos.y * 1.85)) - 0.5) * 0.32 * slope_rock;
    let n = normalize(base_n + vec3<f32>(
        -gx + (h0 - hx) * bump_m / eps_m + cliff_rib,
        0.0,
        -gz + (h0 - hz) * bump_m / eps_m - cliff_rib * 0.7,
    ));

    let terrain_spec = 0.05 + sand_m * 0.06 + snow_m * 0.12 + (1.0 - grass_m - sand_m - snow_m) * 0.04 + slope_rock * 0.04;
    let terrain_shininess = mix(24.0, 48.0, max(snow_m, sand_m * 0.7));
    if mc_on {
        return mc_relight(albedo, world_pos, n, shadow_occ, terrain_spec, terrain_shininess, true, 2u);
    }
    return shade_surface_style(albedo, n, cam.params.x, cam.params.y, true)
        * (vec3<f32>(1.0) - vec3<f32>(0.32, 0.29, 0.23) * clamp(user_shadow_strength() / 0.72, 0.25, 1.55) * shadow_occ);
}

@fragment
fn fs_outer_terrain(in: TerrainVertexOut) -> @location(0) vec4<f32> {
    let world_pos = vec3<f32>(in.world_xz.x, in.world_y, in.world_xz.y);
    let water_raw = max(in.uv.x, 0.0);
    let road_w = clamp(-in.uv.x, 0.0, 1.0);
    // Centered cleanly around 0.50 so the outer coastline aligns to the EXACT pixel of playable shoreline!
    let water_w = smoothstep(0.36, 0.64, water_raw);
    let rel_h = in.uv.y;
    let dist_out = in.water.y;
    // Unpack exact continuous distance-to-shore from `water.x = -1.0 - shore_dist`!
    let shore_dist = max(-1.0 - in.water.x, 0.0);
    // In planar water reflection pass, clip outer water, below-waterline geometry, AND terrain
    // backfaces (e.g. undersides of elevated flat plateaus viewed from the mirrored underground camera!).
    if cam.water_params.y > 0.5 {
        let mir_eye = vec3<f32>(cam.water_eye.x, 2.0 * cam.water_params.x - cam.water_eye.y, cam.water_eye.z);
        if water_w > 0.55 || in.world_y < cam.water_params.x + 0.015 || dot(normalize(in.normal), mir_eye - world_pos) <= 0.02 {
            discard;
        }
    }
    let mc_on = cam.mc_fx.w > 0.5;
    let base_n = normalize(in.normal);
    let to_pos = world_pos - cam.water_eye.xyz;
    let dist_eye = max(length(to_pos), 0.001);
    let ray = to_pos / dist_eye;
    let horiz_ray = normalize(vec3<f32>(ray.x, max(abs(ray.y) * 0.08, 0.018), ray.z));
    // Live baked RA2 map `[Lighting]` tint packed into `sunlight.params` so outer terrain matches
    // night maps, dusk maps, and Ion Storm lighting 1:1 with playable inner terrain!
    let map_tint = select(vec3<f32>(1.0), sunlight.params.rgb, sunlight.params.w > 0.5);
    // Only playable-border cliffs/buildings can genuinely cast sun shadows onto the nearby
    // outer skirt (`dist_out <= 14`); fading out farther out prevents any shadow-frustum edge
    // artifacts on distant dunes while `fs_shadow_terrain` discards invisible skirt cells.
    let outer_occ = sample_sun_shadow(in.sun_clip, in.clip_pos.xy, 0.00018, 1.0)
        * (1.0 - smoothstep(6.0, 14.0, dist_out));
    let horiz_sky = select(
        sky_radiance(horiz_ray) * mix(vec3<f32>(1.0), map_tint, 0.85),
        mc_sky_radiance_ex(horiz_ray, 2),
        mc_on,
    );

    var land_col = vec3<f32>(0.0);
    if water_w < 0.995 {
        land_col = outer_terrain_land_3d(world_pos, base_n, dist_out, rel_h, road_w, in.tint, in.fallback_uv, map_tint, outer_occ, mc_on);
        // Natural sandy/pebble beach shore rim wherever outer terrain meets ocean water
        let shore_band = smoothstep(0.04, 0.28, water_raw) * (1.0 - smoothstep(0.45, 0.80, water_raw)) * smoothstep(2.0, 12.0, dist_out);
        if shore_band > 0.01 && cam.sky_params.w != 4.0 {
            let beach_tone = select(vec3<f32>(0.68, 0.61, 0.45), vec3<f32>(0.76, 0.82, 0.88), cam.sky_params.w == 1.0) * map_tint;
            let beach_lit = select(
                shade_surface_style(beach_tone, base_n, cam.params.x, cam.params.y, true)
                    * (vec3<f32>(1.0) - vec3<f32>(0.32, 0.29, 0.23) * clamp(user_shadow_strength() / 0.72, 0.25, 1.55) * outer_occ),
                mc_relight(beach_tone, world_pos, base_n, outer_occ, 0.08, 32.0, true, 2u),
                mc_on,
            );
            land_col = mix(land_col, beach_lit, shore_band * 0.72);
        }
    }
    var ocean_col = vec3<f32>(0.0);
    if water_w > 0.005 {
        if mc_on {
            ocean_col = mc_water_surface_core(world_pos, shore_dist, map_tint, false, vec3<f32>(0.0), 0.0).color;
        } else {
            // Match `fs_terrain`'s exact native water palette residual grain so vanilla outer sea
            // joins playable water seamlessly without a hue/brightness cut at the map edge!
            let w_mean = select(vec3<f32>(66.0, 68.0, 89.0), vec3<f32>(57.0, 59.0, 83.0), cam.sky_params.w == 3.0) / 255.0;
            let outer_grain = clamp(in.tint - w_mean, vec3<f32>(-0.085), vec3<f32>(0.085)) * 0.67;
            ocean_col = water_surface(world_pos, shore_dist, map_tint, outer_grain).color;
        }
    }
    var col = mix(land_col, ocean_col, water_w);
    let is_lunar = cam.sky_params.w == 4.0;
    if !is_lunar {
        col = mc_aerial_fog(world_pos, col);
        // Smoothly dissolve the outermost rim into horizon haze
        let far_fade = smoothstep(78.0, 178.0, dist_out);
        col = mix(col, horiz_sky, far_fade);
    } else {
        // Lunar vacuum: zero atmospheric blue haze — distant basalt crater rim fades into black space!
        let far_fade = smoothstep(125.0, 178.0, dist_out);
        col = mix(col, vec3<f32>(0.008, 0.010, 0.016), far_fade);
    }
    return vec4<f32>(out_scene_rgb(col), 1.0);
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
    // Clip underwater, water-plane, AND back-facing elevated plateau tops during the planar
    // reflection pass! Because terrain uses `cull_mode: None`, without this mirrored-eye backface
    // test flat horizontal snow/grass plateaus above a cliff render their sunlit undersides into
    // `water_mirror`, creating a fake bright stepped staircase sheet extending cells into the sea.
    if cam.water_params.y > 0.5 {
        let mir_eye = vec3<f32>(cam.water_eye.x, 2.0 * cam.water_params.x - cam.water_eye.y, cam.water_eye.z);
        if is_water || in.world_y < cam.water_params.x + 0.015 || dot(normalize(in.normal), mir_eye - world_pos_pre) <= 0.02 {
            discard;
        }
    }
    let in_refl_pass = cam.water_params.y > 0.5;
    let q_tier_t = mc_quality_tier();
    // Skip expensive micro-relief & 8-step cliff POM inside the rippling 1024x576 planar water mirror!
    let relief_str = select(0.0, cam.mc_wonders.w, cam.mc_fx.w > 0.5 && !in_refl_pass);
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
    let hd_fade = (1.0 - smoothstep(14.0, 46.0, dist_eye_t)) * select(0.0, 1.0, cam.mc_fx.w > 0.5 && !in_refl_pass);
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

            if pom_fade > 0.05 && q_tier_t >= 1u {
                let num_steps = select(select(4, 6, q_tier_t == 2u), 8, q_tier_t >= 3u);
                let d_layer = 1.0 / f32(num_steps);
                let d_tb = step_tb * d_layer;
                for (var si = 0; si < 8; si = si + 1) {
                    if si >= num_steps { break; }
                    let s_uv = in.uv - clamp(uv_per_t * cur_tb.x + uv_per_b * cur_tb.y, vec2<f32>(-0.0055), vec2<f32>(0.0055));
                    let s_p = world_pos - c_tan * cur_tb.x - c_bitan * cur_tb.y;
                    let s_rgb = mc_safe_terrain_sample(s_uv, rgb);
                    let h_tmp = mc_cliff_tmp_height(s_rgb);
                    let h_mic = sky_noise(vec2<f32>(s_p.x * 3.1 - s_p.z * 2.4, s_p.y * 1.6));
                    cur_h = mix(h_mic, h_tmp * 0.72 + h_mic * 0.28, tmp_trust);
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
            if pom_fade > 0.08 && s_n > 0.08 && q_tier_t >= 2u {
                let s_t = dot(sun_w, c_tan);
                let s_b = dot(sun_w, c_bitan);
                let s_step = vec2<f32>(s_t, s_b) * (0.042 / max(s_n, 0.38));
                var sh_occ = 0.0;
                for (var k = 1; k <= 4; k = k + 1) {
                    let fk = f32(k);
                    let k_tb = s_step * fk;
                    let k_uv = hit_uv + clamp(uv_per_t * k_tb.x + uv_per_b * k_tb.y, vec2<f32>(-0.0040), vec2<f32>(0.0040));
                    let k_p = hit_p + c_tan * k_tb.x + c_bitan * k_tb.y;
                    let kh_tmp = mc_cliff_tmp_height(mc_safe_terrain_sample(k_uv, pom_rgb));
                    let kh_mic = sky_noise(vec2<f32>(k_p.x * 3.1 - k_p.z * 2.4, k_p.y * 1.6));
                    let kh = mix(kh_mic, kh_tmp * 0.62 + kh_mic * 0.38, tmp_trust);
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

        // Crisp MC-shaderpack rain puddles / wet ground water reflection ("雨天地面水反")
        // Disabled on Snow maps (where Rain precipitates as Snow) and Lunar maps.
        let wet = select(cam.mc_fx.y, 0.0, cam.sky_params.w == 1.0 || cam.sky_params.w == 4.0);
        let puddle_str = cam.mc_fog.z;
        if wet > 0.02 && puddle_str > 0.01 {
            let eye_dir = normalize(cam.water_eye.xyz - world_pos);
            let flat_mask = smoothstep(0.86, 0.96, base_n.y);
            let p_n1 = sky_fbm(in.world_xz * 0.36 + vec2<f32>(2.1, 7.3));
            let p_n2 = sky_noise(in.world_xz * 1.25 - vec2<f32>(5.4, 1.9));
            let puddle_field = p_n1 * 0.72 + p_n2 * 0.28;
            // Urban roads/concrete collect wider crisp puddles than soil/grass
            let puddle_lo = select(0.51, 0.45, cam.sky_params.w == 3.0);
            let puddle = smoothstep(puddle_lo, puddle_lo + 0.09, puddle_field) * flat_mask * wet * puddle_str;
            let damp_rim = smoothstep(puddle_lo - 0.10, puddle_lo + 0.02, puddle_field) * flat_mask * wet;
            ground *= 1.0 - wet * 0.16 - damp_rim * 0.12;
            let wet_h = normalize(normalize(cam.sun_dir.xyz) + eye_dir);
            let wet_sheen = pow(max(dot(n, wet_h), 0.0), 64.0) * wet * 0.18;
            ground += cam.mc_light_col.rgb * wet_sheen;

            if puddle > 0.01 && q_tier_t >= 1u {
                let d_eye = length(cam.water_eye.xyz - world_pos);
                let det = 1.0 - smoothstep(10.0, 48.0, d_eye);
                var rip = mc_raindrop_ripple(in.world_xz, cam.sky_params.x, wet, det) * 0.18;
                // Subtle real shaderpack water normal micro-shimmer on puddles
                if (mc_pack_tex_flags() & 2u) != 0u {
                    let pt = textureSampleLevel(t_pack_water, s_pack_tex, in.world_xz * 0.22 + vec2<f32>(cam.sky_params.x * 0.04, -cam.sky_params.x * 0.03), 0.0).rg - 0.5;
                    rip += pt * (0.045 * det);
                }
                let pn = normalize(vec3<f32>(-rip.x, 1.0, -rip.y));
                let refl_ray = reflect(-eye_dir, pn);
                // Fast analytical sky + overcast/cloud-deck tint (avoids full 6-step volumetric cloud
                // raymarch per ground pixel in Storm Rain, saving ~5-6 ms/frame with virtually identical puddles!)
                var env_refl = mc_sky_radiance_ex(vec3<f32>(refl_ray.x, max(refl_ray.y, 0.03), refl_ray.z), 0);
                let cloud_n = mc_pack_cloud_fast(refl_ray.xz * 1.45 + vec2<f32>(cam.sky_params.x * 0.03, 0.0));
                let overcast_col = mix(vec3<f32>(0.10, 0.14, 0.22), vec3<f32>(0.36, 0.42, 0.52), cam.mc_sky.y);
                env_refl = mix(env_refl, overcast_col * (0.85 + 0.30 * cloud_n), clamp(wet * 0.72, 0.0, 0.78));
                // Real planar building/unit/fireball water reflection inside flat low-ground rain puddles!
                if cam.water_params.w > 0.5 && abs(in.world_y - cam.water_params.x) < 0.38 {
                    let p_clip = cam.view_proj * vec4<f32>(world_pos, 1.0);
                    let p_uv = p_clip.xy / max(0.001, p_clip.w) * vec2<f32>(0.5, -0.5) + 0.5 + rip * vec2<f32>(0.025, 0.055);
                    let p_mir = textureSampleLevel(water_mirror, mirror_sampler, p_uv, 0.0);
                    let p_fade = smoothstep(0.0, 0.03, min(min(p_uv.x, p_uv.y), 1.0 - max(p_uv.x, p_uv.y)));
                    env_refl = mix(env_refl, srgb_encode(p_mir.rgb), clamp(p_mir.a * p_fade * 0.85, 0.0, 0.85));
                }
                let fresnel = 0.22 + 0.78 * pow(1.0 - clamp(dot(pn, eye_dir), 0.0, 1.0), 3.6);
                let puddle_bed = ground * 0.56;
                var puddle_col = mix(puddle_bed, env_refl * 1.08, clamp(fresnel * (0.68 + 0.28 * puddle_str), 0.24, 0.90));
                let s_dot = max(dot(normalize(cam.mc_sun_pos.xyz + vec3<f32>(0.0, 0.0001, 0.0)), refl_ray), 0.0);
                puddle_col += cam.mc_light_col.rgb * pow(s_dot, 140.0) * 0.95 * smoothstep(-0.04, 0.06, cam.mc_sun_pos.w);
                puddle_col += vec3<f32>(0.48, 0.64, 0.98) * cam.mc_fx.z * 0.32;
                ground = mix(ground, puddle_col, clamp(puddle * 0.88, 0.0, 0.88));
            }
        }
    } else {
        ground = styled * (vec3<f32>(1.0) - vec3<f32>(0.32,0.29,0.23) * clamp(user_shadow_strength() / 0.72, 0.25, 1.55) * occlusion);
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
    // Clean subtle playable boundary line separating wall-inside vs wall-outside
    // (drawn right along `field.z` = bilinear playfield edge distance so it stays smooth everywhere!).
    let border_band = exp(-pow((field.z - 0.74) / 0.065, 2.0)) * select(0.0, 1.0, cam.fog_info.z != 0.0);
    let wall_line_col = select(vec3<f32>(0.96, 0.86, 0.52), vec3<f32>(0.36, 0.72, 0.96), cam.sky_params.w == 1.0);
    let final_with_line = mix(final_rgb, wall_line_col, border_band * 0.48);
    return vec4<f32>(out_scene_rgb(final_with_line), out_alpha);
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
        let sp = select(0.24, 0.58, kind == 3u || kind == 4u);
        let sh = select(32.0, 68.0, kind == 3u || kind == 4u);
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
        lit *= vec3<f32>(1.0) - vec3<f32>(0.28, 0.26, 0.22) * clamp(user_shadow_strength() / 0.72, 0.25, 1.55) * vox_occ;
    }
    var alpha = in.tint_alpha.a;

    // Clean first-person roof/hatch cutout (slice_params.w ~= 3.0),
    // waterline clip for swimming / wading units (slice_params.w ~= 2.0),
    // dedicated Superweapon excited orb materials (slice_params.w < -15.0):
    //   -20.0 = Iron Curtain molten crimson-red sphere
    //   -21.0 = Weather Control ionized yellow-green excited spheres
    // full-coverage Tesla Reactor (NAPOWR) glowing central sphere (slice_params.w < -5.0), and
    // holographic / welding scanline construction & selling slice (w ~= +/-1.0)
    if in.slice_params.w < -15.0 {
        let charge = clamp(in.slice_params.x, 0.0, 1.0);
        if charge > 0.01 && !team_pixel {
            let eye_v = normalize(cam.water_eye.xyz - in.world_pos);
            let fres = pow(1.0 - clamp(abs(dot(n, eye_v)), 0.0, 1.0), 1.85);
            let t_sw = cam.sky_params.x;
            let sw1 = sky_fbm(in.world_pos.xz * 4.2 + vec2<f32>(t_sw * 0.9, in.world_pos.y * 3.1 - t_sw * 1.4));
            let sw2 = sky_fbm(in.world_pos.xy * 5.8 - vec2<f32>(t_sw * 1.3, in.world_pos.z * 3.8));
            let hdr_mul = select(1.12, 1.55, cam.mc_fx.w > 0.5);
            if in.slice_params.w > -20.5 {
                // Iron Curtain (NAIRON) glowing molten crimson-red orb!
                let pulse = 0.88 + 0.12 * sin(t_sw * 5.2 + in.world_pos.y * 4.5);
                let veins = smoothstep(0.42, 0.78, sw1 * 0.6 + sw2 * 0.4);
                let base_red = mix(vec3<f32>(0.76, 0.025, 0.018), vec3<f32>(1.00, 0.14, 0.06), veins);
                let hot_rim = vec3<f32>(1.00, 0.62, 0.46) * (fres * 0.72 + veins * 0.25);
                let orb_col = (base_red + hot_rim) * pulse * hdr_mul;
                lit = mix(lit, orb_col, clamp(charge * 0.94, 0.0, 0.96));
            } else {
                // Weather Control Device (GAWEAT) ionized cyan-green (青绿) excited spheres!
                let pulse = 0.86 + 0.14 * sin(t_sw * 7.8 + in.world_pos.x * 3.5 + in.world_pos.z * 3.5);
                let crackle = smoothstep(0.50, 0.84, sw2);
                let base_cg = mix(vec3<f32>(0.07, 0.86, 0.44), vec3<f32>(0.30, 1.00, 0.62), clamp(sw1 * 0.72 + 0.28, 0.0, 1.0));
                let spark_rim = vec3<f32>(0.72, 1.00, 0.90) * (fres * 0.68 + crackle * 0.56);
                let orb_col = (base_cg + spark_rim) * pulse * hdr_mul;
                lit = mix(lit, orb_col, clamp(charge * 0.94, 0.0, 0.96));
            }
        }
    } else if in.slice_params.w < -5.0 {
        // Full 360-degree uniform electric-cyan glow over the ENTIRE central sphere of NAPOWR
        // (covers both bright and dark baked voxel faces seamlessly so there are ZERO white/black patches!).
        let sp_ctr = in.slice_params.xyz;
        let to_sp = in.world_pos - sp_ctr;
        let d_sp = length(to_sp);
        let orb_mask = (1.0 - smoothstep(0.50, 0.58, d_sp))
            * smoothstep(-0.46, -0.34, to_sp.y);
        if orb_mask > 0.01 && !team_pixel {
            let eye_v = normalize(cam.water_eye.xyz - in.world_pos);
            let fres = pow(1.0 - clamp(abs(dot(n, eye_v)), 0.0, 1.0), 2.0);
            let pulse = 0.92 + 0.08 * sin(cam.sky_params.x * 4.5 + in.world_pos.y * 5.0);
            let sw = sky_fbm(in.world_pos.xz * 3.8 + vec2<f32>(cam.sky_params.x * 0.6, in.world_pos.y * 2.5));
            let night_w = select(0.35, clamp((1.0 - cam.mc_sky.y) * 0.85 + cam.mc_sky.z * 0.45 + 0.25, 0.25, 1.15), cam.mc_fx.w > 0.5);
            let core_col = mix(vec3<f32>(0.24, 0.72, 1.0), vec3<f32>(0.78, 0.95, 1.0), clamp(0.32 + 0.42 * sw + 0.38 * fres, 0.0, 1.0));
            let glow_col = core_col * (0.92 + 0.55 * night_w) * pulse;
            lit = mix(lit, glow_col, orb_mask * clamp(0.68 + 0.28 * night_w, 0.68, 0.96));
        }
    } else if in.slice_params.w > 2.5 {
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
    @location(4) @interpolate(flat) is_ground_decal: f32,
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
    out.is_ground_decal = select(0.0, 1.0, inst.tilt_up_blend <= -0.5);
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
        // Ground decals / craters / scorch smudges must NEVER self-glow at night!
        let is_decal = in.is_ground_decal > 0.5;
        let bb_emit = select(
            mc_night_emissive(
                encoded.rgb,
                vec3<f32>(in.world_xz.x, 0.5, in.world_xz.y),
                vec3<f32>(0.0, 0.2, 0.98),
                0u,
                bb_team_pixel,
                in.source_palette > 0u,
            ),
            vec3<f32>(0.0),
            is_decal,
        );
        // Always-on HDR fire / flame / ember / plasma glow on SHP sprites (burning soldiers,
        // burning buildings, explosions, flamethrowers, missile exhausts) — never on ground decals/craters!
        var fire_emit = vec3<f32>(0.0);
        if !bb_team_pixel && !is_decal {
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
    let bb_cloud = high_altitude_clouds(vec3<f32>(in.world_xz.x, 0.8, in.world_xz.y), bb_col);
    let lit = mist_color(in.world_xz, bb_cloud, field);
    return vec4<f32>(out_scene_rgb(lit), encoded.a * in.tint_alpha.a * field.w);
}

// ===========================================================================
// 4. 3D Textured GLB Mesh Pipeline (Group 1 = BatchRenderer texture BGL)
// ===========================================================================

struct MeshVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(9) color: vec4<f32>,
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
    @location(8) vcolor: vec4<f32>,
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
    out.vcolor = vert.color;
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
    var base_rgb = tex.rgb * in.vcolor.rgb;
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
        let sp = select(0.22, 0.54, kind == 3u || kind == 4u);
        let sh = select(28.0, 64.0, kind == 3u || kind == 4u);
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
@group(1) @binding(1) var s_fx_scene_depth: sampler_comparison;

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
    // Ground contact shadows & tank tread marks: hidden cleanly inside shroud/black fog,
    // and tank treads are dimmed by day/night lighting + encoded with `out_scene_rgb` so they never glow at night!
    if in.world_normal.z > 4.5 {
        let p = abs(in.uv);
        let corner = length(p * p);
        let d = select(dot(p, p), corner, in.world_normal.x > 0.5);
        let vis = effect_visibility(in.world_xz);
        let alpha = in.color.a * (1.0 - smoothstep(0.13, 1.06, d)) * vis;
        if alpha < 0.008 {
            discard;
        }
        var dec_col = in.color.rgb;
        if in.world_normal.x > 0.5 {
            if cam.mc_fx.w > 0.5 {
                let day = cam.mc_sky.y;
                let twi = cam.mc_sky.z;
                let night_lift = max(cam.mc_atmos.w, 0.35);
                let amb = mix(vec3<f32>(0.08, 0.11, 0.18) * night_lift, vec3<f32>(1.0, 0.98, 0.95), day);
                dec_col *= mix(amb, vec3<f32>(0.92, 0.64, 0.44), twi * 0.45);
            } else {
                let day_v = smoothstep(0.18, 0.95, cam.sky_params.z);
                dec_col *= mix(vec3<f32>(0.18, 0.22, 0.32), vec3<f32>(1.0), day_v);
            }
            dec_col = out_scene_rgb(dec_col);
        }
        return vec4<f32>(dec_col, alpha);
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
        // Style 4: High-velocity anisotropic water geyser streaks, frothy white crests & sea-teal body
        let np = vec2<f32>(p.x * 4.4, p.y * 1.45 - age_t * 2.2) + vec2<f32>(seed * 19.0, seed * 7.0);
        let warp = vec2<f32>(fx_noise2(np * 0.9) - 0.5, fx_noise2(np * 1.1 + vec2<f32>(4.7, -2.3)) - 0.5) * 0.55;
        let n = fx_fbm(np + warp);
        let n2 = fx_noise2(vec2<f32>(p.x * 9.5, p.y * 2.8 - age_t * 3.0) + seed * 11.3);
        let streak = smoothstep(0.24, 0.80, n * 0.68 + n2 * 0.32);
        let mask = smoothstep(0.96, 0.16, r + (0.48 - n) * 0.52);
        let top_lit = clamp(0.45 + p.y * 0.42 + n * 0.35, 0.0, 1.0);
        let sea_belly = vec3<f32>(0.36, 0.56, 0.68);
        let foam_hi = vec3<f32>(0.97, 0.99, 1.0);
        rgb = mix(sea_belly, foam_hi, smoothstep(0.22, 0.82, top_lit * streak + 0.18));
        alpha = alpha * mask * (0.42 + 0.58 * streak);
    } else if style > 2.5 {
        // Style 3: Cherenkov / Toxic ionized cloud with dense dark-rimmed tendrils & glowing plasma core
        let np = rp * 2.6 + vec2<f32>(seed * 23.1, -age_t * 0.95);
        let warp = vec2<f32>(fx_noise2(np * 0.85) - 0.5, fx_noise2(np * 0.85 + vec2<f32>(5.2, 1.3)) - 0.5) * 0.85;
        let n = fx_fbm(np + warp);
        let ridge = 1.0 - abs(fx_fbm(np * 1.9 + warp * 1.2) * 2.0 - 1.0);
        let mask = smoothstep(0.92, 0.24, r + (0.50 - n) * 0.48);
        let core_glow = pow(clamp(ridge * (1.0 - r * 0.62), 0.0, 1.0), 1.65);
        let dark_shell = rgb * 0.28 + vec3<f32>(0.04, 0.07, 0.05);
        let hot_core = min(rgb * 1.85 + vec3<f32>(0.18, 0.38, 0.16), vec3<f32>(2.4));
        rgb = mix(dark_shell, hot_core, core_glow);
        alpha = alpha * mask * (0.68 + 0.32 * ridge);
    } else if style > 1.5 {
        // Style 2: Dense gritty Flak AA airburst cloud with crisp dark billows & hot core flash
        let np = rp * 3.4 + vec2<f32>(seed * 17.3, seed * 11.9);
        let n = fx_fbm(np);
        let mask = smoothstep(0.90, 0.26, r + (0.48 - n) * 0.46);
        let lit = 0.52 + 0.48 * clamp(dot(p, sun2) * 0.8 + n * 0.45, 0.0, 1.0);
        let flash = max(0.0, 1.0 - age_t * 3.2) * exp(-r * r * 5.8) * (0.55 + 0.45 * n);
        rgb = mix(rgb * lit, vec3<f32>(1.0, 0.72, 0.24) * select(1.0, 2.2, cam.mc_fx.w > 0.5), clamp(flash * 1.45, 0.0, 1.0));
        alpha = alpha * mask;
    } else if style > 0.5 {
        // Style 1: Retail-faithful high-contrast cauliflower fireball (matches RA2 NUKEANIM/MININUKE/EXPLOMED/TWLT070/S_CLSN22)
        // Single-octave warp + main FBM + fast directional noise offset keeps exact cauliflower relief at <40% ALU cost.
        let np = rp * 2.85 + vec2<f32>(seed * 31.7, seed * 9.3 - age_t * 1.45);
        let q = vec2<f32>(fx_noise2(np), fx_noise2(np + vec2<f32>(5.2, 1.3)));
        let warped = np + (q - 0.5) * 1.65;
        let n = fx_fbm(warped);
        let shape = smoothstep(0.88, 0.38, r + (0.50 - n) * 0.44);
        alpha = alpha * shape * smoothstep(1.0, 0.76, r);
        if alpha < 0.015 {
            discard;
        }
        let n_sun = fx_noise2(warped + sun2 * 0.45);
        let ridge = 1.0 - abs(fx_noise2(warped * 2.6) * 2.0 - 1.0);
        let fold_ao = exp(-max(n_sun - n, 0.0) * 3.2);
        let temp_class = clamp(in.color.g, 0.05, 1.0);
        let radial = pow(max(0.0, 1.0 - r * 0.88), 0.78);
        let detail = clamp((0.36 + 0.74 * n + 0.22 * ridge) * (0.62 + 0.38 * fold_ao), 0.0, 1.35);
        let billow_heat = clamp(radial * detail * mix(0.44, 1.08, temp_class) * (1.0 - age_t * 0.34), 0.0, 1.0);
        // Exact retail RA2 explosion color ramp (sampled directly from NUKEANIM frames 6-15, MININUKE, EXPLOMED)
        let rust_dark  = vec3<f32>(0.28, 0.05, 0.01);
        let crimson    = vec3<f32>(0.76, 0.21, 0.02) * select(1.0, 1.08, cam.mc_fx.w > 0.5);
        let burnt_org  = vec3<f32>(0.96, 0.44, 0.04) * select(1.0, 1.24, cam.mc_fx.w > 0.5);
        let gold_hot   = vec3<f32>(1.00, 0.80, 0.16) * select(1.0, 1.48, cam.mc_fx.w > 0.5);
        let white_core = vec3<f32>(1.00, 0.98, 0.80) * select(1.0, 2.05, cam.mc_fx.w > 0.5);
        var col = mix(rust_dark, crimson, smoothstep(0.08, 0.30, billow_heat));
        col = mix(col, burnt_org, smoothstep(0.28, 0.54, billow_heat));
        col = mix(col, gold_hot, smoothstep(0.56, 0.80, billow_heat));
        col = mix(col, white_core, smoothstep(0.78, 0.96, billow_heat));
        let char_fade = smoothstep(0.62, 0.98, age_t) * (1.0 - smoothstep(0.20, 0.62, billow_heat));
        rgb = mix(col, vec3<f32>(0.17, 0.15, 0.15), char_fade * 0.58);
    } else {
        // Style 0: Crisp sculpted cauliflower smoke (matches RA2 S_CLSN22 / EXPLOMED / TWLT070 charcoal billows & NUKEANIM dust)
        let np = rp * 2.65 + vec2<f32>(seed * 29.3, seed * 13.7 - age_t * 0.40);
        let q = vec2<f32>(fx_noise2(np), fx_noise2(np + vec2<f32>(3.7, -4.1)));
        let warped = np + (q - 0.5) * 1.25;
        let n = fx_fbm(warped);
        let mask = smoothstep(0.88, 0.36, r + (0.50 - n) * 0.46);
        alpha = alpha * mask * smoothstep(1.0, 0.76, r);
        if alpha < 0.015 {
            discard;
        }
        let n_sun = fx_noise2(warped + sun2 * 0.55);
        let nz = sqrt(max(0.0, 1.0 - r * r));
        let hemi = normalize(vec3<f32>(p.x + (n - 0.5) * 0.85, p.y + (n - 0.5) * 0.85, nz));
        let sun_l = normalize(vec3<f32>(sun2.x, sun2.y, 0.58));
        let ndotl = clamp(dot(hemi, sun_l) * 0.5 + 0.5, 0.0, 1.0);
        let self_shadow = exp(-max(n_sun - n, 0.0) * 3.8);
        let crevice_ao = 0.48 + 0.52 * smoothstep(0.20, 0.82, n);
        let lit_factor = clamp(ndotl * self_shadow * crevice_ao, 0.0, 1.0);
        if cam.mc_fx.w > 0.5 {
            let day = cam.mc_sky.y;
            let twi = cam.mc_sky.z;
            let sun_tint = cam.mc_light_col.rgb * mix(0.36, 1.28, day);
            let amb_tint = mix(vec3<f32>(0.08, 0.12, 0.22), vec3<f32>(0.34, 0.38, 0.46), day);
            let rim = smoothstep(0.50, 0.92, r) * (0.18 + 0.30 * twi) * smoothstep(0.15, 0.85, ndotl);
            var smoke_lit = rgb * mix(amb_tint, sun_tint, smoothstep(0.08, 0.88, lit_factor)) + sun_tint * rim * 0.22;
            let s_pos = vec3<f32>(in.world_xz.x, in.world_y, in.world_xz.y);
            let l_count = min(cam.light_count.x, 16u);
            var dyn_scatter = vec3<f32>(0.0);
            for (var li = 0u; li < l_count; li = li + 1u) {
                let l = cam.lights[li];
                let max_r = max(l.start_radius.w, 0.5) * 1.45;
                let l_mid = (l.start_radius.xyz + l.end_power.xyz) * 0.5;
                let dv = s_pos - l_mid;
                let d2 = dot(dv, dv);
                if d2 < max_r * max_r {
                    let att = pow(max(0.0, 1.0 - sqrt(d2) / max_r), 1.75);
                    dyn_scatter += l.color.rgb * (l.end_power.w * att * 0.92);
                }
            }
            rgb = smoke_lit + dyn_scatter * (0.28 + 0.72 * (1.0 - r * 0.40) * (1.2 - crevice_ao * 0.4));
        } else {
            rgb = clamp(rgb * mix(0.42, 1.15, lit_factor), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }

    // Guarantee zero clipped square billboard corners across styles 2..4 (styles 0..1 already applied & early-discarded).
    if style > 1.5 {
        alpha = alpha * smoothstep(1.0, 0.76, r);
        if alpha < 0.015 {
            discard;
        }
    }

    // True GPU Depth-Buffer Soft Particles (single midpoint projection cuts depth-pass ALU/bandwidth 3x).
    if cam.mc_fx.w > 0.5 && cam.water_params.y < 0.5 {
        let d_dims = textureDimensions(t_fx_scene_depth);
        if d_dims.x > 1u && d_dims.y > 1u {
            let uv_s = clamp(in.clip_pos.xy / vec2<f32>(d_dims), vec2<f32>(0.0), vec2<f32>(1.0));
            let wp = vec3<f32>(in.world_xz.x, in.world_y, in.world_xz.y);
            let ray = normalize(wp - cam.water_eye.xyz);
            let pm = cam.view_proj * vec4<f32>(wp + ray * 0.14, 1.0);
            let cm = textureSampleCompareLevel(t_fx_scene_depth, s_fx_scene_depth, uv_s, clamp(pm.z / max(pm.w, 1e-5), 0.0, 1.0));
            let soft_base = select(0.36, 0.62, style > 0.5);
            alpha *= soft_base + (1.0 - soft_base) * cm;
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


struct ShadowTerrainOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_xz: vec2<f32>,
}

// Terrain shadow caster: discard out-of-playfield skirt cells (`field_at(world_xz).w < 0.5`)
// just like `fs_terrain`, so invisible map border cells never cast floating staircase shadows
// onto the outer terrain dunes/valleys!
@vertex
fn vs_shadow_terrain(in: TerrainVertexIn) -> ShadowTerrainOut {
    var out: ShadowTerrainOut;
    out.clip_pos = cam.view_proj * vec4<f32>(in.pos, 1.0);
    out.world_xz = in.pos.xz;
    return out;
}

@fragment
fn fs_shadow_terrain(in: ShadowTerrainOut) {
    if field_at(in.world_xz).w < 0.5 {
        discard;
    }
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
