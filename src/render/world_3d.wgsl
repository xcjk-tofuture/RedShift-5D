// 3D Tactical World Rendering Shaders:
//   1. Terrain heightmap mesh (TileAtlas RGBA + slope normals + cell lighting + sRGB decode)
//   2. True 3D VXL+HVA voxel meshes (PaletteSet theater/UNITSNO + house ramp + N·L shading)
//   3. 3D SHP Billboards (SpriteAtlas R8Uint + palette rows for buildings, infantry, trees, FX)

struct Camera3DUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    sun_dir: vec4<f32>,
    params: vec4<f32>, // x = terrain_ambient, y = terrain_diffuse, z = voxel_ambient, w = voxel_diffuse
    fog_info: vec4<f32>, // x = map_w, y = map_h, z = fog_enabled (1.0/0.0), w = unused
    sky_params: vec4<f32>, // x = time_secs
};

@group(0) @binding(0) var<uniform> cam: Camera3DUniform;
@group(0) @binding(1) var t_fog_map: texture_2d<f32>;
@group(0) @binding(2) var s_fog_map: sampler;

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
    let h = dot(p, vec2<f32>(127.1, 311.7));
    return fract(sin(h) * 43758.5453);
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
        q = q * 2.03 + vec2<f32>(17.3, 9.7);
        amp = amp * 0.5;
    }
    return v;
}

@fragment
fn fs_skybox(in: SkyVertexOut) -> @location(0) vec4<f32> {
    let p_near = cam.inv_view_proj * vec4<f32>(in.ndc, 0.1, 1.0);
    let p_far = cam.inv_view_proj * vec4<f32>(in.ndc, 0.9, 1.0);
    let ray = normalize(p_far.xyz / p_far.w - p_near.xyz / p_near.w);
    let elev = clamp(ray.y, -1.0, 1.0);

    // Clear atmospheric blue zenith blending through warm daylight horizon
    let zenith_col = vec3<f32>(0.16, 0.41, 0.76);
    let mid_col = vec3<f32>(0.42, 0.66, 0.89);
    let horizon_col = vec3<f32>(0.76, 0.83, 0.89);
    let nadir_col = vec3<f32>(0.22, 0.28, 0.36);

    var sky = select(
        mix(horizon_col, nadir_col, clamp((-elev) * 2.6, 0.0, 1.0)),
        mix(horizon_col, mix(mid_col, zenith_col, pow(elev, 0.68)), smoothstep(0.0, 0.42, elev)),
        elev >= 0.0
    );

    // Sun disc + warm atmospheric scattering corona
    let sun = normalize(cam.sun_dir.xyz);
    let sun_dot = max(dot(ray, sun), 0.0);
    let sun_halo = pow(sun_dot, 8.0) * 0.26 + pow(sun_dot, 48.0) * 0.45;
    let sun_disc = smoothstep(0.9985, 0.9996, sun_dot) * 1.15;
    sky = sky + vec3<f32>(1.0, 0.92, 0.74) * (sun_halo + sun_disc);

    // Drifting sunlit cumulus cloud wisps above horizon
    if elev > 0.015 {
        let plane_uv = (ray.xz / (elev + 0.14)) * 0.85 + vec2<f32>(cam.sky_params.x * 0.008, cam.sky_params.x * 0.003);
        let c_raw = sky_fbm(plane_uv);
        let c_mask = smoothstep(0.49, 0.78, c_raw) * smoothstep(0.015, 0.22, elev) * (1.0 - smoothstep(0.68, 0.98, elev) * 0.45);
        let cloud_col = mix(vec3<f32>(0.90, 0.93, 0.96), vec3<f32>(1.0, 0.97, 0.90), pow(sun_dot, 3.0) * 0.55);
        sky = mix(sky, cloud_col, c_mask * 0.68);
    }

    return vec4<f32>(srgb_decode(clamp(sky, vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
}

fn sample_fog_factor(world_xz: vec2<f32>) -> f32 {
    if cam.fog_info.z < 0.5 {
        return 1.0;
    }
    let uv = clamp(world_xz / max(cam.fog_info.xy, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
    let raw = textureSampleLevel(t_fog_map, s_fog_map, uv, 0.0).r;
    if raw < 0.5 {
        return smoothstep(0.24, 0.42, raw) * 0.44;
    }
    return mix(0.44, 1.0, (raw - 0.5) * 2.0);
}

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// ===========================================================================
// 1. 3D Heightmap Terrain Pipeline (Group 1 = BatchRenderer texture BGL)
// ===========================================================================

@group(1) @binding(0) var t_terrain: texture_2d<f32>;
@group(1) @binding(1) var s_terrain: sampler;

struct TerrainVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tint: vec3<f32>,
    @location(4) fallback_uv: vec2<f32>,
};

struct TerrainVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tint: vec3<f32>,
    @location(3) fallback_uv: vec2<f32>,
    @location(4) world_xz: vec2<f32>,
};

@vertex
fn vs_terrain(in: TerrainVertexIn) -> TerrainVertexOut {
    var out: TerrainVertexOut;
    out.clip_pos = cam.view_proj * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    out.normal = in.normal;
    out.tint = in.tint;
    out.fallback_uv = in.fallback_uv;
    out.world_xz = in.pos.xz;
    return out;
}

fn adjust_saturation(rgb: vec3<f32>, sat: f32) -> vec3<f32> {
    let lum = dot(rgb, vec3<f32>(0.299, 0.587, 0.114));
    return mix(vec3<f32>(lum), rgb, sat);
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
    let view_dir = normalize(cross(cam.camera_up.xyz, cam.camera_right.xyz));
    let ndotv = max(dot(n, view_dir), 0.0);
    let half_v = normalize(sun + view_dir);
    let ndoth = max(dot(n, half_v), 0.0);
    let lum = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));

    if is_terrain {
        // Always keep ground textures faithful to original retail RA2 terrain (never brighten ground)
        let t_shade = base_amb + base_diff * ndotl;
        return clamp(base_rgb * t_shade, vec3<f32>(0.0), vec3<f32>(1.0));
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
        var vpl_contrast = 1.08;
        var vpl_rim = 0.84;

        if style == 7 {
            // RA2 VPL Bright Tank: stronger silver specular lift for bright tanks & steel roofs
            schlick_s = 2.4;
            shadow_floor = 0.44;
            overbright_gain = 1.32;
            vpl_sat = 1.28;
            vpl_contrast = 1.06;
            vpl_rim = 0.88;
        } else if style == 8 {
            // RA2 VPL 32-Step Quantized: authentic discrete VOXELS.VPL palette ramp stepping
            schlick_s = 3.0;
            shadow_floor = 0.34;
            overbright_gain = 1.18;
            vpl_steps = 16.0;
            vpl_sat = 1.26;
            vpl_contrast = 1.12;
            vpl_rim = 0.76;
        } else if style == 9 {
            // RA2 VPL Deep Contrast: dark gunmetal recesses + gleaming top armor highlights
            schlick_s = 2.6;
            shadow_floor = 0.26;
            overbright_gain = 1.28;
            vpl_sat = 1.30;
            vpl_contrast = 1.16;
            vpl_rim = 0.74;
        }

        let spec = max(h / max(schlick_s - h * schlick_s + h, 0.001), 0.0);
        var vpl_bright = clamp(diff + spec, 0.0, 2.0);
        if vpl_steps > 0.5 {
            vpl_bright = floor(vpl_bright * vpl_steps + 0.5) / vpl_steps;
        }
        // Page 0..16 ramps ambient shadow_floor -> 1.0; Page 16..31 drives bright metallic overbright
        var vpl_gain = select(
            1.0 + (vpl_bright - 1.0) * overbright_gain,
            shadow_floor + (1.0 - shadow_floor) * vpl_bright,
            vpl_bright <= 1.0,
        );
        let rim_ao = mix(vpl_rim, 1.0, smoothstep(0.0, 0.34, ndotv));
        vpl_gain *= rim_ao;

        // Subtle silver specular tint on very bright highlights (vpl_bright > 1.2)
        let gleam = max(vpl_bright - 1.15, 0.0) * 0.14 * (0.45 + 0.55 * lum);
        var lit = base_rgb * vpl_gain + vec3<f32>(0.96, 0.98, 1.03) * gleam;
        lit = adjust_saturation(lit, vpl_sat);
        lit = (lit - vec3<f32>(0.42)) * vpl_contrast + vec3<f32>(0.43);
        return clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0));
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

    let cavity = 0.86 + 0.18 * clamp(n.y, -0.5, 1.0);
    let rim_ao = mix(rim_floor, 1.0, smoothstep(0.0, 0.36, ndotv));
    let lit_n = pow(ndotl, ndotl_gamma);
    let shade = (base_amb + base_diff * (0.08 + 0.92 * lit_n)) * cavity * rim_ao;
    let tint_mix = mix(shadow_tint, key_tint, lit_n);
    let max_c = max(base_rgb.r, max(base_rgb.g, base_rgb.b));
    let min_c = min(base_rgb.r, min(base_rgb.g, base_rgb.b));
    let metal_w = 1.0 - smoothstep(0.08, 0.35, max_c - min_c);
    let spec = pow(ndoth, spec_pow) * smoothstep(0.14, 0.48, ndotl)
        * (0.18 + 0.32 * lum * (0.40 + 0.60 * metal_w)) * spec_amt;
    var lit = base_rgb * shade * tint_mix + vec3<f32>(0.98, 0.99, 1.04) * spec;
    lit = adjust_saturation(lit, sat);
    lit = (lit - vec3<f32>(0.41)) * contrast + vec3<f32>(0.41 + mid_bias);
    return clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_terrain(in: TerrainVertexOut) -> @location(0) vec4<f32> {
    let tex = textureSample(t_terrain, s_terrain, in.uv);
    let is_key_blue = tex.r < 0.14 && tex.g < 0.16 && tex.b > 0.25 && tex.b > (tex.g * 2.1 + 0.12);
    var rgb = tex.rgb;
    if tex.a < 0.96 || is_key_blue {
        let fb = textureSample(t_terrain, s_terrain, in.fallback_uv);
        let fb_blue = fb.r < 0.14 && fb.g < 0.16 && fb.b > 0.25 && fb.b > (fb.g * 2.1 + 0.12);
        if fb.a >= 0.96 && !fb_blue {
            rgb = fb.rgb;
        } else {
            rgb = vec3<f32>(0.52, 0.56, 0.60);
        }
    }
    let n = normalize(in.normal);
    let styled = shade_surface_style(rgb * in.tint, n, cam.params.x, cam.params.y, true);
    let fog = sample_fog_factor(in.world_xz);
    let encoded = clamp(styled * fog, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(srgb_decode(encoded), 1.0);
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
    let world_pos = model * vec4<f32>(vert.pos, 1.0);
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
    let auto_paint = (in.source_palette & 0x100u) != 0u;
    let neutral_building = (in.source_palette & 0x200u) != 0u;
    let garrison_paint = (in.source_palette & 0x400u) != 0u;
    let pal_row = in.source_palette & 0xFFu;
    let native_remap = pal_row == 0u && in.color_index >= 16u && in.color_index < 32u;
    var encoded: vec3<f32>;
    if native_remap {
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
            encoded = mix(encoded, painted, paint_mask);
        }
    }
    if neutral_building {
        let gray = dot(encoded, vec3<f32>(0.299, 0.587, 0.114));
        encoded = mix(encoded, vec3<f32>(gray), select(building_paint_mask(encoded), 1.0, native_remap));
    }
    if (in.source_palette & 0x800u) != 0u {
        let luma = dot(encoded, vec3<f32>(0.299, 0.587, 0.114));
        encoded = mix(encoded, luma * vec3<f32>(1.0, 0.96, 0.91), 0.64) * 0.79;
    }
    let n_len = length(in.world_normal);
    let n = select(vec3<f32>(0.0, 1.0, 0.0), in.world_normal / n_len, n_len > 0.0001);
    var lit = shade_surface_style(encoded * in.tint_alpha.rgb, n, cam.params.z, cam.params.w, false);
    var alpha = in.tint_alpha.a;

    // Waterline clip for swimming / wading units (slice_params.w ~= 2.0) and
    // holographic / welding scanline construction & selling slice (w ~= +/-1.0)
    if abs(in.slice_params.w - 2.0) < 0.25 {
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
    let fog = sample_fog_factor(in.world_pos.xz);
    lit = lit * fog;
    return vec4<f32>(srgb_decode(clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0))), alpha);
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
    if in.source_palette == 0u {
        encoded = textureSample(t_shp_palette, s_shp, in.uv);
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
    let fog = sample_fog_factor(in.world_xz);
    let lit = clamp(encoded.rgb * in.tint_alpha.rgb * fog, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(srgb_decode(lit), encoded.a * in.tint_alpha.a);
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
};

@vertex
fn vs_mesh(vert: MeshVertexIn, inst: MeshInstanceIn) -> MeshVertexOut {
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    var local_pos = vert.pos;
    var local_normal = vert.normal;
    if inst.house_rgb.w < -0.5 {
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
    out.house_rgb = inst.house_rgb;
    return out;
}

@fragment
fn fs_mesh(in: MeshVertexOut) -> @location(0) vec4<f32> {
    let tex = textureSample(t_terrain, s_terrain, in.uv);
    if tex.a < 0.05 {
        discard;
    }
    let n_len = length(in.world_normal);
    let n = select(vec3<f32>(0.0, 1.0, 0.0), in.world_normal / n_len, n_len > 0.0001);
    var base_rgb = tex.rgb;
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
        base_rgb = mix(base_rgb, painted, paint_mask);
    } else if in.house_rgb.w > 0.5 {
        let gray = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));
        let peak = max(base_rgb.r, max(base_rgb.g, base_rgb.b));
        let paint = select(vec3<f32>(gray), in.house_rgb.rgb * (0.32 + 0.68 * peak), in.house_rgb.w > 1.5);
        base_rgb = mix(base_rgb, paint, building_paint_mask(base_rgb));
    }
    var styled: vec3<f32>;
    if in.house_rgb.w < -0.5 {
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
    let fog = sample_fog_factor(in.world_xz);
    let lit = clamp(styled * fog, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(srgb_decode(lit), tex.a * in.tint_alpha.a);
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
};

@vertex
fn vs_fx(in: FxVertexIn) -> FxVertexOut {
    var out: FxVertexOut;
    out.clip_pos = cam.view_proj * vec4<f32>(in.pos, 1.0);
    out.world_normal = in.normal;
    out.color = in.color;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_fx_additive(in: FxVertexOut) -> @location(0) vec4<f32> {
    var alpha = in.color.a;
    var rgb = in.color.rgb;
    if in.uv.y >= -1.2 {
        // Transverse beam / ribbon falloff: v in [-1, 1]
        let d = abs(in.uv.y);
        let halo = exp(-2.6 * d * d);
        let core = exp(-14.0 * d * d);
        rgb = mix(rgb, vec3<f32>(1.0, 1.0, 1.0), core * 0.72);
        alpha = alpha * halo;
    } else if in.uv.y >= -3.8 {
        // Soft spherical fireball / glow core: local coords (uv.x, uv.y + 2.5) in [-1, 1]
        let r = length(vec2<f32>(in.uv.x, in.uv.y + 2.5));
        if r > 1.0 {
            discard;
        }
        let glow = pow(1.0 - r, 1.7);
        let hot = pow(max(0.0, 1.0 - r * 1.45), 2.5);
        rgb = mix(rgb, vec3<f32>(1.0, 0.97, 0.82), hot * 0.8);
        alpha = alpha * glow;
    } else if in.uv.y < -9.0 {
        // Screen-aligned HUD / cockpit / reticle quads: pure flat additive color.
    } else {
        // Ground expanding shockwave ring: local coords (uv.x, uv.y + 5.0) in [-1, 1]
        let r = length(vec2<f32>(in.uv.x, in.uv.y + 5.0));
        if r > 1.0 || r < 0.58 {
            discard;
        }
        let ring = 1.0 - abs(r - 0.79) / 0.21;
        alpha = alpha * ring * ring;
    }
    if alpha < 0.01 {
        discard;
    }
    return vec4<f32>(srgb_decode(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0))), alpha);
}

@fragment
fn fs_fx_solid(in: FxVertexOut) -> @location(0) vec4<f32> {
    let n_len = length(in.world_normal);
    let n = select(vec3<f32>(0.0, 1.0, 0.0), in.world_normal / n_len, n_len > 0.0001);
    let ndotl = max(dot(n, normalize(cam.sun_dir.xyz)), 0.0);
    let shade = cam.params.z + cam.params.w * ndotl;
    let lit = clamp(in.color.rgb * shade, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(srgb_decode(lit), in.color.a);
}
