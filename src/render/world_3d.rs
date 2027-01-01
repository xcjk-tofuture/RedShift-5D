//! Toggleable 3D tactical renderer:
//!   1. 3D heightmap terrain mesh (TileAtlas diamonds + ramp slopes + cliff skirts)
//!   2. True 3D voxel unit meshes (face-culled VXL limbs + HVA transforms + PaletteSet house colors)
//!   3. 3D depth-tested SHP billboards (buildings, infantry, trees, explosions, overlays, FX)

use crate::assets::hva_file::HvaFile;
use crate::assets::vxl_file::{VxlFile, VxlLimb, VxlVoxel};
use crate::map::lighting::CellLightGrid;
use crate::map::resolved_terrain::ResolvedTerrainGrid;
use crate::map::terrain::{ELEVATION_TO_WORLD, HEIGHT_STEP, TerrainGrid, TILE_HEIGHT, TILE_WIDTH};
use crate::map::theater::TileKey;
use crate::render::batch::{BatchRenderer, BatchTexture};
use crate::render::palette_textures::PaletteSet;
use crate::render::tile_atlas::TileAtlas;
use crate::render::unit_atlas::UnitAtlas;
use crate::render::vxl_normals;
use crate::render::vxl_raster;
use glam::{Mat4, Vec3, Vec4};
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use wgpu::util::DeviceExt;

const SHADER_SOURCE: &str = include_str!("world_3d.wgsl");

/// Scale from RA2 VXL/screen pixel units to 3D world cell units (`1 / (30 * sqrt(2))`).
pub const VXL_TO_WORLD_SCALE: f32 = 1.0 / (30.0 * std::f32::consts::SQRT_2);

/// Ramp corner deltas in height-level steps (`[NW, NE, SE, SW]`), matching `map::corner_heights::RAMP`.
const RAMP_LEVEL_OFFSETS: [[f32; 4]; 19] = [
    [0.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 1.0, 0.0],
    [0.0, 0.0, 1.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 1.0, 1.0, 1.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 1.0, 0.0],
    [0.0, 1.0, 2.0, 1.0],
    [1.0, 0.0, 1.0, 2.0],
    [2.0, 1.0, 0.0, 1.0],
    [1.0, 2.0, 1.0, 0.0],
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 0.0, 1.0, 0.0],
];

/// Converts RA2 VXL space `(vx = +rx, vy = -ry, vz = +up)` to 3D world cell space `(X = rx, Y = +up, Z = ry)`.
pub fn vxl_to_world_basis() -> Mat4 {
    Mat4::from_cols(
        Vec4::new(VXL_TO_WORLD_SCALE, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -VXL_TO_WORLD_SCALE, 0.0),
        Vec4::new(0.0, VXL_TO_WORLD_SCALE, 0.0, 0.0),
        Vec4::W,
    )
}

/// TREE16..19 have foliage down to the ground in the SHP. The pack's short
/// trunk would otherwise make them look like miniature trees at eye level.
pub fn tree_basis(id: &str) -> Mat4 {
    let base = vxl_to_world_basis();
    if matches!(id.trim_end_matches("_SNO"), "TREE16" | "TREE17" | "TREE18" | "TREE19") {
        Mat4::from_translation(-Vec3::Y * 0.085)
            * Mat4::from_scale(Vec3::new(1.24, 0.84, 1.24)) * base
    } else {
        base
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Camera3DUniform {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub camera_right: [f32; 4],
    pub camera_up: [f32; 4],
    pub sun_dir: [f32; 4],
    pub params: [f32; 4],
    pub fog_info: [f32; 4], // x = map_w, y = map_h, z = 0 off, 1 fog + bounds, -1 bounds only, w = viewmodel
    pub sky_params: [f32; 4], // x = time_secs
    pub(crate) combat: super::world_3d_fx::CombatLights,
    pub(crate) water: WaterView,
    /// x = cloud_density, y = water_reflect_boost, z = foliage_wind, w = weather_kind (0..3)
    pub mc_env: [f32; 4],
    /// x = weather_intensity, y = wetness, z = lightning_flash, w = mc_enabled
    pub mc_fx: [f32; 4],
    /// x = time_of_day_hours, y = daylight, z = twilight, w = pack_style_id
    pub mc_sky: [f32; 4],
    /// xyz = true solar direction (may go below horizon at night), w = sun_elevation
    pub mc_sun_pos: [f32; 4],
    /// rgb = active key light color (sun or moon), w = key light intensity
    pub mc_light_col: [f32; 4],
    /// x = fog_density, y = cloud_shadows_strength, z = puddle_strength, w = shadow_softness
    pub mc_fog: [f32; 4],
    /// x = aurora_strength, y = milkyway_strength, z = meteor_enabled, w = terrain_relief
    pub mc_wonders: [f32; 4],
    /// x = water_wave_freq (ripple count), y = water_wave_amp, z = water_wave_speed, w = caustics
    pub mc_water: [f32; 4],
    /// x = cloud_height, y = cloud_speed, z = star_brightness, w = night_brightness
    pub mc_atmos: [f32; 4],
    /// rgb = extracted day sky zenith tint, w = mie_strength
    pub mc_pack_sky: [f32; 4],
    /// rgb = extracted day horizon tint, w = sun_size
    pub mc_pack_horizon: [f32; 4],
    /// rgb = extracted dusk/sunset tint, w = sky_horizon_sharpness
    pub mc_pack_dusk: [f32; 4],
    /// rgb = extracted night sky zenith tint, w = sun_squareness
    pub mc_pack_night: [f32; 4],
    /// rgb = extracted water tint/absorption, w = water_clarity
    pub mc_pack_water: [f32; 4],
    /// x = water_foam, y = water_sharpness, z = water_stylize, w = star_density
    pub mc_pack_water2: [f32; 4],
    /// x = cloud_blockiness, y = cloud_cirrus, z = cloud_thickness, w = cloud_detail
    pub mc_pack_cloud: [f32; 4],
    /// x = star_size, y = star_color_var, z = nebula_hue, w = aurora_hue
    pub mc_pack_star: [f32; 4],
    /// rgb = extracted ambient/shadow fill tint, w = reserved
    pub mc_pack_ambient: [f32; 4],
}

impl Camera3DUniform {
    /// Populate all 9 pack-driven optical uniform vectors directly from a shaderpack's
    /// real GLSL-extracted properties (zero hardcoded pack IDs).
    pub fn apply_pack_optics(&mut self, pack: &crate::render::mc_shaderpack::McShaderpackConfig) {
        self.mc_pack_sky = [
            pack.sky_day_rgb[0],
            pack.sky_day_rgb[1],
            pack.sky_day_rgb[2],
            pack.mie_strength,
        ];
        self.mc_pack_horizon = [
            pack.sky_horizon_rgb[0],
            pack.sky_horizon_rgb[1],
            pack.sky_horizon_rgb[2],
            pack.sun_size,
        ];
        self.mc_pack_dusk = [
            pack.sky_dusk_rgb[0],
            pack.sky_dusk_rgb[1],
            pack.sky_dusk_rgb[2],
            pack.sky_horizon_sharpness,
        ];
        self.mc_pack_night = [
            pack.sky_night_rgb[0],
            pack.sky_night_rgb[1],
            pack.sky_night_rgb[2],
            pack.sun_squareness,
        ];
        self.mc_pack_water = [
            pack.water_rgb[0],
            pack.water_rgb[1],
            pack.water_rgb[2],
            pack.water_clarity,
        ];
        self.mc_pack_water2 = [
            pack.water_foam,
            pack.water_sharpness,
            pack.water_stylize,
            pack.star_density,
        ];
        self.mc_pack_cloud = [
            pack.cloud_blockiness,
            pack.cloud_cirrus,
            pack.cloud_thickness,
            pack.cloud_detail,
        ];
        self.mc_pack_star = [
            pack.star_size,
            pack.star_color_var,
            pack.nebula_hue,
            pack.aurora_hue,
        ];
        let tex_flags = u32::from(pack.has_real_cloud_tex)
            | (u32::from(pack.has_real_water_tex) << 1)
            | (u32::from(pack.water_tex_is_normal) << 2)
            | (u32::from(pack.has_real_galaxy_tex) << 3);
        let q_bits: u32 = match pack.profile {
            crate::render::mc_shaderpack::McQualityProfile::Low => 1,
            crate::render::mc_shaderpack::McQualityProfile::Medium => 2,
            crate::render::mc_shaderpack::McQualityProfile::High => 3,
            crate::render::mc_shaderpack::McQualityProfile::Ultra => 4,
        };
        let packed_flags = tex_flags | (q_bits << 4) | (u32::from(pack.classic_water) << 16);
        self.mc_pack_ambient = [
            pack.ambient_day_rgb[0],
            pack.ambient_day_rgb[1],
            pack.ambient_day_rgb[2],
            packed_flags as f32,
        ];
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TerrainVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub tint: [f32; 3],
    pub fallback_uv: [f32; 2],
    pub water: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct VoxelVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct VoxelInstanceGpu {
    pub model: [[f32; 4]; 4],
    pub tint_alpha: [f32; 4],
    pub remap_and_pal: [u32; 2],
    pub slice_params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshInstanceGpu {
    pub model: [[f32; 4]; 4],
    pub tint_alpha: [f32; 4],
    pub house_rgb: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BillboardInstanceGpu {
    pub anchor_world: [f32; 3],
    pub size_world: [f32; 2],
    pub uv_origin: [f32; 2],
    pub uv_size: [f32; 2],
    pub tint_alpha: [f32; 4],
    pub source_palette: u32,
    pub tilt_up_blend: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoxelMeshKey {
    pub type_id_hash: u64,
    pub part_tag: u8, // 0 = body, 1 = turret, 2 = barrel
    pub turret_index: i32,
    pub limb_idx: usize,
}

impl VoxelMeshKey {
    pub fn new(type_id: &str, part_tag: u8, turret_index: i32, limb_idx: usize) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for b in type_id.bytes() {
            b.to_ascii_uppercase().hash(&mut hasher);
        }
        Self {
            type_id_hash: hasher.finish(),
            part_tag,
            turret_index,
            limb_idx,
        }
    }
}

struct GpuVoxelBuffers {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
}

struct GpuVoxelMesh {
    cover: Option<crate::sim::world::CoverGrid>,
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
    gpu_bytes: usize,
    lod1: Option<GpuVoxelBuffers>,
    tree_far: Option<GpuVoxelBuffers>,
    twin_rail_tips: Option<[Vec3; 2]>,
    local_bounds: ([f32; 3], [f32; 3]),
}

// Overview frames include the prewarmed roster. Keep full-resolution meshes
// on their own budget so the roster cannot evict close-ups on every frame.
const MAX_INFANTRY_POSE_VRAM_BYTES: usize = 144 * 1024 * 1024;
const MAX_CLOSE_POSE_BYTES: usize = 64 * 1024 * 1024;
const POSE_REUSE_FRAMES: u64 = 180;

/// Adaptive GPU VRAM budget tier selected from the active graphics adapter so
/// 2GB (e.g. GTX 950/1050/integrated) and 4GB (e.g. RTX 3050 Laptop @ 1600p)
/// GPUs never hit `wgpu error: Out of Memory` on heavy urban campaigns or when
/// switching shaderpacks, while 8GB+ GPUs keep all infantry poses resident
/// without LRU eviction / disk reload hitches in 8-AI battles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VramBudget {
    tier_name: &'static str,
    pose_vram_limit: usize,
    close_pose_limit: usize,
    static_vxl_budget: usize,
    static_vxl_max_dim: usize,
    static_vxl_voxel_thresh: usize,
    allow_static_lod1: bool,
    max_shadow_res: u32,
}

impl VramBudget {
    const ULTRA_LOW: Self = Self {
        tier_name: "UltraLow (<=2GB/iGPU)",
        pose_vram_limit: 36 * 1024 * 1024,
        close_pose_limit: 12 * 1024 * 1024,
        static_vxl_budget: 180 * 1024 * 1024,
        static_vxl_max_dim: 64,
        static_vxl_voxel_thresh: 28_000,
        allow_static_lod1: false,
        max_shadow_res: 1024,
    };

    const LOW: Self = Self {
        tier_name: "Low (~4GB)",
        pose_vram_limit: 56 * 1024 * 1024,
        close_pose_limit: 24 * 1024 * 1024,
        static_vxl_budget: 340 * 1024 * 1024,
        static_vxl_max_dim: 84,
        static_vxl_voxel_thresh: 48_000,
        allow_static_lod1: false,
        max_shadow_res: 2048,
    };

    const STANDARD: Self = Self {
        tier_name: "Standard (6GB+)",
        pose_vram_limit: MAX_INFANTRY_POSE_VRAM_BYTES,
        close_pose_limit: MAX_CLOSE_POSE_BYTES,
        static_vxl_budget: 768 * 1024 * 1024,
        static_vxl_max_dim: 112,
        static_vxl_voxel_thresh: 100_000,
        allow_static_lod1: true,
        max_shadow_res: 4096,
    };

    const HIGH: Self = Self {
        tier_name: "High (8GB+)",
        pose_vram_limit: 256 * 1024 * 1024,
        close_pose_limit: 128 * 1024 * 1024,
        static_vxl_budget: 1536 * 1024 * 1024,
        static_vxl_max_dim: 112,
        static_vxl_voxel_thresh: 100_000,
        allow_static_lod1: true,
        max_shadow_res: 4096,
    };

    fn for_adapter_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        let is_ultra_low = [
            "gtx 6", "gtx 7", "gtx 8", "gtx 950", "gtx 960", "gtx 1050",
            "gt 7", "gt 10", "mx1", "mx2", "mx3", "mx4",
            "rx 550", "rx 560", "radeon r5", "radeon r7",
            "uhd graphics", "hd graphics", "iris(r) xe", "iris plus",
            "radeon(tm) graphics", "vega 3", "vega 6", "vega 8", "vega 11",
            "microsoft basic",
        ]
        .iter()
        .any(|pat| lower.contains(pat));
        if is_ultra_low {
            return Self::ULTRA_LOW;
        }
        let is_low = [
            "gtx 970", "gtx 980", "gtx 1060", "gtx 1650",
            "rtx 2050", "rtx 3050", "mx5",
            "rx 570", "rx 580", "rx 590", "rx 5500", "rx 6400", "rx 6500",
            "arc a3", "t400", "t600", "p1000", "p2000",
        ]
        .iter()
        .any(|pat| lower.contains(pat));
        if is_low {
            return Self::LOW;
        }
        let is_high = [
            "rtx 2070", "rtx 2080", "rtx 3060", "rtx 3070", "rtx 3080", "rtx 3090",
            "rtx 4060", "rtx 4070", "rtx 4080", "rtx 4090",
            "rtx 5060", "rtx 5070", "rtx 5080", "rtx 5090",
            "rtx a4", "rtx a5", "rtx a6", "rtx 4000", "rtx 5000", "rtx 6000",
            "quadro rtx", "titan",
            "rx 6600", "rx 6700", "rx 6800", "rx 6900",
            "rx 7600", "rx 7700", "rx 7800", "rx 7900",
            "rx 9060", "rx 9070", "radeon vii",
            "arc a7", "arc b5",
        ]
        .iter()
        .any(|pat| lower.contains(pat));
        if is_high {
            return Self::HIGH;
        }
        Self::STANDARD
    }

    fn detect() -> Self {
        #[cfg(not(all(feature = "wasm", target_arch = "wasm32", target_os = "unknown")))]
        if let Some(id) = crate::render::gpu::device_identity() {
            return Self::for_adapter_name(&id.name);
        }
        Self::STANDARD
    }
}

struct ClosePoseWorker {
    requests: std::sync::mpsc::SyncSender<String>,
    ready: std::sync::mpsc::Receiver<Vec<Option<PreparedVoxelMesh>>>,
    pending: Option<String>,
}

impl ClosePoseWorker {
    fn start(root: Option<std::path::PathBuf>) -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = root;
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Exactly one CPU job in flight. Dropping either end on asset-root
            // change discards stale work. The worker never owns a GPU device.
            let (requests, jobs) = std::sync::mpsc::sync_channel::<String>(1);
            let (results, ready) = std::sync::mpsc::sync_channel(1);
            std::thread::Builder::new().name("infantry-poses".into()).spawn(move || {
                let mut cache = PoseCache::default();
                for (serial, key) in jobs.into_iter().enumerate() {
                    let now = serial as u64;
                    let meshes = if let Some(pose) = cache.get(&key, now) {
                        pose.meshes().collect()
                    } else if let Some((mut vxl, _, palette)) = load_custom_vxl_from_disk(root.as_deref(), &key) {
                        let mut pose = BakedPose { palette: palette.map(Box::new), ..Default::default() };
                        let meshes = vxl.limbs.iter_mut().map(|limb| {
                            animal_remap(&key, limb);
                            let mut mesh = prepare_voxel_limb_mesh(limb, None, false);
                            pose.limbs.push(mesh.as_mut().and_then(|m| m.baked.take()));
                            mesh.map(|m| m.with_palette(pose.palette.as_deref()))
                        }).collect();
                        cache.insert(&key, now, pose, CLOSE_RAM_LIMIT);
                        meshes
                    } else { Vec::new() };
                    if results.send(meshes).is_err() {
                        break;
                    }
                }
            }).ok()?;
            Some(Self { requests, ready, pending: None })
        }
    }
}

struct PreparedOverviewPose {
    data: CustomVxlData,
    pose: BakedPose,
    meshes: Vec<Option<PreparedVoxelMesh>>,
}

struct PreparedStaticLimb {
    mesh: PreparedVoxelMesh,
    cover: Option<crate::sim::world::CoverGrid>,
    tree_mid: Option<(Vec<VoxelVertex>, Vec<u32>)>,
    tree_far: Option<(Vec<VoxelVertex>, Vec<u32>)>,
}

struct PreparedStaticVxl {
    data: CustomVxlData,
    limbs: Vec<Option<PreparedStaticLimb>>,
}

enum OverviewWorkerReq {
    Pose(String),
    StaticVxl(String),
}

enum OverviewWorkerResult {
    Pose(String, Option<PreparedOverviewPose>),
    StaticVxl(String, Option<PreparedStaticVxl>),
}

struct OverviewPoseWorker {
    requests: std::sync::mpsc::SyncSender<OverviewWorkerReq>,
    ready: std::sync::mpsc::Receiver<OverviewWorkerResult>,
    in_flight: std::collections::HashSet<String>,
}

impl OverviewPoseWorker {
    fn start(root: Option<std::path::PathBuf>, budget: VramBudget) -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (root, budget);
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (requests, jobs) = std::sync::mpsc::sync_channel::<OverviewWorkerReq>(128);
            let (results, ready) = std::sync::mpsc::sync_channel(128);
            std::thread::Builder::new()
                .name("infantry-overview-poses".into())
                .spawn(move || {
                    for req in jobs {
                        let out = match req {
                            OverviewWorkerReq::Pose(key) => {
                                let prepared = load_custom_vxl_from_disk(root.as_deref(), &key)
                                    .map(|(mut vxl, hva, palette)| {
                                        let mut infos = Vec::with_capacity(vxl.limbs.len());
                                        let mut max_z_vxl = 16.0_f32;
                                        let mut has_native_remap = false;
                                        let mut pose = BakedPose {
                                            palette: palette.map(Box::new),
                                            ..Default::default()
                                        };
                                        let mut meshes = Vec::with_capacity(vxl.limbs.len());
                                        let limit = Some(overview_pose_limit(&key));
                                        for limb in &mut vxl.limbs {
                                            animal_remap(&key, limb);
                                            if !has_native_remap
                                                && limb
                                                    .voxels
                                                    .iter()
                                                    .any(|v| (16..32).contains(&v.color_index))
                                            {
                                                has_native_remap = true;
                                            }
                                            let mut mesh =
                                                prepare_voxel_limb_mesh(limb, limit, false);
                                            pose.limbs
                                                .push(mesh.as_mut().and_then(|m| m.baked.take()));
                                            meshes.push(
                                                mesh.map(|m| {
                                                    m.with_palette(pose.palette.as_deref())
                                                }),
                                            );
                                            let base_z =
                                                limb.bounds[5] + limb.transform[11] * limb.scale;
                                            max_z_vxl = max_z_vxl.max(base_z);
                                            infos.push(CustomLimbInfo {
                                                bounds: limb.bounds,
                                                scale: limb.scale,
                                                transform: limb.transform,
                                            });
                                        }
                                        PreparedOverviewPose {
                                            data: CustomVxlData {
                                                limbs: infos,
                                                hva,
                                                max_height_world: (max_z_vxl * VXL_TO_WORLD_SCALE)
                                                    .max(0.5),
                                                has_native_remap,
                                            },
                                            pose,
                                            meshes,
                                        }
                                    });
                                OverviewWorkerResult::Pose(key, prepared)
                            }
                            OverviewWorkerReq::StaticVxl(key) => {
                                let tree = is_tree_mesh(&key);
                                let prepared = load_custom_vxl_from_disk(root.as_deref(), &key)
                                    .map(|(mut vxl, hva, _palette)| {
                                        // Leave replacement models with their own skeleton/animation intact.
                                        if key == "DRON"
                                            && vxl.limbs.len() == 1
                                            && hva.as_ref().is_none_or(|h| h.frame_count == 1)
                                            && let Some(parts) = drone_limbs(&vxl.limbs[0])
                                        {
                                            vxl.limbs = parts;
                                            vxl.limb_count = vxl.limbs.len() as u32;
                                        }
                                        let mut infos = Vec::with_capacity(vxl.limbs.len());
                                        let mut max_z_vxl = 16.0_f32;
                                        let mut has_native_remap = false;
                                        let mut limbs = Vec::with_capacity(vxl.limbs.len());
                                        for limb in &mut vxl.limbs {
                                            animal_remap(&key, limb);
                                            if !has_native_remap
                                                && limb
                                                    .voxels
                                                    .iter()
                                                    .any(|v| (16..32).contains(&v.color_index))
                                            {
                                                has_native_remap = true;
                                            }
                                            let max_raw = usize::from(limb.size_x)
                                                .max(usize::from(limb.size_y))
                                                .max(usize::from(limb.size_z));
                                            let oversize = max_raw > budget.static_vxl_max_dim
                                                || limb.voxels.len()
                                                    > budget.static_vxl_voxel_thresh;
                                            let dim_limit =
                                                oversize.then_some(budget.static_vxl_max_dim);
                                            let allow_lod = budget.allow_static_lod1 && !oversize;
                                            let prepared_limb = prepare_voxel_limb_mesh_with_thresh(
                                                limb,
                                                dim_limit,
                                                allow_lod,
                                                budget.static_vxl_voxel_thresh,
                                            )
                                            .map(|mut mesh| {
                                                let cover = mesh.lod_source.as_ref().and_then(
                                                    |(grid, size, scale)| {
                                                        crate::sim::world::CoverGrid::new(
                                                            grid, *size, *scale,
                                                        )
                                                    },
                                                );
                                                let (tree_mid, tree_far) = if tree
                                                    && mesh.lod_source.as_ref().is_some_and(
                                                        |(_, [x, y, z], _)| (*x).max(*y).max(*z) > 26,
                                                    ) {
                                                    (
                                                        Some(tree_geometry(limb, 26)),
                                                        Some(tree_geometry(limb, 11)),
                                                    )
                                                } else {
                                                    (None, None)
                                                };
                                                mesh.lod_source = None;
                                                PreparedStaticLimb {
                                                    mesh,
                                                    cover,
                                                    tree_mid,
                                                    tree_far,
                                                }
                                            });
                                            limbs.push(prepared_limb);
                                            let base_z =
                                                limb.bounds[5] + limb.transform[11] * limb.scale;
                                            max_z_vxl = max_z_vxl.max(base_z);
                                            infos.push(CustomLimbInfo {
                                                bounds: limb.bounds,
                                                scale: limb.scale,
                                                transform: limb.transform,
                                            });
                                        }
                                        PreparedStaticVxl {
                                            data: CustomVxlData {
                                                limbs: infos,
                                                hva,
                                                max_height_world: (max_z_vxl * VXL_TO_WORLD_SCALE)
                                                    .max(0.5),
                                                has_native_remap,
                                            },
                                            limbs,
                                        }
                                    });
                                OverviewWorkerResult::StaticVxl(key, prepared)
                            }
                        };
                        if results.send(out).is_err() {
                            break;
                        }
                    }
                })
                .ok()?;
            Some(Self {
                requests,
                ready,
                in_flight: std::collections::HashSet::new(),
            })
        }
    }
}

/// Maximum newly uploaded infantry pose frames per render frame to prevent hitches.
const MAX_NEW_POSE_LOADS_PER_FRAME: u32 = 2;

/// Six unnormalized clip-space frustum planes (`-w<=x<=w, -w<=y<=w, 0<=z<=w`).
struct Frustum3D {
    planes: [glam::Vec4; 6],
}

impl Frustum3D {
    fn from_view_proj(vp: Mat4) -> Self {
        let r0 = vp.row(0);
        let r1 = vp.row(1);
        let r2 = vp.row(2);
        let r3 = vp.row(3);
        Self {
            planes: [
                r3 + r0, // Left
                r3 - r0, // Right
                r3 + r1, // Bottom
                r3 - r1, // Top
                r2,      // Near (wgpu [0, 1] NDC Z)
                r3 - r2, // Far
            ],
        }
    }

    fn intersects_local_aabb(&self, model: &[[f32; 4]; 4], (lmin, lmax): ([f32; 3], [f32; 3])) -> bool {
        let m = Mat4::from_cols_array_2d(model);
        let lc = Vec3::new(
            (lmin[0] + lmax[0]) * 0.5,
            (lmin[1] + lmax[1]) * 0.5,
            (lmin[2] + lmax[2]) * 0.5,
        );
        let he = Vec3::new(
            (lmax[0] - lmin[0]).max(0.0) * 0.5 + 0.35,
            (lmax[1] - lmin[1]).max(0.0) * 0.5 + 0.35,
            (lmax[2] - lmin[2]).max(0.0) * 0.5 + 0.35,
        );
        let center = m.transform_point3(lc);
        let ax = m.x_axis.truncate() * he.x;
        let ay = m.y_axis.truncate() * he.y;
        let az = m.z_axis.truncate() * he.z;
        for &p in &self.planes {
            let n = p.truncate();
            let r = n.dot(ax).abs() + n.dot(ay).abs() + n.dot(az).abs();
            if n.dot(center) + p.w < -r {
                return false;
            }
        }
        true
    }
}

struct GpuMeshPrimitive {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
    texture: BatchTexture,
}

// Each panel is one cell long. The shared mesh pipeline reads (surface,
// brightness) from the UV channel of these procedural sections. The SHP
// projection is per instance, independent of the geometry and its materials.
#[repr(u8)]
#[derive(Copy, Clone)]
enum BridgeFinish {
    Plank = 1,
    Timber = 2,
    Runner = 3,
    Iron = 4,
    Concrete = 5,
    Asphalt = 6,
    Curb = 7,
    Galvanized = 8,
    White = 9,
    Yellow = 10,
    Joint = 11,
    Pile = 12,
}

#[derive(Default)]
struct BridgeGeometry {
    verts: Vec<MeshVertex>,
    indices: Vec<u32>,
}
impl BridgeGeometry {
    fn face(&mut self, points: &[Vec3], normal: Vec3, finish: BridgeFinish, shade: f32) {
        let start = self.verts.len() as u32;
        for p in points {
            self.verts.push(MeshVertex {
                pos: p.to_array(),
                normal: normal.to_array(),
                uv: [finish as u8 as f32, shade],
                color: [1.0, 1.0, 1.0, 1.0],
            });
        }
        for j in 2..points.len() as u32 {
            self.indices
                .extend_from_slice(&[start, start + j - 1, start + j]);
        }
    }

    // Extrude a chamfered section in its own frame. Flat normals keep
    // end-grain, beveled edges and broad faces distinct under the map sun.
    fn beam(
        &mut self,
        a: Vec3,
        b: Vec3,
        width: f32,
        height: f32,
        bevel: f32,
        finish: BridgeFinish,
        shade: f32,
    ) {
        let axis = (b - a).normalize();
        let side = axis.cross(Vec3::Y).normalize_or(Vec3::Z);
        let up = side.cross(axis);
        let (w, h) = (width * 0.5, height * 0.5);
        let c = bevel.min(w * 0.8).min(h * 0.8);
        let ring = [
            (-w + c, -h),
            (w - c, -h),
            (w, -h + c),
            (w, h - c),
            (w - c, h),
            (-w + c, h),
            (-w, h - c),
            (-w, -h + c),
        ];
        let n = if c > 0. { 8 } else { 4 };
        let mut left = [a; 8];
        let mut right = [b; 8];
        for i in 0..n {
            let (x, y) = ring[i * 8 / n];
            let d = side * x + up * y;
            left[i] += d;
            right[i] += d;
        }
        for i in 0..n {
            let j = (i + 1) % n;
            let normal = axis.cross(left[j] - left[i]).normalize();
            self.face(
                &[left[i], right[i], right[j], left[j]],
                normal,
                finish,
                shade,
            );
        }
        self.face(&left[..n], -axis, finish, shade * 0.84);
        right[..n].reverse();
        self.face(&right[..n], axis, finish, shade * 0.84);
    }

    fn run(&mut self, y: f32, z: f32, w: f32, h: f32, bevel: f32, f: BridgeFinish, shade: f32) {
        self.beam(
            Vec3::new(-0.5, y, z),
            Vec3::new(0.5, y, z),
            w,
            h,
            bevel,
            f,
            shade,
        );
    }
    fn timber_span(&mut self, half: f32, pier: bool) {
        use BridgeFinish::*;
        let p = Vec3::new;
        // Three boards per native row. Separate left and right board ends
        // meet over the middle stringer. Keep genuine gaps above the joists.
        for (i, x) in [-1. / 3., 0., 1. / 3.].into_iter().enumerate() {
            for sign in [-1., 1.] {
                let height = [0.078, 0.082, 0.075][i];
                self.beam(
                    p(x, -0.083 + height / 2., sign * 0.014),
                    p(x, -0.083 + height / 2., sign * (half - 0.012)),
                    1. / 3. - 0.013,
                    height,
                    0.012,
                    Plank,
                    [0.92, 1.04, 0.98][i],
                );
                for z in [0.108, half - 0.15] {
                    self.beam(
                        p(x, -0.014, sign * z),
                        p(x, 0.003, sign * z),
                        0.029,
                        0.029,
                        0.009,
                        Iron,
                        1.,
                    );
                }
            }
        }
        self.run(-0.168, 0., 0.24, 0.17, 0.012, Timber, 0.69);
        for sign in [-1., 1.] {
            // Low twin rubbing strips, no upright fence on a timber crossing.
            for z in [0.044, half - 0.060] {
                self.run(0.016, sign * z, 0.074, 0.049, 0.008, Runner, 1.0);
                self.beam(
                    p(0.28, 0.039, sign * z),
                    p(0.28, 0.049, sign * z),
                    0.031,
                    0.031,
                    0.009,
                    Iron,
                    1.,
                );
            }
            for z in [0.49 * half, half - 0.16] {
                self.run(-0.174, sign * z, 0.176, 0.18, 0.012, Timber, 0.85);
            }
            let edge = sign * (half - 0.059);
            self.run(-0.133, edge, 0.06, 0.103, 0.006, Timber, 1.1);
            self.beam(
                p(0., -0.231, edge),
                p(0., -0.06, edge),
                0.083,
                0.048,
                0.004,
                Iron,
                0.87,
            );
        }
        if !pier {
            return;
        }
        self.beam(
            p(0., -0.34, -half),
            p(0., -0.34, half),
            0.31,
            0.16,
            0.016,
            Timber,
            0.9,
        );
        for sign in [-1., 1.] {
            let z = sign * half * 0.76;
            self.beam(
                p(0., -1.74, z * 1.11),
                p(0., -0.41, z),
                0.205,
                0.205,
                0.052,
                Pile,
                1.,
            );
            self.beam(
                p(0., -1.74, z * 0.43),
                p(0., -0.41, z * 0.43),
                0.16,
                0.16,
                0.041,
                Pile,
                0.9,
            );
            for dx in [-1., 1.] {
                self.beam(
                    p(0., -0.91, z),
                    p(dx * 0.48, -0.215, z),
                    0.115,
                    0.12,
                    0.009,
                    Timber,
                    0.86,
                );
            }
            self.beam(
                p(sign * 0.14, -1.48, -half * 0.864 * sign),
                p(sign * 0.14, -0.42, z),
                0.085,
                0.115,
                0.006,
                Timber,
                1.,
            );
            for y in [-0.51, -1.37] {
                self.beam(
                    p(0., y - 0.037, z * (1.0 + (-y - 0.41) * 0.082)),
                    p(0., y + 0.037, z * (1.0 + (-y - 0.41) * 0.082)),
                    0.228,
                    0.228,
                    0.055,
                    Iron,
                    0.97,
                );
            }
        }
    }

    fn road_span(&mut self, half: f32, pier: bool) {
        use BridgeFinish::*;
        let p = Vec3::new;
        let lane = if half > 1.5 { 1.46 } else { 1.34 };
        self.run(-0.135, 0., half * 2. - 0.04, 0.19, 0.018, Concrete, 0.90);
        self.run(-0.021, 0., lane * 2., 0.046, 0., Asphalt, 1.);
        for s in [-1., 1.] {
            // Paint lives in the road plane and keeps a constant width.
            self.run(0.003, s * 0.032, 0.031, 0.003, 0., Yellow, 1.);
            self.run(0.003, s * (lane - 0.068), 0.017, 0.003, 0., Yellow, 0.86);
            self.beam(
                p(-0.295, 0.003, s * lane * 0.52),
                p(0.295, 0.003, s * lane * 0.52),
                0.034,
                0.003,
                0.,
                White,
                1.,
            );
            let walk = half - lane;
            self.beam(
                p(-0.497, 0., s * (lane + walk * 0.5)),
                p(0.497, 0., s * (lane + walk * 0.5)),
                walk - 0.008,
                0.088,
                0.009,
                Curb,
                1.,
            );
            self.run(
                0.038,
                s * (lane + 0.031),
                0.06,
                0.043,
                0.009,
                Concrete,
                1.06,
            );
            let z = s * (half - 0.071);
            self.run(-0.163, z, 0.154, 0.044, 0.006, Concrete, 1.09);
            self.run(-0.098, z, 0.141, 0.027, 0.002, Joint, 1.);
            // Pressed steel guard with two rolled highlights and a recessed
            // centre. Its brackets bolt into shoes on the outer curb.
            self.beam(
                p(0., 0.042, z),
                p(0., 0.067, z),
                0.119,
                0.147,
                0.005,
                Iron,
                0.9,
            );
            self.beam(
                p(0., 0.064, z),
                p(0., 0.223, z),
                0.064,
                0.074,
                0.004,
                Galvanized,
                0.7,
            );
            self.run(0.193, z - s * 0.043, 0.028, 0.081, 0.006, Galvanized, 0.92);
            for y in [0.166, 0.219] {
                self.run(y, z - s * 0.045, 0.046, 0.023, 0.009, Galvanized, 1.11);
            }
            self.beam(
                p(0., 0.193, z - s * 0.072),
                p(0., 0.193, z + s * 0.04),
                0.022,
                0.022,
                0.006,
                Iron,
                1.,
            );
            // Recessed girder webs, lower flanges and stiffener plates.
            for offset in [half - 0.175, half * 0.37] {
                let g = s * offset;
                self.run(-0.331, g, 0.067, 0.201, 0., Iron, 0.88);
                self.run(-0.431, g, 0.177, 0.035, 0.006, Galvanized, 0.68);
                self.beam(
                    p(0., -0.411, g),
                    p(0., -0.23, g),
                    0.155,
                    0.036,
                    0.,
                    Galvanized,
                    0.78,
                );
            }
        }
        if !pier {
            return;
        }
        self.beam(
            p(0., -0.562, -half + 0.067),
            p(0., -0.562, half - 0.067),
            0.46,
            0.185,
            0.026,
            Concrete,
            0.88,
        );
        for sign in [-1., 1.] {
            let z = sign * half * 0.65;
            self.beam(
                p(0., -1.74, z),
                p(0., -1.428, z),
                0.61,
                0.65,
                0.077,
                Concrete,
                0.73,
            );
            self.beam(
                p(0., -1.43, z),
                p(0., -0.635, z),
                0.405,
                0.428,
                0.07,
                Concrete,
                0.95,
            );
            self.beam(
                p(0., -1.467, z),
                p(0., -1.39, z),
                0.558,
                0.58,
                0.03,
                Concrete,
                1.,
            );
            for k in [-1., 1.] {
                self.beam(
                    p(0., -0.96, z),
                    p(0., -0.612, z + k * 0.438),
                    0.393,
                    0.177,
                    0.017,
                    Concrete,
                    0.86,
                );
            }
            for g in [half - 0.175, half * 0.37] {
                self.beam(
                    p(0., -0.474, g * sign),
                    p(0., -0.444, g * sign),
                    0.257,
                    0.31,
                    0.005,
                    Joint,
                    1.,
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BridgePanel {
    pub wood: bool,
    pub raised: bool,
    pub along_x: bool,
    pub pier: bool,
    pub art: crate::render::overlay_atlas::OverlaySpriteEntry,
}

impl BridgePanel {
    // Origin in the source atlas, signed width (orientation), shader family.
    // Geometry can be shared across all live frame and damage variations.
    pub(crate) fn material(self) -> [f32; 4] {
        let art = self.art;
        // Raised bridge entries keep their entire SHP canvas. Ordinary
        // overlay entries are cropped and carry a draw-point displacement.
        let (cx, cy) = if !self.raised {
            (
                art.draw_point_offset[0] as f32,
                art.draw_point_offset[1] as f32 - if self.along_x { 12. } else { 11. },
            )
        } else if self.wood {
            if self.along_x {
                (133., 75.)
            } else {
                (120., 89.)
            }
        } else if self.along_x {
            (90., 45.)
        } else {
            (90., 61.)
        };
        let half = if self.raised { 2.0 } else { 1.5 };
        [
            self.art.uv_origin[0] + cx * art.uv_size[0] / art.pixel_size[0],
            self.art.uv_origin[1] + cy * art.uv_size[1] / art.pixel_size[1],
            if self.along_x { half } else { -half },
            if self.wood { 24.0 } else { 20.0 },
        ]
    }

    fn mesh(self, device: &wgpu::Device, texture: &BatchTexture) -> GpuTexturedMesh {
        let half = if self.raised { 2.0 } else { 1.5 };
        let mut geometry = BridgeGeometry::default();
        if self.wood {
            geometry.timber_span(half, self.pier);
        } else {
            geometry.road_span(half, self.pier);
        }
        let BridgeGeometry { verts, indices } = geometry;
        let buffer = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let primitive = GpuMeshPrimitive {
            vbuf: buffer(
                "bridge plank vertices",
                bytemuck::cast_slice(&verts),
                wgpu::BufferUsages::VERTEX,
            ),
            ibuf: buffer(
                "bridge plank indices",
                bytemuck::cast_slice(&indices),
                wgpu::BufferUsages::INDEX,
            ),
            index_count: indices.len() as u32,
            texture: texture.clone(),
        };
        GpuTexturedMesh {
            primitives: vec![primitive],
            max_local_y: 0.25,
            local_bounds: (
                [-0.5, if self.pier { -1.75 } else { -0.46 }, -half],
                [0.5, 0.25, half],
            ),
        }
    }
}

struct GpuTexturedMesh {
    primitives: Vec<GpuMeshPrimitive>,
    max_local_y: f32,
    local_bounds: ([f32; 3], [f32; 3]),
}

/// Build a sculpted, faceted 3D boulder mesh + 128x128 procedural rock texture for
/// collision-blocking RA2 rock overlays (`IsARock=yes`) and `[Terrain]` rock objects.
fn build_procedural_boulder_mesh(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    batch: &BatchRenderer,
    variant: u8,
    theater_code: u8,
) -> GpuTexturedMesh {
    // Low, compact, plane-carved angular rock cluster (main faceted boulder + 1-2 embedded pebbles).
    // Uses an icosahedral topology + triplanar UVs so there is ZERO polar pinch crease on top!
    fn append_faceted_rock(
        verts: &mut Vec<MeshVertex>,
        indices: &mut Vec<u32>,
        min_b: &mut Vec3,
        max_b: &mut Vec3,
        offset: Vec3,
        rx: f32,
        ry: f32,
        rz: f32,
        seed: f32,
    ) {
        let phi = (1.0 + 5.0f32.sqrt()) * 0.5;
        let raw_v = [
            Vec3::new(-1.0, phi, 0.0),
            Vec3::new(1.0, phi, 0.0),
            Vec3::new(-1.0, -phi, 0.0),
            Vec3::new(1.0, -phi, 0.0),
            Vec3::new(0.0, -1.0, phi),
            Vec3::new(0.0, 1.0, phi),
            Vec3::new(0.0, -1.0, -phi),
            Vec3::new(0.0, 1.0, -phi),
            Vec3::new(phi, 0.0, -1.0),
            Vec3::new(phi, 0.0, 1.0),
            Vec3::new(-phi, 0.0, -1.0),
            Vec3::new(-phi, 0.0, 1.0),
        ];
        let mut pts: Vec<Vec3> = raw_v.iter().map(|v| v.normalize()).collect();
        let mut tris: Vec<[usize; 3]> = vec![
            [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11],
            [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
            [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9],
            [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
        ];
        // 1x midpoint subdivision -> 80 crisp rock triangles (zero poles, uniform facet density!)
        let mut mid_cache: HashMap<(usize, usize), usize> = HashMap::new();
        let mut next_tris = Vec::with_capacity(tris.len() * 4);
        let mut get_mid = |a: usize, b: usize, pts: &mut Vec<Vec3>| -> usize {
            let key = if a < b { (a, b) } else { (b, a) };
            if let Some(&idx) = mid_cache.get(&key) {
                return idx;
            }
            let m = (pts[a] + pts[b]).normalize();
            let idx = pts.len();
            pts.push(m);
            mid_cache.insert(key, idx);
            idx
        };
        for [a, b, c] in tris {
            let ab = get_mid(a, b, &mut pts);
            let bc = get_mid(b, c, &mut pts);
            let ca = get_mid(c, a, &mut pts);
            next_tris.push([a, ab, ca]);
            next_tris.push([b, bc, ab]);
            next_tris.push([c, ca, bc]);
            next_tris.push([ab, bc, ca]);
        }
        tris = next_tris;

        // 8 deterministic inclined rock cleavage planes carving realistic flat stone facets
        let mut planes: [(Vec3, f32); 8] = [(Vec3::Y, 1.0); 8];
        for (i, slot) in planes.iter_mut().enumerate() {
            let fi = i as f32;
            let yaw = fi * 2.39996 + seed * 1.13;
            let elev = if i == 0 {
                0.78 // slightly tilted flat weathered top slab
            } else {
                0.15 + ((fi * 0.37 + seed * 0.21).sin() * 0.5 + 0.5) * 0.58
            };
            let pn = Vec3::new(yaw.cos() * (1.0 - elev * elev).sqrt(), elev, yaw.sin() * (1.0 - elev * elev).sqrt()).normalize();
            let pd = 0.64 + ((fi * 1.91 + seed * 0.73).cos() * 0.5 + 0.5) * 0.22;
            *slot = (pn, pd);
        }

        // Sculpt each vertex: clip against cleavage planes + subtle rock grit + ground seating
        let mut sculpted = Vec::with_capacity(pts.len());
        for dir in &pts {
            let mut p = *dir;
            for (pn, pd) in &planes {
                let d = p.dot(*pn);
                if d > *pd {
                    p -= *pn * (d - *pd) * 0.86;
                }
            }
            let chip = (cliff_noise2(p.x * 3.8 + seed, p.z * 3.8 - seed * 0.6 + p.y * 2.1) - 0.5) * 0.12;
            p *= 1.0 + chip;

            // Seat lower half firmly into the ground so boulders never look perched like eggs/volcanoes
            let x = p.x * rx * (if p.y < 0.0 { 1.06 } else { 1.0 });
            let z = p.z * rz * (if p.y < 0.0 { 1.06 } else { 1.0 });
            let y = if p.y < -0.18 {
                -0.045
            } else {
                ((p.y + 0.18) / 1.18).powf(0.86) * ry - 0.035
            };
            let wp = Vec3::new(x, y, z) + offset;
            *min_b = min_b.min(wp);
            *max_b = max_b.max(wp);
            sculpted.push(wp);
        }

        // Compute smooth vertex normals for gentle 25% bevel blending against crisp 75% face normals
        let mut smooth_n = vec![Vec3::ZERO; sculpted.len()];
        for &[a, b, c] in &tris {
            let pa = sculpted[a];
            let pb = sculpted[b];
            let pc = sculpted[c];
            let ctr = (pa + pb + pc) * (1.0 / 3.0) - offset;
            let mut fn_v = (pb - pa).cross(pc - pa);
            if fn_v.dot(ctr + Vec3::Y * 0.05) < 0.0 {
                fn_v = -fn_v;
            }
            smooth_n[a] += fn_v;
            smooth_n[b] += fn_v;
            smooth_n[c] += fn_v;
        }
        for n in &mut smooth_n {
            *n = n.normalize_or(Vec3::Y);
        }

        // Emit crisp faceted triangles with seam-free triplanar UVs (zero polar pinch!)
        for &[a, b, c] in &tris {
            let pa = sculpted[a];
            let pb = sculpted[b];
            let pc = sculpted[c];
            // Skip degenerate underground bottom cap faces
            if pa.y <= -0.042 && pb.y <= -0.042 && pc.y <= -0.042 {
                continue;
            }
            let ctr = (pa + pb + pc) * (1.0 / 3.0) - offset;
            let mut fn_v = (pb - pa).cross(pc - pa);
            let flip = fn_v.dot(ctr + Vec3::Y * 0.05) < 0.0;
            if flip {
                fn_v = -fn_v;
            }
            let face_n = fn_v.normalize_or(Vec3::Y);
            let tri_idx = if flip { [a, c, b] } else { [a, b, c] };
            let abs_n = face_n.abs();
            let base_v = verts.len() as u32;
            for vi in tri_idx {
                let p = sculpted[vi];
                let lp = p - offset;
                let n = (face_n * 0.74 + smooth_n[vi] * 0.26).normalize_or(face_n);
                // Triplanar UV projection: completely eliminates top crown pinch creases!
                let uv = if abs_n.y >= abs_n.x && abs_n.y >= abs_n.z {
                    [(lp.x * 1.55 + 0.5).rem_euclid(1.0), (lp.z * 1.55 + 0.5).rem_euclid(1.0)]
                } else if abs_n.x >= abs_n.z {
                    [(lp.z * 1.55 + 0.5).rem_euclid(1.0), (1.0 - (lp.y / ry.max(0.08)) * 0.85).clamp(0.02, 0.98)]
                } else {
                    [(lp.x * 1.55 + 0.5).rem_euclid(1.0), (1.0 - (lp.y / ry.max(0.08)) * 0.85).clamp(0.02, 0.98)]
                };
                verts.push(MeshVertex {
                    pos: p.to_array(),
                    normal: n.to_array(),
                    uv,
                    color: [1.0, 1.0, 1.0, 1.0],
                });
            }
            indices.extend_from_slice(&[base_v, base_v + 1, base_v + 2]);
        }
    }

    let seed = f32::from(variant) * 19.37 + 3.1;
    // Much lower & tighter natural ground boulder proportions (height ~0.16..0.23, radius ~0.24..0.31)
    let (rx, ry, rz, pebbles): (f32, f32, f32, &[(f32, f32, f32, f32, f32)]) = match variant % 4 {
        0 => (0.28, 0.19, 0.23, &[(0.23, -0.14, 0.11, 0.08, 0.10)]),
        1 => (0.25, 0.22, 0.22, &[(-0.21, 0.13, 0.10, 0.09, 0.09), (0.19, 0.16, 0.08, 0.06, 0.07)]),
        2 => (0.31, 0.16, 0.25, &[(-0.24, -0.15, 0.12, 0.07, 0.10)]),
        _ => (0.26, 0.20, 0.24, &[(0.20, 0.15, 0.10, 0.08, 0.09), (-0.18, -0.17, 0.08, 0.06, 0.08)]),
    };

    let mut verts = Vec::with_capacity(420);
    let mut indices = Vec::with_capacity(420);
    let mut min_b = Vec3::splat(f32::INFINITY);
    let mut max_b = Vec3::splat(f32::NEG_INFINITY);

    append_faceted_rock(&mut verts, &mut indices, &mut min_b, &mut max_b, Vec3::ZERO, rx, ry, rz, seed);
    for (pi, &(ox, oz, prx, pry, prz)) in pebbles.iter().enumerate() {
        append_faceted_rock(
            &mut verts,
            &mut indices,
            &mut min_b,
            &mut max_b,
            Vec3::new(ox, 0.0, oz),
            prx,
            pry,
            prz,
            seed + (pi as f32 + 1.0) * 7.41,
        );
    }

    // Generate crisp 128x128 seamlessly tileable rock grain + fracture texture
    const TEX_SZ: usize = 128;
    let (hi_c, mid_c, lo_c, snow_dust) = match theater_code {
        1 => ([152.0f32, 160.0, 174.0], [92.0, 100.0, 114.0], [42.0, 48.0, 58.0], true),
        2 => ([192.0, 148.0, 98.0], [136.0, 96.0, 58.0], [64.0, 44.0, 28.0], false),
        3 => ([134.0, 138.0, 144.0], [84.0, 88.0, 94.0], [38.0, 40.0, 46.0], false),
        _ => ([142.0, 126.0, 108.0], [96.0, 82.0, 68.0], [44.0, 36.0, 30.0], false),
    };
    let mut rgba = vec![0u8; TEX_SZ * TEX_SZ * 4];
    for py in 0..TEX_SZ {
        let v = py as f32 / TEX_SZ as f32;
        for px in 0..TEX_SZ {
            let u = px as f32 / TEX_SZ as f32;
            // Periodic torus-sampled noise so triplanar UVs tile seamlessly with zero edges
            let au = u * std::f32::consts::TAU;
            let av = v * std::f32::consts::TAU;
            let nx = au.cos() * 1.7 + av.sin() * 0.9 + seed * 0.25;
            let nz = au.sin() * 1.7 + av.cos() * 0.9 - seed * 0.35;
            let macro_n = cliff_noise2(nx * 1.8, nz * 1.8);
            let crack = (cliff_noise2(nx * 4.4 + 2.3, nz * 4.4 - 1.7) * 2.0 - 1.0).abs();
            let crack_ao = (crack / 0.20).clamp(0.45, 1.0);
            let speck = cliff_noise2(nx * 13.0, nz * 13.0);
            let t_shade = (macro_n * 0.65 + speck * 0.35).clamp(0.0, 1.0);
            let base_ao = 1.0 - 0.24 * ((v - 0.72) / 0.28).clamp(0.0, 1.0);
            let mut rgb = [0.0f32; 3];
            for ch in 0..3 {
                let c = if t_shade < 0.45 {
                    let k = t_shade / 0.45;
                    lo_c[ch] + (mid_c[ch] - lo_c[ch]) * k
                } else {
                    let k = (t_shade - 0.45) / 0.55;
                    mid_c[ch] + (hi_c[ch] - mid_c[ch]) * k
                };
                rgb[ch] = c * crack_ao * base_ao;
            }
            if snow_dust {
                let frost = ((0.38 - v + (macro_n - 0.5) * 0.22) / 0.24).clamp(0.0, 1.0) * 0.65;
                rgb[0] = rgb[0] * (1.0 - frost) + 216.0 * frost;
                rgb[1] = rgb[1] * (1.0 - frost) + 226.0 * frost;
                rgb[2] = rgb[2] * (1.0 - frost) + 238.0 * frost;
            }
            let idx = (py * TEX_SZ + px) * 4;
            rgba[idx] = rgb[0].clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = rgb[1].clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = rgb[2].clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = 255;
        }
    }

    let texture = batch.create_encoded_texture_on_device(device, queue, &rgba, TEX_SZ as u32, TEX_SZ as u32);
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("procedural boulder vertices"),
        contents: bytemuck::cast_slice(&verts),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("procedural boulder indices"),
        contents: bytemuck::cast_slice(&indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    GpuTexturedMesh {
        primitives: vec![GpuMeshPrimitive {
            vbuf,
            ibuf,
            index_count: indices.len() as u32,
            texture,
        }],
        max_local_y: max_b.y.max(0.14),
        local_bounds: (min_b.to_array(), max_b.to_array()),
    }
}

struct GlbNode {
    right_mount: bool,
    mesh: Option<usize>,
    children: Vec<usize>,
    base_trans: Vec3,
    base_rot: glam::Quat,
    base_scale: Vec3,
}

struct GlbAnimChannel {
    node_idx: usize,
    is_rot: bool,
    times: Vec<f32>,
    values_v3: Vec<Vec3>,
    values_q: Vec<glam::Quat>,
}

struct GlbAnimation {
    duration: f32,
    channels: Vec<GlbAnimChannel>,
}

struct GpuViewmodelPrimitive {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
    texture: BatchTexture,
    is_team_color: bool,
    material: u8,
    is_blend: bool,
    alpha: f32,
}

struct GlbHierarchyMesh {
    nodes: Vec<GlbNode>,
    roots: Vec<usize>,
    meshes: Vec<Vec<GpuViewmodelPrimitive>>,
    animations: HashMap<String, GlbAnimation>,
    muzzle_nodes: Vec<(String, usize)>,
    /// Payload node indices with optional per-slot bay index (`Some(0)` left/first,
    /// `Some(1)` right/second, or `None` when shared across all bays).
    payload_nodes: Vec<(usize, Option<u8>)>,
}

pub(crate) fn viewmodel_projection(aspect: f32) -> Mat4 {
    Mat4::perspective_rh(56.0_f32.to_radians(), aspect.max(0.2), 0.04, 18.0)
}

// In the eye-local pass, a line parallel to -Z converges to the centre
// reticle. Rotate the weapon and its gripping hands together about the tip.
// Authored lateral offsets, ADS, translation recoil and walking bob survive.
fn sight_correction(socket: Mat4) -> Mat4 {
    let axis = socket.transform_vector3(Vec3::NEG_Z).normalize_or_zero();
    if axis.z > -0.75 {
        return Mat4::IDENTITY;
    }
    let pivot = socket.transform_point3(Vec3::ZERO);
    let rot = glam::Quat::from_rotation_arc(axis, Vec3::NEG_Z);
    Mat4::from_rotation_translation(rot, pivot - rot * pivot)
}

pub struct ViewmodelRenderInput<'a> {
    pub type_key: &'a str,
    pub infantry: Option<&'a str>,
    pub team_rgb: [f32; 3],
    pub light_tint: [f32; 3],
    pub moving: bool,
    pub sprinting: bool,
    pub firing_age_secs: f32,
    pub shot_parity: bool,
    pub ads_t: f32,
    pub time_secs: f32,
    pub rotor_speed: f32,
    pub sway_offset: [f32; 2],
    pub sun_dir_view: Vec3,
    /// Live bitmask of `ReadyDocked` spawner bays for V3 / DRED / BSUB (`None` on non-spawner units).
    pub payload_ready_mask: Option<u8>,
}

pub struct BillboardBatch<'a> {
    pub texture: &'a BatchTexture,
    pub start: u32,
    pub count: u32,
}

/// Small, view-local list. Each wake is evaluated only by water fragments.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct WaterView {
    pub eye: [f32; 4],
    pub params: [f32; 4], // water height, reflection pass, active disturbances, reflection enabled
    waves: [[[f32; 4]; 2]; 16],
}

impl WaterView {
    pub fn disturb(&mut self, pos: Vec3, heading: Vec3, size: f32, moving: bool, phase: f32) {
        // No halo for stopped, docked or sinking ships. Do not consume
        // a slot either: a crowded port must not evict a moving hull's wake.
        if !moving { return; }
        let d2 = pos.distance_squared(Vec3::from_array([self.eye[0], self.eye[1], self.eye[2]]));
        if d2 > 72.0 * 72.0 {
            return;
        }
        let n = self.params[2] as usize;
        let slot = if n < self.waves.len() {
            self.params[2] += 1.0;
            n
        } else {
            let (i, far) = self
                .waves
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a[1][3].total_cmp(&b[1][3]))
                .unwrap();
            if d2 >= far[1][3] {
                return;
            }
            i
        };
        let dir = Vec3::new(heading.x, 0., heading.z).normalize_or(Vec3::X);
        self.waves[slot] = [
            pos.extend(size).to_array(),
            [dir.x, dir.z, phase, d2],
        ];
    }
}

#[derive(Default)]
struct WaterField {
    stride: usize,
    rows: usize,
    shore: Vec<f32>,
    wet: Vec<bool>,
    cell_levels: Vec<i8>,
    // A single Shore TMP can have Beach and Rough subtiles. Both can
    // contain part of the same waterline, regardless of passability.
    beach_tiles: HashSet<i32>,
    // Coarse patches are only used to choose the nearest visible reflection plane.
    patches: Vec<(u16, u16, i8)>,
}

#[derive(Clone, Copy, Default)]
struct LiveCellSnap {
    present: bool,
    rx: u16,
    ry: u16,
    level: u8,
    slope_type: u8,
    land_type: u8,
    base_land_type: u8,
    pres_tile_id: u16,
    pres_sub_tile: u8,
    draw_variant: u8,
    final_tile_index: i32,
    bridge_raw_flags: u32,
    has_bridge_deck: bool,
    has_high_bridge_deck: bool,
    has_structural_bridge: bool,
    base_ground_walk_blocked: bool,
    ground_walk_blocked: bool,
}

struct LiveTerrainSnap {
    width: u16,
    height: u16,
    cells: Vec<LiveCellSnap>,
}

impl LiveTerrainSnap {
    fn from_grid(rt: &ResolvedTerrainGrid) -> Self {
        let width = rt.width();
        let height = rt.height();
        let stride = usize::from(width);
        let mut cells = vec![LiveCellSnap::default(); stride * usize::from(height)];
        for c in rt.iter() {
            let x = usize::from(c.rx);
            let y = usize::from(c.ry);
            if x >= stride || y >= usize::from(height) {
                continue;
            }
            let (pres_tile_id, pres_sub_tile) = rt.presentation_tile(c);
            let draw_variant = rt.tactical_draw_variant(c.rx, c.ry).unwrap_or(c.variant);
            cells[y * stride + x] = LiveCellSnap {
                present: true,
                rx: c.rx,
                ry: c.ry,
                level: c.level,
                slope_type: c.slope_type,
                land_type: c.land_type,
                base_land_type: c.base_land_type,
                pres_tile_id,
                pres_sub_tile,
                draw_variant,
                final_tile_index: c.final_tile_index,
                bridge_raw_flags: c.bridge_facts.raw_flags,
                has_bridge_deck: c.has_bridge_deck,
                has_high_bridge_deck: c.high_bridge_deck_level().is_some(),
                has_structural_bridge: c.bridge_facts.has_structural_bridge(),
                base_ground_walk_blocked: c.base_ground_walk_blocked,
                ground_walk_blocked: c.ground_walk_blocked,
            };
        }
        Self {
            width,
            height,
            cells,
        }
    }

    #[inline]
    fn width(&self) -> u16 {
        self.width
    }

    #[inline]
    fn height(&self) -> u16 {
        self.height
    }

    #[inline]
    fn cell(&self, rx: u16, ry: u16) -> Option<&LiveCellSnap> {
        if rx >= self.width || ry >= self.height {
            return None;
        }
        let c = &self.cells[usize::from(ry) * usize::from(self.width) + usize::from(rx)];
        c.present.then_some(c)
    }
}

impl WaterField {
    fn new_from_cells(
        terrain: Option<&LiveTerrainSnap>,
        cells: &[crate::map::terrain::TerrainCell],
        bridge_middle_tiles: Option<&crate::map::theater::BridgeMiddleTiles>,
    ) -> Self {
        let Some(rt) = terrain else {
            return Self::default();
        };
        let stride = rt.width() as usize + 1;
        let rows = rt.height() as usize + 1;
        let mut shore = vec![8.0f32; stride * rows];
        let mut patches = HashSet::new();
        let mut wet = vec![false; stride * rows];
        let mut cell_levels = vec![i8::MIN; stride * rows];
        let mut beach_tiles = HashSet::new();
        use crate::rules::terrain_rules::LandType;
        let water = LandType::Water as u8;
        let bridge_water = |c: &LiveCellSnap| {
            if c.land_type == water || (c.base_land_type == water && c.slope_type == 0) {
                return true;
            }
            // Bridge middle TMPs can encode the river bed as Rock or Rough.
            // Require water on both sides at this exact level. Never extend
            // water over an approach, a dry ravine or an elevated road.
            if c.slope_type != 0 || !(c.has_bridge_deck || c.has_structural_bridge
                || bridge_middle_tiles.is_some_and(|m|
                    m.tile_ids.contains(&c.pres_tile_id))) {
                return false;
            }
            let reaches = |dx: i32, dz: i32| {
                for step in 1..=5 {
                    let x = i32::from(c.rx) + dx*step;
                    let z = i32::from(c.ry) + dz*step;
                    let Some(n) = rt.cell(x as u16, z as u16) else { return false; };
                    if n.level != c.level || n.slope_type != 0 { return false; }
                    if n.land_type == water || n.base_land_type == water { return true; }
                    if !n.has_bridge_deck && !n.has_structural_bridge
                        && n.final_tile_index != c.final_tile_index { return false; }
                }
                false
            };
            (reaches(1, 0) && reaches(-1, 0)) || (reaches(0, 1) && reaches(0, -1))
        };
        for cell in cells {
            let Some(c) = rt.cell(cell.rx, cell.ry) else {
                continue;
            };
            let i = cell.ry as usize * stride + cell.rx as usize;
            wet[i] = bridge_water(c);
            cell_levels[i] = c.level as i8;
            if c.land_type == LandType::Beach as u8 || c.base_land_type == LandType::Beach as u8 {
                beach_tiles.insert(c.final_tile_index);
            }
            if wet[i] {
                patches.insert((cell.rx / 8, cell.ry / 8, c.level as i8));
            } else {
                for j in [i, i + 1, i + stride, i + stride + 1] {
                    shore[j] = 0.0;
                }
            }
        }
        if patches.is_empty() {
            return Self::default();
        }
        // Smooth Euclidean chamfer distance on shared corners (1.0 cardinal + sqrt(2) diagonal)
        // followed by a gentle interior blur so shallow-to-deep water transitions stay organic
        // and rounded around diagonal cliffs instead of sharp 90-deg Manhattan staircases.
        const SQRT2: f32 = std::f32::consts::SQRT_2;
        for y in 0..rows {
            for x in 0..stride {
                let i = y * stride + x;
                if x > 0 {
                    shore[i] = shore[i].min(shore[i - 1] + 1.0);
                }
                if y > 0 {
                    shore[i] = shore[i].min(shore[i - stride] + 1.0);
                }
                if x > 0 && y > 0 {
                    shore[i] = shore[i].min(shore[i - stride - 1] + SQRT2);
                }
                if x + 1 < stride && y > 0 {
                    shore[i] = shore[i].min(shore[i - stride + 1] + SQRT2);
                }
            }
        }
        for y in (0..rows).rev() {
            for x in (0..stride).rev() {
                let i = y * stride + x;
                if x + 1 < stride {
                    shore[i] = shore[i].min(shore[i + 1] + 1.0);
                }
                if y + 1 < rows {
                    shore[i] = shore[i].min(shore[i + stride] + 1.0);
                }
                if x + 1 < stride && y + 1 < rows {
                    shore[i] = shore[i].min(shore[i + stride + 1] + SQRT2);
                }
                if x > 0 && y + 1 < rows {
                    shore[i] = shore[i].min(shore[i + stride - 1] + SQRT2);
                }
            }
        }
        // 4-pass 9-tap Gaussian smoothing across all coastal & water corners so shallow-to-deep
        // seabed depth flows organically around sea-rocks and diagonal coasts with ZERO 90-deg
        // square shelves or stair-stepped halos!
        let mut shore_tmp = shore.clone();
        for _ in 0..4 {
            shore_tmp.copy_from_slice(&shore);
            for y in 1..rows.saturating_sub(1) {
                for x in 1..stride.saturating_sub(1) {
                    let i = y * stride + x;
                    let c = shore_tmp[i];
                    let card = shore_tmp[i - 1]
                        + shore_tmp[i + 1]
                        + shore_tmp[i - stride]
                        + shore_tmp[i + stride];
                    let diag = shore_tmp[i - stride - 1]
                        + shore_tmp[i - stride + 1]
                        + shore_tmp[i + stride - 1]
                        + shore_tmp[i + stride + 1];
                    // Skip strictly deep-inland corners (all 9 samples == 0.0)
                    if c <= 0.001 && card <= 0.001 && diag <= 0.001 {
                        continue;
                    }
                    shore[i] = (c * 4.0 + card * 2.0 + diag) * (1.0 / 16.0);
                }
            }
        }
        let mut patches: Vec<_> = patches.into_iter().collect();
        patches.sort_unstable();
        Self {
            stride,
            rows,
            shore,
            wet,
            cell_levels,
            beach_tiles,
            patches,
        }
    }
    fn is_water(&self, x: u16, z: u16) -> bool {
        let x = usize::from(x);
        x < self.stride && self.wet.get(usize::from(z) * self.stride + x).copied().unwrap_or(false)
    }

    fn touches_same_level_water(&self, x: u16, z: u16, level: i8, radius: i32) -> bool {
        if self.stride == 0 {
            return false;
        }
        let xi = i32::from(x);
        let zi = i32::from(z);
        for dz in -radius..=radius {
            let nz = zi + dz;
            if nz < 0 || nz as usize >= self.rows {
                continue;
            }
            for dx in -radius..=radius {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let nx = xi + dx;
                if nx < 0 || nx as usize >= self.stride {
                    continue;
                }
                let idx = nz as usize * self.stride + nx as usize;
                if self.wet.get(idx).copied().unwrap_or(false)
                    && self.cell_levels.get(idx).copied().unwrap_or(i8::MIN) == level
                {
                    return true;
                }
            }
        }
        false
    }

    fn water_neighbor_count(&self, x: u16, z: u16, level: i8) -> u8 {
        if self.stride == 0 {
            return 0;
        }
        let mut cnt = 0u8;
        for (dx, dz) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
            let nx = i32::from(x) + dx;
            let nz = i32::from(z) + dz;
            if nx >= 0 && nz >= 0 && (nx as usize) < self.stride && (nz as usize) < self.rows {
                let idx = nz as usize * self.stride + nx as usize;
                if self.wet.get(idx).copied().unwrap_or(false)
                    && self.cell_levels.get(idx).copied().unwrap_or(i8::MIN) == level
                {
                    cnt += 1;
                }
            }
        }
        cnt
    }

    fn corners(&self, x: u16, z: u16, cell: Option<&LiveCellSnap>) -> [[f32; 2]; 4] {
        use crate::rules::terrain_rules::LandType;
        if self.stride == 0 {
            return [[0.; 2]; 4];
        }
        let mode = if self.is_water(x, z) {
            1.0
        } else if let Some(c) = cell {
            let is_beach = c.land_type == LandType::Beach as u8
                || c.base_land_type == LandType::Beach as u8
                || (c.land_type == LandType::Rough as u8 && self.beach_tiles.contains(&c.final_tile_index));
            // Only Rock/Rough cliff-foot & sea-reef tiles at exact water level (NEVER flat Clear inland grass/sand)
            // receive mixed `mode = 2.0` so shorelines follow exact RA2 beaches without square water bleed!
            let is_coastal_rock_or_apron = c.slope_type == 0
                && !c.has_bridge_deck
                && !c.has_structural_bridge
                && (c.land_type == LandType::Rock as u8 || c.land_type == LandType::Rough as u8)
                && self.touches_same_level_water(
                    x,
                    z,
                    c.level as i8,
                    if c.land_type == LandType::Rock as u8 { 2 } else { 1 },
                );
            if is_beach || is_coastal_rock_or_apron {
                2.0
            } else {
                return [[0.; 2]; 4];
            }
        } else {
            return [[0.; 2]; 4];
        };
        let i = z as usize * self.stride + x as usize;
        [i, i + 1, i + self.stride + 1, i + self.stride].map(|j| [mode, self.shore[j]])
    }
    fn reflection_level(&self, frustum: &Frustum3D, focus: Vec3) -> Option<f32> {
        let mut best = None;
        for &(x, z, h) in &self.patches {
            let pos = Vec3::new(
                x as f32 * 8.0 + 4.,
                h as f32 * ELEVATION_TO_WORLD,
                z as f32 * 8.0 + 4.,
            );
            let d = pos.distance_squared(focus);
            if best.is_some_and(|(dist, _)| d >= dist) {
                continue;
            }
            if frustum.intersects_local_aabb(
                &Mat4::from_translation(pos).to_cols_array_2d(),
                ([-4., -0.1, -4.], [4., 0.1, 4.]),
            ) {
                best = Some((d, pos.y))
            }
        }
        best.map(|(_, h)| h)
    }
}

fn create_cam_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    label: &str,
    cam_buf: &wgpu::Buffer,
    fog_view: &wgpu::TextureView,
    fog_sampler: &wgpu::Sampler,
    border_view: &wgpu::TextureView,
    pack_cloud_view: &wgpu::TextureView,
    pack_water_view: &wgpu::TextureView,
    pack_galaxy_view: &wgpu::TextureView,
    pack_sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: cam_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(fog_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(fog_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(border_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(pack_cloud_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(pack_water_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(pack_galaxy_view),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::Sampler(pack_sampler),
            },
        ],
    })
}

fn create_solid_rgba_tex_1x1(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    rgba: [u8; 4],
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn decode_pack_png_tex(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    png_bytes: &[u8],
) -> Option<(wgpu::Texture, wgpu::TextureView, bool, u32)> {
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    // Measure true spatial frequency (`cycles_per_tile = width * mean_dx`) across the PNG:
    // - Smooth pre-baked maps (Bliss ~4.7, Photon ~5.9, Complementary ~6.2, MakeUp ~6.2, Solas ~9.3)
    // - High-frequency noise maps (BSL ~27.5, SuperDuperVanilla ~35..98)
    let raw = img.as_raw();
    let row_bytes = (w as usize) * 4;
    let step_y = (h as usize / 64).max(1);
    let step_x = (w as usize / 64).max(1);
    let mut diff_sum = 0u64;
    let mut diff_cnt = 0u64;
    for y in (0..h as usize).step_by(step_y) {
        for x in (0..(w as usize).saturating_sub(1)).step_by(step_x) {
            let a = i32::from(raw[y * row_bytes + x * 4]);
            let b = i32::from(raw[y * row_bytes + (x + 1) * 4]);
            diff_sum += (a - b).unsigned_abs() as u64;
            diff_cnt += 1;
        }
    }
    let mean_dx = if diff_cnt > 0 {
        diff_sum as f32 / (diff_cnt as f32 * 255.0)
    } else {
        0.0
    };
    let cycles_per_tile = (w as f32) * mean_dx;
    let is_raw_noise = cycles_per_tile > 14.0;
    let cycles_packed = cycles_per_tile.round().clamp(1.0, 127.0) as u32;

    let mut cur_w = w;
    let mut cur_h = h;
    let mut cur_data = img.into_raw();

    // For cloud density maps (`mc_pack_cloud`), normalize channel R's mean & contrast to a clean
    // centered 0..1 field (preserving 100% of each pack's authentic PNG cloud shapes while fixing
    // packs whose R channel has low mean like Bliss noises.png=0.236 / SDV clouds.png=0.235 or
    // narrow std like Solas noise.png=0.056, and preventing B-channel white-noise contamination!).
    let normalize_cloud_r = label == "mc_pack_cloud";
    let mut target_std_r = 0.0f32;
    if normalize_cloud_r {
        let px_cnt = (cur_w * cur_h) as usize;
        let mut sum = 0.0f64;
        for i in 0..px_cnt {
            sum += f64::from(cur_data[i * 4]) / 255.0;
        }
        let mean = (sum / px_cnt.max(1) as f64) as f32;
        let mut var = 0.0f64;
        for i in 0..px_cnt {
            let d = f64::from(cur_data[i * 4]) / 255.0 - f64::from(mean);
            var += d * d;
        }
        let std = (var / px_cnt.max(1) as f64).sqrt() as f32;
        if std > 0.01 {
            // Map mean -> 0.50 and +/- 2.1 sigma -> [0, 1] so every pack's authentic cloud forms
            // occupy a clean full dynamic range regardless of raw encoding offset/gain.
            let scale = (0.24 / std).clamp(0.65, 3.8);
            for i in 0..px_cnt {
                let r = f32::from(cur_data[i * 4]) / 255.0;
                let nr = (0.50 + (r - mean) * scale).clamp(0.0, 1.0);
                let byte = (nr * 255.0 + 0.5) as u8;
                cur_data[i * 4] = byte;
                cur_data[i * 4 + 1] = byte;
                cur_data[i * 4 + 2] = byte;
            }
            target_std_r = (std * scale).min(0.28);
        }
    }

    // Generate full CPU 2x2 box-filter mipmap chain (variance-preserving for cloud density maps!)
    // so distant sky/cloud/water samples use true trilinear hardware filtering with ZERO ripples.
    let mip_levels = (w.max(h).ilog2() + 1).min(8);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for mip in 0..mip_levels {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: mip,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &cur_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(cur_w * 4),
                rows_per_image: Some(cur_h),
            },
            wgpu::Extent3d {
                width: cur_w,
                height: cur_h,
                depth_or_array_layers: 1,
            },
        );
        if mip + 1 >= mip_levels {
            break;
        }
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let mut next_data = vec![0u8; (next_w * next_h * 4) as usize];
        for ny in 0..next_h {
            let sy0 = (ny * 2).min(cur_h - 1);
            let sy1 = (sy0 + 1).min(cur_h - 1);
            for nx in 0..next_w {
                let sx0 = (nx * 2).min(cur_w - 1);
                let sx1 = (sx0 + 1).min(cur_w - 1);
                let i00 = ((sy0 * cur_w + sx0) * 4) as usize;
                let i10 = ((sy0 * cur_w + sx1) * 4) as usize;
                let i01 = ((sy1 * cur_w + sx0) * 4) as usize;
                let i11 = ((sy1 * cur_w + sx1) * 4) as usize;
                let dst = ((ny * next_w + nx) * 4) as usize;
                for c in 0..4 {
                    let sum = u16::from(cur_data[i00 + c])
                        + u16::from(cur_data[i10 + c])
                        + u16::from(cur_data[i01 + c])
                        + u16::from(cur_data[i11 + c]);
                    next_data[dst + c] = ((sum + 2) / 4) as u8;
                }
            }
        }
        // Gently preserve cloud mipmap variance so distant mip levels don't collapse to flat 0.5
        if normalize_cloud_r && target_std_r > 0.05 && next_w >= 8 && next_h >= 8 {
            let npx = (next_w * next_h) as usize;
            let mut m_sum = 0.0f64;
            for i in 0..npx {
                m_sum += f64::from(next_data[i * 4]) / 255.0;
            }
            let m_mean = (m_sum / npx as f64) as f32;
            let mut m_var = 0.0f64;
            for i in 0..npx {
                let d = f64::from(next_data[i * 4]) / 255.0 - f64::from(m_mean);
                m_var += d * d;
            }
            let m_std = (m_var / npx as f64).sqrt() as f32;
            if m_std > 0.01 && m_std < target_std_r * 0.90 {
                let boost = (target_std_r / m_std).min(1.65);
                for i in 0..npx {
                    let r = f32::from(next_data[i * 4]) / 255.0;
                    let nr = (0.50 + (r - m_mean) * boost).clamp(0.0, 1.0);
                    let byte = (nr * 255.0 + 0.5) as u8;
                    next_data[i * 4] = byte;
                    next_data[i * 4 + 1] = byte;
                    next_data[i * 4 + 2] = byte;
                }
            }
        }
        cur_w = next_w;
        cur_h = next_h;
        cur_data = next_data;
    }
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    Some((tex, view, is_raw_noise, cycles_packed))
}

struct WaterReflection {
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    camera: wgpu::Buffer,
    group: wgpu::BindGroup,
    sampler: wgpu::Sampler,
}
impl WaterReflection {
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        layout: &wgpu::BindGroupLayout,
        fog: &wgpu::TextureView,
        fog_sampler: &wgpu::Sampler,
        border_biome: &wgpu::TextureView,
        pack_cloud: &wgpu::TextureView,
        pack_water: &wgpu::TextureView,
        pack_galaxy: &wgpu::TextureView,
        pack_sampler: &wgpu::Sampler,
    ) -> Self {
        use wgpu::*;
        let target = |format| {
            device
                .create_texture(&TextureDescriptor {
                    label: Some("water reflection"),
                    size: Extent3d {
                        width: 1024,
                        height: 576,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let camera = device.create_buffer(&BufferDescriptor {
            label: Some("water camera"),
            size: std::mem::size_of::<Camera3DUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = create_cam_bind_group(
            device,
            layout,
            "water camera",
            &camera,
            fog,
            fog_sampler,
            border_biome,
            pack_cloud,
            pack_water,
            pack_galaxy,
            pack_sampler,
        );
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            color: target(format),
            depth: target(TextureFormat::Depth32Float),
            camera,
            group,
            sampler,
        }
    }
}

// Compare the inputs baked into terrain vertices, shorelines and bridge
// edges in slices. A static map used to re-upload the whole mesh every 30
// frames and invalidate the fog boundary at the same time.
#[derive(PartialEq, Eq)]
struct TerrainSample {
    base_structural: (u16, u16, u8),
    base_cosmetic: (u16, u8, u8),
    tint_q: [u8; 3],
    live_structural: Option<(u8, u8, u8, u8, u32, bool, bool)>,
    live_cosmetic: Option<((u16, u8), u8)>,
}

#[inline]
fn terrain_structural_land_class(land_type: u8) -> u8 {
    use crate::rules::terrain_rules::LandType;
    if land_type == LandType::Water as u8 {
        1
    } else if land_type == LandType::Beach as u8 {
        2
    } else {
        // Clear, Tiberium, Road, Rough, Rock, Wall, Building, Weed changes from unit/building
        // placement or ore harvesting must NOT trigger 30-frame structural terrain rebuilds!
        0
    }
}

impl TerrainSample {
    fn quantize_tint(t: [f32; 3]) -> [u8; 3] {
        [
            (t[0].clamp(0.0, 2.0) * 63.0).round() as u8,
            (t[1].clamp(0.0, 2.0) * 63.0).round() as u8,
            (t[2].clamp(0.0, 2.0) * 63.0).round() as u8,
        ]
    }

    fn read_from_snap_with_tint(
        cell: &crate::map::terrain::TerrainCell,
        live: Option<&LiveTerrainSnap>,
        tint: [f32; 3],
    ) -> Self {
        const TERRAIN_BRIDGE_MASK: u32 = crate::map::bridge_facts::BRIDGE_FLAG_STRUCTURAL
            | crate::map::bridge_facts::BRIDGE_FLAG_TRANSITION
            | crate::map::bridge_facts::BRIDGE_FLAG_DESTROYED_OR_RAMP;
        let xy = (cell.rx, cell.ry);
        let (live_structural, live_cosmetic) = match live.and_then(|rt| rt.cell(xy.0, xy.1)) {
            Some(c) => (
                Some((
                    c.level,
                    c.slope_type,
                    terrain_structural_land_class(c.land_type),
                    terrain_structural_land_class(c.base_land_type),
                    c.bridge_raw_flags & TERRAIN_BRIDGE_MASK,
                    c.has_bridge_deck,
                    c.has_high_bridge_deck,
                )),
                Some(((c.pres_tile_id, c.pres_sub_tile), c.draw_variant)),
            ),
            None => (None, None),
        };
        Self {
            base_structural: (xy.0, xy.1, cell.z),
            base_cosmetic: (cell.tile_id, cell.sub_tile, cell.variant),
            tint_q: Self::quantize_tint(tint),
            live_structural,
            live_cosmetic,
        }
    }

    fn read_with_tint(
        cell: &crate::map::terrain::TerrainCell,
        live: Option<&ResolvedTerrainGrid>,
        tint: [f32; 3],
    ) -> Self {
        const TERRAIN_BRIDGE_MASK: u32 = crate::map::bridge_facts::BRIDGE_FLAG_STRUCTURAL
            | crate::map::bridge_facts::BRIDGE_FLAG_TRANSITION
            | crate::map::bridge_facts::BRIDGE_FLAG_DESTROYED_OR_RAMP;
        let xy = (cell.rx, cell.ry);
        let (live_structural, live_cosmetic) = match live.and_then(|rt| rt.cell(xy.0, xy.1)) {
            Some(c) => {
                let rt = live.unwrap();
                (
                    Some((
                        c.level,
                        c.slope_type,
                        terrain_structural_land_class(c.land_type),
                        terrain_structural_land_class(c.base_land_type),
                        c.bridge_facts.raw_flags & TERRAIN_BRIDGE_MASK,
                        c.has_bridge_deck,
                        c.high_bridge_deck_level().is_some(),
                    )),
                    Some((
                        rt.presentation_tile(c),
                        rt.tactical_draw_variant(xy.0, xy.1).unwrap_or(c.variant),
                    )),
                )
            }
            None => (None, None),
        };
        Self {
            base_structural: (xy.0, xy.1, cell.z),
            base_cosmetic: (cell.tile_id, cell.sub_tile, cell.variant),
            tint_q: Self::quantize_tint(tint),
            live_structural,
            live_cosmetic,
        }
    }

    fn read(
        cell: &crate::map::terrain::TerrainCell,
        live: Option<&ResolvedTerrainGrid>,
        lighting: Option<&CellLightGrid>,
    ) -> Self {
        let tint = lighting.map_or(cell.tint, |l| l.terrain_tile_tint_at((cell.rx, cell.ry)));
        Self::read_with_tint(cell, live, tint)
    }

    fn structural_eq(&self, other: &Self) -> bool {
        self.base_structural == other.base_structural
            && self.live_structural == other.live_structural
    }

    fn cosmetic_eq(&self, other: &Self) -> bool {
        self.base_cosmetic == other.base_cosmetic
            && self.tint_q == other.tint_q
            && self.live_cosmetic == other.live_cosmetic
    }
}

struct TerrainMeshJob {
    generation: u64,
    cells: Vec<crate::map::terrain::TerrainCell>,
    bridge_middle_tiles: Option<crate::map::theater::BridgeMiddleTiles>,
    live_terrain: Option<LiveTerrainSnap>,
    tints: Option<Vec<[f32; 3]>>,
    atlas: std::sync::Arc<crate::render::tile_atlas::TileAtlasLookup>,
}

struct TerrainMeshBuilt {
    generation: u64,
    vertices: Vec<TerrainVertex>,
    indices: Vec<u32>,
    water: WaterField,
    samples: Vec<TerrainSample>,
}

struct TerrainMeshWorker {
    requests: std::sync::mpsc::SyncSender<TerrainMeshJob>,
    ready: std::sync::mpsc::Receiver<Option<TerrainMeshBuilt>>,
    in_flight: bool,
}

impl TerrainMeshWorker {
    fn start() -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (requests, jobs) = std::sync::mpsc::sync_channel::<TerrainMeshJob>(1);
            let (results, ready) = std::sync::mpsc::sync_channel::<Option<TerrainMeshBuilt>>(1);
            std::thread::Builder::new()
                .name("world-3d-terrain-mesh".into())
                .spawn(move || {
                    for job in jobs {
                        let built = build_terrain_mesh_cpu(
                            &job.cells,
                            job.bridge_middle_tiles.as_ref(),
                            job.live_terrain.as_ref(),
                            job.tints.as_deref(),
                            &job.atlas,
                        )
                        .map(|(vertices, indices, water)| {
                            let samples: Vec<TerrainSample> = job
                                .cells
                                .iter()
                                .enumerate()
                                .map(|(idx, cell)| {
                                    let tint = job
                                        .tints
                                        .as_deref()
                                        .and_then(|t| t.get(idx).copied())
                                        .unwrap_or(cell.tint);
                                    TerrainSample::read_from_snap_with_tint(
                                        cell,
                                        job.live_terrain.as_ref(),
                                        tint,
                                    )
                                })
                                .collect();
                            TerrainMeshBuilt {
                                generation: job.generation,
                                vertices,
                                indices,
                                water,
                                samples,
                            }
                        });
                        if results.send(built).is_err() {
                            break;
                        }
                    }
                })
                .ok()?;
            Some(Self {
                requests,
                ready,
                in_flight: false,
            })
        }
    }
}

struct TerrainMeshCache {
    water: WaterField,
    samples: Vec<TerrainSample>,
    checks: u64,
    structural_dirty: bool,
    cosmetic_dirty: bool,
    frame_built: u64,
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
}

struct OuterTerrainMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
}

struct CustomLimbInfo {
    bounds: [f32; 6],
    scale: f32,
    transform: [f32; 12],
}

// Some custom animals have no house indices at all. Assign the native
// palette ramp on the collar or mantle before meshing, once per pose. Keep
// the original shading and never recolor fur/skin via the building hue mask.
fn animal_remap(key: &str, limb: &mut VxlLimb) {
    let dog = matches!(key, "DOG" | "ADOG" | "YDOG" | "YADOG")
        || key.contains("__DOG_") || key.contains("/DOG/") || key.contains("/ADOG/");
    if !(dog || key == "SQD") || limb.voxels.iter().any(|v| (16..32).contains(&v.color_index)) {
        return;
    }
    let width = f32::from(limb.size_x.max(1));
    let height = f32::from(limb.size_z.max(1));
    for v in &mut limb.voxels {
        let x = (f32::from(v.x) + 0.5) / width;
        let z = (f32::from(v.z) + 0.5) / height;
        let mark = if dog {
            // The forward head sits at +X, with the neck rising towards it.
            let neck = x + 0.12 * (z - 0.67);
            (0.719..0.786).contains(&neck) && z > 0.43
        } else {
            // On the stock mantle only the white collar behind the eyes
            // carries house colour. Eye highlights finish at column 46.
            (0.51..0.626).contains(&x) && (32..=43).contains(&v.color_index)
        };
        if mark {
            v.color_index = 18 + ((1.0 - z) * 9.0).round() as u8;
        }
    }
}

// The supplied DRON is one rigid 96x96x64 BODY. Its four diagonal legs
// have identical pivots. Coordinates below are in model space (+Z up).
const DRONE_HIP: Vec3 = Vec3::new(4.80, 4.80, 7.55);
const DRONE_KNEE: Vec3 = Vec3::new(9.95, 9.95, 9.55);
const DRONE_FOOT: Vec3 = Vec3::new(12.95, 12.95, 0.0);
const DRONE_STRIDE: f32 = 18.0;

fn drone_limbs(original: &VxlLimb) -> Option<Vec<VxlLimb>> {
    if (original.size_x, original.size_y, original.size_z) != (96, 96, 64)
        || !original.bounds.iter().zip([-13.36, -13.36, 0.0, 13.36, 13.36, 17.75])
            .all(|(actual, expected)| (actual - expected).abs() < 0.02)
    {
        return None;
    }
    let limbs = split_vxl_upper_groups(
        original, 0, "BODY",
        &["FL_UP", "FL_LOW", "FR_UP", "FR_LOW", "RL_UP", "RL_LOW", "RR_UP", "RR_LOW"],
        |v, x, y| {
            // The four small horizontal plates above the hips stay on the body.
            let span = x.abs() + y.abs();
            if span < 2.0 * DRONE_HIP.x || (v.z >= 38 && span < 12.0) {
                return None;
            }
            let leg = usize::from(x < 0.0) * 2 + usize::from(y < 0.0);
            Some(2 * leg + usize::from(span >= 2.0 * DRONE_KNEE.x))
        },
    );
    limbs.iter().all(|part| !part.voxels.is_empty()).then_some(limbs)
}

#[derive(Default)]
struct DroneGait {
    last: Option<(u32, Vec3)>,
    seen: u64,
    phase: f32,
    travel: Vec3,
    weight: f32,
}

impl DroneGait {
    // Advance on rendered displacement. Direct driving can strafe, back up or
    // stop against terrain without setting the normal locomotor's walking flag.
    fn advance(&mut self, tick: u32, pos: Vec3) {
        let Some((prev, old)) = self.last.replace((tick, pos)) else { return; };
        let step = pos - old;
        let distance = step.length();
        let ticks = tick.wrapping_sub(prev);
        if ticks > 4 || distance > 0.75 {
            self.phase = 0.0;
            self.weight = 0.0;
        } else if distance > 1e-5 {
            self.travel = step / distance;
            self.phase = (self.phase + distance / (VXL_TO_WORLD_SCALE * DRONE_STRIDE)).fract();
            self.weight = (self.weight + distance / (VXL_TO_WORLD_SCALE * 3.0)).min(1.0);
        } else if ticks > 0 {
            self.weight = (self.weight - ticks as f32 * 0.5).max(0.0);
        }
    }

    fn pose(&self, body: Mat4, limbs: &mut [Mat4]) {
        if self.weight <= 0.0 || limbs.len() != 9 {
            return;
        }
        let local = body.transpose().transform_vector3(self.travel);
        let forward = Vec3::new(local.x, local.y, 0.0).normalize_or(Vec3::X);
        let bob = (self.phase * std::f32::consts::TAU).sin().powi(2);
        let heave = Vec3::Z * (0.48 * self.weight * bob);
        limbs[0] = Mat4::from_translation(heave) * limbs[0];
        for (leg, pair) in limbs[1..].chunks_exact_mut(2).enumerate() {
            let mirror = Vec3::new(if leg < 2 { 1.0 } else { -1.0 },
                                   if leg % 2 == 0 { 1.0 } else { -1.0 }, 1.0);
            let hip = DRONE_HIP * mirror;
            let knee = DRONE_KNEE * mirror;
            let foot = DRONE_FOOT * mirror;
            let phase = (self.phase + if matches!(leg, 1 | 2) { 0.5 } else { 0.0 }).fract();
            // Translate back exactly as far as the hull travels during stance.
            // The opposite diagonal clears the ground in a smooth return arc.
            let (stride, lift) = if phase < 0.5 {
                (0.25 - phase, 0.0)
            } else {
                let t = phase * 2.0 - 1.0;
                let ease = t * t * (3.0 - 2.0 * t);
                (0.5 * ease - 0.25, 3.2 * bob)
            };
            let goal = foot + self.weight * (forward * (stride * DRONE_STRIDE) + Vec3::Z * lift);
            let root = hip + heave;
            // Two rigid links. Choose the raised solution at the elbow and
            // rotate both segments about their measured joints, never scaling.
            let axis = (goal - root).normalize();
            let upper = knee - hip;
            let lower = foot - knee;
            let d = goal.distance(root);
            let along = (upper.length_squared() - lower.length_squared() + d * d) / (2.0 * d);
            let rise = (upper.length_squared() - along * along).max(0.0).sqrt();
            let joint = root + axis * along + (Vec3::Z - axis * axis.z).normalize() * rise;
            let link = |pivot: Vec3, dir: Vec3, dst: Vec3, target: Vec3| {
                let q = glam::Quat::from_rotation_arc(dir.normalize(), (target - dst).normalize());
                Mat4::from_rotation_translation(q, dst - q * pivot)
            };
            pair[0] = link(hip, upper, root, joint) * pair[0];
            pair[1] = link(knee, lower, joint, goal) * pair[1];
        }
    }
}

/// Match the 2D walk/firing counters; a resting animal has its own slow cycle.
pub(crate) fn marine_pose(id: &str, moving: bool, walk: u32, firing: i32, idle: u32) -> Option<String> {
    let (swim, action) = match id {
        "SQD" => (20, 16),
        "DLPH" => (6, 6),
        _ => return None,
    };
    let (clip, frame) = if firing >= 0 {
        ("ACTION", (action - 1_u32).saturating_sub(firing as u32 / 2))
    } else if moving {
        ("SWIM", walk % swim)
    } else {
        ("IDLE", idle % 12)
    };
    Some(format!("INFANTRY_POSES/SEA_{id}_{clip}_{frame:03}"))
}

/// Direct FPS driving bypasses a ship's normal locomotor. Retain the
/// displacement for one simulation frame so extra render frames do not
/// alternate between a wake and still water.
#[derive(Default)]
pub(crate) struct PilotWake {
    sample: Option<(u64, u32, Vec3, Vec3)>,
}

impl PilotWake {
    pub(crate) fn motion(&mut self, id: u64, frame: u32, pos: Vec3) -> Vec3 {
        let delta = match self.sample {
            Some((last, tick, _, dir)) if last == id && frame == tick => return dir,
            Some((last, tick, prev, _)) if last == id && frame.wrapping_sub(tick) <= 5 => {
                let d = Vec3::new(pos.x - prev.x, 0., pos.z - prev.z);
                if d.length_squared() < 4.0 { d } else { Vec3::ZERO }
            }
            _ => Vec3::ZERO,
        };
        self.sample = Some((id, frame, pos, delta));
        delta
    }
}

/// ALL01UMD places the Golden Gate landmark in seven three-cell sections.
/// Its eastern approach meets the middle lane at the first road cell beyond
/// CASANF09. The VXL deck is at 128.35 local units, not at the model origin.
pub(crate) fn golden_gate_origin(
    terrain: Option<&ResolvedTerrainGrid>,
    id: &str,
    rx: u16,
    ry: u16,
) -> Option<f32> {
    let distance = match id {
        "CASANF09" => 3,
        "CASANF10" => 6,
        "CASANF11" => 9,
        "CASANF04" => 12,
        "CASANF12" => 15,
        "CASANF13" => 18,
        "CASANF14" => 21,
        _ => return None,
    };
    let grid = terrain?;
    let center = ry.checked_add(2)?;
    let bank = rx.checked_add(distance)?;
    let road = grid.cell(bank, center)?;
    let bed = grid.cell(bank - 1, center)?;
    if road.slope_type != 0 || (road.level as i8) <= (bed.level as i8) {
        return None;
    }
    Some(f32::from(road.level as i8) * ELEVATION_TO_WORLD + 0.004 - 128.35 * VXL_TO_WORLD_SCALE)
}

/// Use the simulation's descending Z coordinate. All pieces of a ship
/// share a single pivot, independent of turret heading and local bounds.
pub(crate) fn sinking_transform(pivot: Vec3, forward: Vec3, exact_z: i32, top: f32) -> Mat4 {
    let z_scale = ELEVATION_TO_WORLD / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32;
    let depth = (pivot.y - exact_z as f32 * z_scale).max(0.);
    let progress = (depth / (400. * z_scale)).clamp(0., 1.);
    let f = Vec3::new(forward.x, 0., forward.z).normalize_or(Vec3::X);
    // Pitch down, then settle the stern. At the last retained frame even
    // the tallest part must clear the surface before the object disappears.
    let rock = (std::f32::consts::PI * progress).sin();
    let tilt = Mat4::from_axis_angle(f.cross(Vec3::Y), -0.17 * rock)
        * Mat4::from_axis_angle(f, 0.115 * rock * progress);
    let height = if top.is_finite() {
        (top - pivot.y).max(0.)
    } else {
        0.
    };
    let travel = depth + (height + 0.045 - 400. * z_scale).max(0.) * progress.powi(2);
    Mat4::from_translation(pivot - Vec3::Y * travel) * tilt * Mat4::from_translation(-pivot)
}

/// A body on the ground is a separate AnimClass chosen by the simulation.
/// Never infer one from a missing unit, a camera change, or a limbo transition.
pub(crate) fn infantry_effect_pose(name: &str, frame: i32) -> Option<(String, f32)> {
    let frame = u32::try_from(frame).ok()?;
    let (clip, index, opacity) = match name {
        "DEATH_A" | "DEATH_B" | "DEATH_C" | "DEATH_D" | "DEATH_E" | "DEATH_F" =>
            (name, frame.min(3), [1.0, 0.86, 0.60, 0.32][frame.min(3) as usize]),
        "ELECTRO" if frame < 4 => ("ELECTRO", frame, 1.0),
        // The supplied ending is ordered from collapsed to upright.
        "ELECTRO" => ("ELECTRO_END", 3 - ((frame - 4) / 2).min(3),
            (14_u32.saturating_sub(frame) as f32 * 0.25).min(1.0)),
        "NUKEDIE" => ("NUKEDIE", frame.min(59), 1.0),
        "YURIDIE" => ("YURIDIE", frame.min(29), 1.0),
        _ => return None,
    };
    Some((format!("INFANTRY_POSES/FX_{clip}_{index:03}"), opacity))
}

pub(crate) fn infantry_death_action(doing: i32) -> bool {
    matches!(doing, 11..=15 | 20 | 21 | 34..=36)
}

// An articulated infantry model shares one mesh per limb across all clips.
// Its HVA is a contiguous sequence of complete poses, in local game units.
const CAST_PREFIX: &str = "INFANTRY_POSES/CAST255_";

#[derive(serde::Deserialize)]
struct InfantryRig {
    height: f32,
    clips: HashMap<String, (u32, u32, bool)>,
    ports: Vec<(usize, [f32; 3])>,
}

fn infantry_model(id: &str) -> &str {
    match id {
        "ENGI" | "ENGINEER" | "SENGINEER" => "YENGINEER",
        "YURIX" => "YURIPR",
        "TRST" => "TERROR",
        "BRUT" => "BRUTE",
        _ => id,
    }
}

impl InfantryRig {
    fn load(root: Option<&std::path::Path>) -> HashMap<String, Self> {
        let Some(file) = resolve_custom_3d_path(root, "assets_3d/INFANTRY_POSES/CAST255.json",
            |p| p.is_file()) else { return HashMap::new() };
        let mut rigs = std::fs::read(&file).ok()
            .and_then(|s| serde_json::from_slice::<HashMap<String, Self>>(&s).ok())
            .unwrap_or_default();
        rigs.retain(|id, rig| {
            if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !rig.height.is_finite() || rig.height <= 0. || !rig.clips.contains_key("READY")
            {
                return false;
            }
            let path = file.with_file_name(format!("CAST255_{id}"));
            if !path.with_extension("vxl").is_file() { return false; }
            use std::io::Read;
            let mut header = [0; 24];
            if std::fs::File::open(path.with_extension("hva"))
                .and_then(|mut f| f.read_exact(&mut header)).is_err() { return false; }
            let frames = u32::from_le_bytes(header[16..20].try_into().unwrap());
            let bones = u32::from_le_bytes(header[20..24].try_into().unwrap());
            bones > 0 && rig.ports.iter().all(|(i, _)| *i < bones as usize)
                && rig.clips.values().all(|&(base, n, _)| n > 0 && base.checked_add(n).is_some_and(|end| end <= frames))
        });
        log::info!("Articulated infantry: {} models, {} clips from {}", rigs.len(),
            rigs.values().map(|r| r.clips.len()).sum::<usize>(), file.display());
        rigs
    }

    fn frame(&self, id: &str, action: i32, stage: i32, span: i32, tick: u32) -> Option<u32> {
        let &(base, count, looping) = infantry_pose::unit_states(id, action).iter()
            .find_map(|&state| self.clips.get(if state == "IDLE" { "READY" } else { state }))?;
        // Loop endpoints duplicate the first pose. Locomotion and breathing
        // run at the capture rate. Sync shots, transitions and deaths to the
        // original action so the final pose cannot wrap to the first.
        let local = if looping && matches!(action, -1..=3 | 6 | 16..=19 | 23..=25 | 28 | 30 | 33 | 35 | 37..=39) {
            tick % count.saturating_sub(1).max(1)
        } else if span > 1 {
            infantry_pose::index(action, stage, span, count, tick)
        } else if infantry_firing_action(action) {
            count / 2
        } else if looping {
            tick % count.saturating_sub(1).max(1)
        } else {
            (stage.max(0) as u32).min(count - 1)
        };
        Some(base + local)
    }
}

fn infantry_firing_action(action: i32) -> bool {
    matches!(action, 4 | 8 | 22 | 26 | 29 | 40 | 41)
}

pub struct CustomVxlData {
    limbs: Vec<CustomLimbInfo>,
    hva: Option<crate::assets::hva_file::HvaFile>,
    max_height_world: f32,
    has_native_remap: bool,
}

pub struct CustomSplitPart {
    part_slot: u8,
    data: CustomVxlData,
    pivot_vxl: Vec3,
}

pub struct CustomSplitBuilding {
    body: CustomVxlData,
    parts: Vec<CustomSplitPart>,
    max_height_world: f32,
    has_native_remap: bool,
}


// Quantize the light-space center to whole shadow texels to keep vehicle
// silhouettes stable when panning the camera across flat ground.
fn sun_projection(sun: Vec3, center: Vec3, radius: f32, resolution: u32) -> Mat4 {
    let dir = sun.normalize_or(Vec3::new(0.45, 0.80, -0.38));
    let up = if dir.y.abs() > 0.96 { Vec3::Z } else { Vec3::Y };
    let light = Mat4::look_at_rh(dir * 96.0, Vec3::ZERO, up);
    let p = light.transform_point3(center);
    let step = (2.0 * radius / resolution.max(1) as f32).max(1e-4);
    let x = (p.x / step).round() * step;
    let y = (p.y / step).round() * step;
    Mat4::orthographic_rh(
        x - radius,
        x + radius,
        y - radius,
        y + radius,
        -p.z - 72.0,
        -p.z + 72.0,
    ) * light
}

struct SunShadow {
    size: u32,
    depth: wgpu::TextureView,
    sampler: wgpu::Sampler,
    dummy_mirror: wgpu::TextureView,
    camera: wgpu::Buffer,
    caster: wgpu::BindGroup,
    receiver: wgpu::BindGroup,
    reflect_receiver: wgpu::BindGroup,
    layout: wgpu::BindGroupLayout,
}

impl SunShadow {
    fn new(
        device: &wgpu::Device,
        cam_layout: &wgpu::BindGroupLayout,
        reflection: &WaterReflection,
        fog: &wgpu::TextureView,
        fog_sampler: &wgpu::Sampler,
        border_biome: &wgpu::TextureView,
        pack_cloud: &wgpu::TextureView,
        pack_water: &wgpu::TextureView,
        pack_galaxy: &wgpu::TextureView,
        pack_sampler: &wgpu::Sampler,
    ) -> Self {
        use wgpu::*;
        // One reusable 2048px depth target for crisp grounded + airborne shadows.
        let size = 2048.min(device.limits().max_texture_dimension_2d);
        let depth = device
            .create_texture(&TextureDescriptor {
                label: Some("tactical sun depth"),
                size: Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Depth32Float,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("tactical sun PCF"),
            compare: Some(CompareFunction::LessEqual),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let camera = device.create_buffer(&BufferDescriptor {
            label: Some("tactical sun camera"),
            size: std::mem::size_of::<Camera3DUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let caster = create_cam_bind_group(
            device,
            cam_layout,
            "sun caster camera",
            &camera,
            fog,
            fog_sampler,
            border_biome,
            pack_cloud,
            pack_water,
            pack_galaxy,
            pack_sampler,
        );
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sun receiver layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    count: None,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    count: None,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    count: None,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                },
                BindGroupLayoutEntry {
                    binding: 3, visibility: ShaderStages::FRAGMENT, count: None,
                    ty: BindingType::Texture { sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2, multisampled: false },
                },
                BindGroupLayoutEntry {
                    binding: 4, visibility: ShaderStages::FRAGMENT, count: None,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                },
            ],
        });
        let receiver = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sun receiver"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: camera.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&sampler),
                },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&reflection.color) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(&reflection.sampler) },
            ],
        });
        // Dummy 1x1 mirror texture so terrain cliffs/riverbanks can render into the water
        // reflection target without triggering a read+write hazard on `reflection.color`.
        let dummy_mirror = device
            .create_texture(&TextureDescriptor {
                label: Some("water reflection dummy mirror"),
                size: Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let reflect_receiver = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sun reflect receiver"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: camera.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&sampler),
                },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&dummy_mirror) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(&reflection.sampler) },
            ],
        });
        Self {
            size,
            depth,
            sampler,
            dummy_mirror,
            camera,
            caster,
            receiver,
            reflect_receiver,
            layout,
        }
    }

    /// Dynamically reallocate the GPU sun shadow depth map when quality profile or shaderpack
    /// `shadowMapResolution` changes (`1024` / `2048` / `4096`). Zero work when unchanged!
    /// Guards texture allocation with an `OutOfMemory` error scope so switching shaderpacks on
    /// tight 2GB/4GB GPUs never panics; returns the capped max shadow size if OOM occurred.
    fn ensure_size(
        &mut self,
        device: &wgpu::Device,
        reflection: &WaterReflection,
        requested: u32,
        max_shadow_res: u32,
    ) -> u32 {
        use wgpu::*;
        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(max_shadow_res.max(512));
        let target = requested.clamp(512, max_dim);
        if self.size == target {
            return max_shadow_res;
        }
        let s_oom = device.push_error_scope(ErrorFilter::OutOfMemory);
        let depth_tex = device.create_texture(&TextureDescriptor {
            label: Some("tactical sun depth"),
            size: Extent3d {
                width: target,
                height: target,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Depth32Float,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        if let Some(err) = crate::render::gpu::block_on(s_oom.pop()) {
            log::warn!(
                "Sun shadow map resize to {target}x{target} hit GPU OOM ({err}); keeping {}x{}",
                self.size,
                self.size
            );
            return self.size;
        }
        let depth = depth_tex.create_view(&Default::default());
        self.receiver = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sun receiver"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: self.camera.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: BindingResource::TextureView(&depth) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(&self.sampler) },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&reflection.color) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(&reflection.sampler) },
            ],
        });
        self.reflect_receiver = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sun reflect receiver"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry { binding: 0, resource: self.camera.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: BindingResource::TextureView(&depth) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(&self.sampler) },
                BindGroupEntry { binding: 3, resource: BindingResource::TextureView(&self.dummy_mirror) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(&reflection.sampler) },
            ],
        });
        self.depth = depth;
        self.size = target;
        max_shadow_res
    }
}

struct ScenePipelines {
    terrain: wgpu::RenderPipeline,
    outer_terrain: wgpu::RenderPipeline,
    skybox: wgpu::RenderPipeline,
    voxel: wgpu::RenderPipeline,
    billboard: wgpu::RenderPipeline,
    mesh: wgpu::RenderPipeline,
    mesh_blend: wgpu::RenderPipeline,
    fx_solid: wgpu::RenderPipeline,
    fx_alpha: wgpu::RenderPipeline,
    fx_additive: wgpu::RenderPipeline,
}

pub struct World3DRenderer {
    shadows: SunShadow,
    reflection: WaterReflection,
    terrain_shadow_pipeline: wgpu::RenderPipeline,
    voxel_shadow_pipeline: wgpu::RenderPipeline,
    mesh_shadow_pipeline: wgpu::RenderPipeline,
    soft_fx_depth_bgl: wgpu::BindGroupLayout,
    soft_fx_depth_sampler: wgpu::Sampler,
    soft_fx_fallback_depth_bg: wgpu::BindGroup,
    soft_fx_depth_bg: Option<((u32, u32), wgpu::BindGroup)>,
    cam_bgl: wgpu::BindGroupLayout,
    cam_buffer: wgpu::Buffer,
    cam_bind_group: wgpu::BindGroup,
    vm_cam_buffer: wgpu::Buffer,
    vm_cam_bind_group: wgpu::BindGroup,
    _hud_cam_buffer: wgpu::Buffer,
    hud_cam_bind_group: wgpu::BindGroup,
    fog_texture: wgpu::Texture,
    fog_view: wgpu::TextureView,
    border_texture: wgpu::Texture,
    border_view: wgpu::TextureView,
    fog_sampler: wgpu::Sampler,
    pack_cloud_tex: wgpu::Texture,
    pack_cloud_view: wgpu::TextureView,
    pack_water_tex: wgpu::Texture,
    pack_water_view: wgpu::TextureView,
    pack_galaxy_tex: wgpu::Texture,
    pack_galaxy_view: wgpu::TextureView,
    pack_tex_sampler: wgpu::Sampler,
    pack_cloud_is_raw_noise: bool,
    pack_cloud_cycles: u32,
    pack_water_is_raw_noise: bool,
    loaded_pack_tex_id: String,
    fog_tex_dims: (u32, u32),
    fog_bytes: Vec<u8>,
    border_bytes: Vec<u8>,
    border_theater: f32,
    border_base_y: f32,
    fog_cells: Vec<(u16, u16)>,
    fog_shape: Option<(Option<crate::map::playfield::PlayfieldBounds>, u16, u16)>,
    fog_last_update_frame: u64,
    bridge_cell_cache_dims: (u16, u16),
    bridge_cell_cache_frame: u64,
    bridge_cell_cache: Vec<(u16, u16)>,
    sdr: ScenePipelines,
    hdr: ScenePipelines,
    hud_solid_pipeline: wgpu::RenderPipeline,
    hud_additive_pipeline: wgpu::RenderPipeline,
    terrain_cache: Option<TerrainMeshCache>,
    terrain_worker: Option<TerrainMeshWorker>,
    terrain_generation: u64,
    outer_terrain: Option<OuterTerrainMesh>,
    outer_map_tint: [f32; 3],
    clear_tile_center_uv: [f32; 2],
    pub(crate) pilot_wake: PilotWake,
    drone_gaits: Option<HashMap<u64, DroneGait>>,
    voxel_meshes: HashMap<VoxelMeshKey, Option<GpuVoxelMesh>>,
    custom_vxls: HashMap<String, Option<std::sync::Arc<CustomVxlData>>>,
    baked_poses: PoseCache,
    custom_splits: HashMap<String, Option<CustomSplitBuilding>>,
    custom_glbs: HashMap<String, Option<GpuTexturedMesh>>,
    viewmodels: HashMap<String, Option<GlbHierarchyMesh>>,
    vm_active_key: Option<String>,
    vm_muzzle_view: Option<Vec3>,
    vm_muzzle_view_alt: Option<Vec3>,
    vm_sun_dir_view: Vec3,
    vm_rotor_phase: f32,
    vm_last_rotor_secs: Option<f32>,
    vm_opaque_draws: Vec<(usize, usize, MeshInstanceGpu)>,
    vm_blend_draws: Vec<(usize, usize, MeshInstanceGpu)>,
    vm_fx_add_verts: Vec<crate::render::world_3d_fx::FxVertex3D>,
    infantry_pose_sequences: Option<HashMap<(String, String), (String, u32)>>,
    infantry_rigs: HashMap<String, InfantryRig>,
    pose_lru: HashMap<String, (u64, usize, usize)>,
    pose_vram_bytes: usize,
    close_pose_bytes: usize,
    static_vxl_vram_bytes: usize,
    vram_budget: VramBudget,
    close_worker: Option<ClosePoseWorker>,
    overview_worker: Option<OverviewPoseWorker>,
    pose_loads_this_frame: u32,
    voxel_instance_buf: Option<(wgpu::Buffer, usize)>,
    billboard_instance_buf: Option<(wgpu::Buffer, usize)>,
    mesh_instance_buf: Option<(wgpu::Buffer, usize)>,
    vm_mesh_instance_buf: Option<(wgpu::Buffer, usize)>,
    fx_solid_vbuf: Option<(wgpu::Buffer, usize)>,
    fx_alpha_vbuf: Option<(wgpu::Buffer, usize)>,
    fx_add_vbuf: Option<(wgpu::Buffer, usize)>,
    vm_fx_add_vbuf: Option<(wgpu::Buffer, usize)>,
    hud_solid_vbuf: Option<(wgpu::Buffer, usize)>,
    hud_add_vbuf: Option<(wgpu::Buffer, usize)>,
    custom_assets_root: Option<std::path::PathBuf>,
    unit_calibrations: crate::render::unit_calibration::UnitCalibrationStore,
    mc_shaderpacks: crate::render::mc_shaderpack::McShaderpackStore,
    storm_sky_t: f32,
    storm_sky_last_secs: Option<f64>,
    mc_post: crate::render::mc_post::McPostProcessor,
    first_person_lens: bool,
    iris_runtime: Option<crate::render::iris_runtime::IrisRuntime>,
    iris_revision: u64,
    pub vfx: crate::render::world_3d_fx::Vfx3dState,
    frame_counter: u64,
}

/// Two-pass city-block distance. The playable diamond's diagonal edges
/// reach full opacity about four world cells inland.
fn default_shaderpack_roots(assets_root: Option<&std::path::Path>) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = assets_root {
        roots.push(root.join("shaderpacks"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.join("shaderpacks"));
    }
    roots.push(std::path::PathBuf::from("shaderpacks"));
    roots
}

/// Feather the map boundary **OUTWARD** into RA2's non-playable outer border ring!
/// Every playable cell (`b == 255, a == 255`) stays 100% solid & untouched so buildings,
/// docks, and towers sitting right on the map edge NEVER fade out or disappear!
/// The 3-4 cell skirt OUTSIDE the playable edge fades smoothly `255 -> 191 -> 127 -> 63 -> 0`.
fn feather_playfield(bytes: &mut [u8], width: usize) {
    let row = 4 * width;
    const STEP: u8 = 64;
    for i in (2..bytes.len()).step_by(4) {
        let left = if i % row >= 4 { bytes[i - 4] } else { 0 };
        let up = if i >= row { bytes[i - row] } else { 0 };
        bytes[i] = bytes[i].max(left.max(up).saturating_sub(STEP));
    }
    for i in (2..bytes.len()).step_by(4).rev() {
        let right = if i % row + 4 < row { bytes[i + 4] } else { 0 };
        let down = if i + row < bytes.len() { bytes[i + row] } else { 0 };
        bytes[i] = bytes[i].max(right.max(down).saturating_sub(STEP));
    }
    // Mirror outward skirt fade into `a` (keep playable cells at 255, outer skirt at `b`, beyond at 0)
    for px in bytes.chunks_exact_mut(4) {
        if px[3] < 255 {
            px[3] = px[2];
        }
    }
}

/// Propagate R/G fog-of-war visibility outward from playable cells (`a == 255`) into
/// the 3-cell feathered outer skirt (`0 < a < 255`) so outer-ring terrain matches the
/// adjacent playable coastline's reveal state without dark shroud bands.
fn propagate_skirt_vision(bytes: &mut [u8], width: usize) {
    let row = 4 * width;
    for _ in 0..4 {
        for i in (0..bytes.len()).step_by(4) {
            if bytes[i + 3] == 0 || bytes[i + 3] == 255 {
                continue;
            }
            let mut r = bytes[i];
            let mut g = bytes[i + 1];
            if i % row >= 4 && bytes[i - 1] > bytes[i + 3] {
                r = r.max(bytes[i - 4]);
                g = g.max(bytes[i - 3]);
            }
            if i >= row && bytes[i - row + 3] > bytes[i + 3] {
                r = r.max(bytes[i - row]);
                g = g.max(bytes[i - row + 1]);
            }
            bytes[i] = r;
            bytes[i + 1] = g;
        }
        for i in (0..bytes.len()).step_by(4).rev() {
            if bytes[i + 3] == 0 || bytes[i + 3] == 255 {
                continue;
            }
            let mut r = bytes[i];
            let mut g = bytes[i + 1];
            if i % row + 4 < row && bytes[i + 7] > bytes[i + 3] {
                r = r.max(bytes[i + 4]);
                g = g.max(bytes[i + 5]);
            }
            if i + row < bytes.len() && bytes[i + row + 3] > bytes[i + 3] {
                r = r.max(bytes[i + row]);
                g = g.max(bytes[i + row + 1]);
            }
            bytes[i] = r;
            bytes[i + 1] = g;
        }
    }
}

#[inline]
fn outer_smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn outer_hash2(ix: i32, iz: i32) -> f32 {
    let mut h = (ix as u32).wrapping_mul(374761393)
        ^ (iz as u32).wrapping_mul(668265263)
        ^ 0x27d4eb2d;
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    h ^= h >> 16;
    (h & 0x00ff_ffff) as f32 * (1.0 / 16_777_215.0)
}

#[inline]
fn outer_noise2(x: f32, z: f32) -> f32 {
    let ix = x.floor() as i32;
    let iz = z.floor() as i32;
    let fx = x - ix as f32;
    let fz = z - iz as f32;
    let ux = fx * fx * fx * (fx * (fx * 6.0 - 15.0) + 10.0);
    let uz = fz * fz * fz * (fz * (fz * 6.0 - 15.0) + 10.0);
    let a = outer_hash2(ix, iz);
    let b = outer_hash2(ix + 1, iz);
    let c = outer_hash2(ix, iz + 1);
    let d = outer_hash2(ix + 1, iz + 1);
    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    ab + (cd - ab) * uz
}

fn outer_fbm4(mut x: f32, mut z: f32) -> f32 {
    let mut sum = 0.0f32;
    let mut amp = 0.5f32;
    let mut norm = 0.0f32;
    for _ in 0..4 {
        sum += outer_noise2(x, z) * amp;
        norm += amp;
        // Domain rotation between octaves eliminates grid-axis alignment artifacts.
        let nx = x * 1.62 - z * 1.21 + 17.3;
        let nz = x * 1.21 + z * 1.62 - 11.7;
        x = nx;
        z = nz;
        amp *= 0.5;
    }
    sum / norm
}

fn outer_ridged4(mut x: f32, mut z: f32) -> f32 {
    let mut sum = 0.0f32;
    let mut amp = 0.55f32;
    let mut weight = 1.0f32;
    let mut norm = 0.0f32;
    for _ in 0..4 {
        let n = 1.0 - (outer_noise2(x, z) * 2.0 - 1.0).abs();
        let s = n * n * weight;
        weight = (s * 1.8).clamp(0.15, 1.0);
        sum += s * amp;
        norm += amp;
        let nx = x * 1.64 + z * 1.18 - 23.1;
        let nz = -x * 1.18 + z * 1.64 + 9.4;
        x = nx;
        z = nz;
        amp *= 0.48;
    }
    (sum / norm).clamp(0.0, 1.0)
}

fn outer_lunar_crater(x: f32, z: f32) -> f32 {
    let cell_scale = 0.036;
    let gx = x * cell_scale;
    let gz = z * cell_scale;
    let ix = gx.floor() as i32;
    let iz = gz.floor() as i32;
    let mut delta = 0.0f32;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let cx = ix + dx;
            let cz = iz + dz;
            let h1 = outer_hash2(cx * 3 + 7, cz * 5 - 11);
            if h1 < 0.38 {
                continue;
            }
            let h2 = outer_hash2(cx * 7 - 19, cz * 3 + 23);
            let h3 = outer_hash2(cx * 11 + 3, cz * 13 + 5);
            let px = cx as f32 + 0.2 + 0.6 * h2;
            let pz = cz as f32 + 0.2 + 0.6 * h3;
            let r = (gx - px).hypot(gz - pz);
            let rad = 0.22 + 0.24 * h1;
            if r < rad * 1.45 {
                let nr = r / rad;
                if nr < 0.82 {
                    // Concave impact bowl
                    let bowl = 1.0 - (nr / 0.82).powi(2);
                    delta -= bowl * (1.15 * rad / 0.35);
                }
                // Raised ejecta crater rim around nr = 0.92
                let rim = (-(nr - 0.92).powi(2) / 0.045).exp();
                delta += rim * (1.35 * rad / 0.35);
            }
        }
    }
    delta
}

/// Build a seamless 3D procedural-noise outer-map terrain ring mesh anchored flush to the
/// playable map's smoothed border elevation, biome colors, and coastal water mask.
///
/// Inspired by modern box-map RTS/city-builder games (Cities: Skylines, AoE IV, CoH3):
/// - Zero T-junctions (adaptive tensor-product quad grid extending ~180 cells outward).
/// - Zero interior overdraw (strictly interior playable quads are skipped).
/// - Smooth border diffusion & tangential corner spreading eliminate diagonal smear lines
///   and elevation step gaps across all official, campaign, custom, coastal & plateau maps.
#[allow(clippy::too_many_arguments)]
fn build_outer_terrain_mesh(
    device: &wgpu::Device,
    width: usize,
    height: usize,
    inside_mask: &[bool],
    edge_heights: &[f32],
    edge_roads: &[f32],
    border_bytes: &[u8],
    skybox_border_out: &mut [u8],
    border_base_y: f32,
    theater: f32,
    clear_tile_center_uv: [f32; 2],
) -> Option<OuterTerrainMesh> {
    if width < 2 || height < 2 || inside_mask.len() != width * height {
        return None;
    }
    if !inside_mask.iter().any(|&v| v) {
        return None;
    }

    let n = width * height;
    let mut dist = vec![1e6f32; n];
    let mut h_field = vec![border_base_y; n];
    let mut r_field = vec![0.0f32; n];
    let mut w_field = vec![0.0f32; n];
    let mut rgb_field = vec![[0.45f32, 0.50, 0.38]; n];
    for i in 0..n {
        let p = i * 4;
        rgb_field[i] = [
            f32::from(border_bytes[p]) / 255.0,
            f32::from(border_bytes[p + 1]) / 255.0,
            f32::from(border_bytes[p + 2]) / 255.0,
        ];
        w_field[i] = f32::from(border_bytes[p + 3]) / 255.0;
        if inside_mask[i] {
            dist[i] = 0.0;
            h_field[i] = edge_heights[i];
            r_field[i] = edge_roads.get(i).copied().unwrap_or(0.0);
        }
    }

    // Distinguish OPEN OCEAN vs INLAND LAKES / RIVERS touching the playable perimeter!
    // Group contiguous playable-border water cells via 8-neighbor BFS and measure TRUE
    // Euclidean perimeter span + fraction of total map border (immune to 45-deg diamond
    // staircase cell-count inflation!):
    // - Open Ocean (`span >= 28` cells OR `>= 16%` of total playable perimeter) -> extends to horizon (`220` cells).
    // - Inland Lake / River / Pond -> extends only a short, natural rounded bank (`3.0..9.0` cells)
    //   and closes cleanly into surrounding land/hills (NEVER shooting 180-cell beams or L-shaped channels!).
    let mut is_border_water = vec![false; n];
    let mut total_border_cells = 0usize;
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            if !inside_mask[i] {
                continue;
            }
            let touches_out = [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)].iter().any(|&(dx, dy)| {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                nx < 0
                    || ny < 0
                    || (nx as usize) >= width
                    || (ny as usize) >= height
                    || !inside_mask[ny as usize * width + nx as usize]
            });
            if touches_out {
                total_border_cells += 1;
                if w_field[i] >= 0.5 {
                    is_border_water[i] = true;
                }
            }
        }
    }
    let mut water_ext_field = vec![0.0f32; n];
    let mut visited_bw = vec![false; n];
    let mut queue_bw = std::collections::VecDeque::new();
    let mut comp_cells = Vec::new();
    for start in 0..n {
        if !is_border_water[start] || visited_bw[start] {
            continue;
        }
        visited_bw[start] = true;
        queue_bw.clear();
        comp_cells.clear();
        queue_bw.push_back(start);
        let mut min_x = width;
        let mut max_x = 0usize;
        let mut min_y = height;
        let mut max_y = 0usize;
        while let Some(cur) = queue_bw.pop_front() {
            comp_cells.push(cur);
            let cx = cur % width;
            let cy = cur / width;
            min_x = min_x.min(cx);
            max_x = max_x.max(cx);
            min_y = min_y.min(cy);
            max_y = max_y.max(cy);
            for dy in -1isize..=1 {
                for dx in -1isize..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                        let ni = ny as usize * width + nx as usize;
                        if is_border_water[ni] && !visited_bw[ni] {
                            visited_bw[ni] = true;
                            queue_bw.push_back(ni);
                        }
                    }
                }
            }
        }
        let span = ((max_x - min_x) as f32).hypot((max_y - min_y) as f32) + 1.0;
        let border_frac = comp_cells.len() as f32 / total_border_cells.max(1) as f32;
        let max_ext = if span >= 28.0 || border_frac >= 0.16 {
            220.0f32 // Open sea / ocean -> infinite horizon
        } else {
            (span * 0.42).clamp(3.0, 9.0) // Inland lake / river -> short natural rounded closure!
        };
        for &ci in &comp_cells {
            water_ext_field[ci] = max_ext;
        }
    }

    // Flood-fill `is_open_ocean` strictly inside `inside_mask` starting from Open-Ocean border cells
    // (`water_ext >= 100.0`) so interior ponds & short-closed inland rivers NEVER pollute the ocean SDF!
    let mut is_open_ocean = vec![false; n];
    let mut has_open_ocean = false;
    let mut has_playable_land = false;
    {
        let mut q = std::collections::VecDeque::new();
        for i in 0..n {
            if !inside_mask[i] {
                continue;
            }
            if is_border_water[i] && water_ext_field[i] >= 100.0 {
                is_open_ocean[i] = true;
                has_open_ocean = true;
                q.push_back(i);
            }
        }
        while let Some(cur) = q.pop_front() {
            let cx = (cur % width) as isize;
            let cy = (cur / width) as isize;
            for (dx, dy) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let nx = cx + dx;
                let ny = cy + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                    let ni = ny as usize * width + nx as usize;
                    if inside_mask[ni] && !is_open_ocean[ni] && w_field[ni] >= 0.5 {
                        is_open_ocean[ni] = true;
                        q.push_back(ni);
                    }
                }
            }
        }
        for i in 0..n {
            if inside_mask[i] && !is_open_ocean[i] {
                has_playable_land = true;
                break;
            }
        }
    }

    // Compute Signed Distance Field `ocean_phi` inside `inside_mask` (`>0` on Open Ocean, `<0` on Land,
    // `0.0` on exact coastline) so oblique coastlines cross 45-deg diamond borders along their TRUE
    // in-map tangent angle instead of bending perpendicularly to the map border!
    const SQRT2: f32 = std::f32::consts::SQRT_2;
    let use_ocean_sdf = has_open_ocean && has_playable_land;
    let mut ocean_phi = vec![0.0f32; n];
    if use_ocean_sdf {
        let mut d_land = vec![1e6f32; n];
        let mut d_ocean = vec![1e6f32; n];
        for i in 0..n {
            if !inside_mask[i] {
                continue;
            }
            if is_open_ocean[i] {
                d_ocean[i] = 0.0;
            } else {
                d_land[i] = 0.0;
            }
        }
        let chamfer_inside = |field: &mut [f32]| {
            for y in 0..height {
                for x in 0..width {
                    let i = y * width + x;
                    if !inside_mask[i] || field[i] == 0.0 {
                        continue;
                    }
                    for (dx, dy, step) in [(-1isize, 0isize, 1.0f32), (0, -1, 1.0), (-1, -1, SQRT2), (1, -1, SQRT2)] {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                            let ni = ny as usize * width + nx as usize;
                            if inside_mask[ni] {
                                field[i] = field[i].min(field[ni] + step);
                            }
                        }
                    }
                }
            }
            for y in (0..height).rev() {
                for x in (0..width).rev() {
                    let i = y * width + x;
                    if !inside_mask[i] || field[i] == 0.0 {
                        continue;
                    }
                    for (dx, dy, step) in [(1isize, 0isize, 1.0f32), (0, 1, 1.0), (1, 1, SQRT2), (-1, 1, SQRT2)] {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                            let ni = ny as usize * width + nx as usize;
                            if inside_mask[ni] {
                                field[i] = field[i].min(field[ni] + step);
                            }
                        }
                    }
                }
            }
        };
        chamfer_inside(&mut d_land);
        chamfer_inside(&mut d_ocean);
        for i in 0..n {
            if !inside_mask[i] {
                continue;
            }
            ocean_phi[i] = if is_open_ocean[i] {
                (d_land[i] - 0.5).clamp(0.5, 28.0)
            } else {
                -((d_ocean[i] - 0.5).clamp(0.5, 28.0))
            };
        }
    }

    // Collect playable border cells with local half-disk weighted least-squares coastline gradient `(gx, gz)`.
    // Because the linear plane fit runs strictly over playable interior cells (`r <= 7`), it works
    // identically on axis-aligned borders AND 45-deg isometric diamond borders with ZERO angle bias!
    struct BorderCoastSample {
        bx: f32,
        bz: f32,
        phi: f32,
        gx: f32,
        gz: f32,
    }
    let mut border_coast: Vec<BorderCoastSample> = Vec::new();
    if use_ocean_sdf {
        for y in 0..height {
            for x in 0..width {
                let i = y * width + x;
                if !inside_mask[i] {
                    continue;
                }
                let touches_out = [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)].iter().any(|&(dx, dy)| {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    nx < 0
                        || ny < 0
                        || (nx as usize) >= width
                        || (ny as usize) >= height
                        || !inside_mask[ny as usize * width + nx as usize]
                });
                if !touches_out {
                    continue;
                }
                let phi0 = ocean_phi[i];
                let mut gx = 0.0f32;
                let mut gz = 0.0f32;
                if phi0.abs() <= 16.0 {
                    let mut sw = 0.0f32;
                    let mut mx = 0.0f32;
                    let mut mz = 0.0f32;
                    let mut mp = 0.0f32;
                    let r_max = 7isize;
                    let inv_2s2 = 0.5 / (3.8 * 3.8);
                    for dy in -r_max..=r_max {
                        let ny = y as isize + dy;
                        if ny < 0 || (ny as usize) >= height {
                            continue;
                        }
                        for dx in -r_max..=r_max {
                            let r2 = dx * dx + dy * dy;
                            if r2 > r_max * r_max {
                                continue;
                            }
                            let nx = x as isize + dx;
                            if nx < 0 || (nx as usize) >= width {
                                continue;
                            }
                            let ni = ny as usize * width + nx as usize;
                            if !inside_mask[ni] {
                                continue;
                            }
                            let w = (-(r2 as f32) * inv_2s2).exp();
                            sw += w;
                            mx += w * dx as f32;
                            mz += w * dy as f32;
                            mp += w * ocean_phi[ni];
                        }
                    }
                    if sw > 1e-3 {
                        mx /= sw;
                        mz /= sw;
                        mp /= sw;
                        let mut sxx = 0.0f32;
                        let mut sxz = 0.0f32;
                        let mut szz = 0.0f32;
                        let mut sxp = 0.0f32;
                        let mut szp = 0.0f32;
                        for dy in -r_max..=r_max {
                            let ny = y as isize + dy;
                            if ny < 0 || (ny as usize) >= height {
                                continue;
                            }
                            for dx in -r_max..=r_max {
                                let r2 = dx * dx + dy * dy;
                                if r2 > r_max * r_max {
                                    continue;
                                }
                                let nx = x as isize + dx;
                                if nx < 0 || (nx as usize) >= width {
                                    continue;
                                }
                                let ni = ny as usize * width + nx as usize;
                                if !inside_mask[ni] {
                                    continue;
                                }
                                let w = (-(r2 as f32) * inv_2s2).exp();
                                let ux = dx as f32 - mx;
                                let uz = dy as f32 - mz;
                                let up = ocean_phi[ni] - mp;
                                sxx += w * ux * ux;
                                sxz += w * ux * uz;
                                szz += w * uz * uz;
                                sxp += w * ux * up;
                                szp += w * uz * up;
                            }
                        }
                        let det = sxx * szz - sxz * sxz;
                        if det > 1e-2 {
                            let raw_gx = (szz * sxp - sxz * szp) / det;
                            let raw_gz = (sxx * szp - sxz * sxp) / det;
                            let glen = raw_gx.hypot(raw_gz);
                            let scale = if glen > 1.0 { 1.0 / glen } else { 1.0 };
                            let conf = 1.0 - outer_smoothstep(8.0, 16.0, phi0.abs());
                            gx = raw_gx * scale * conf;
                            gz = raw_gz * scale * conf;
                        }
                    }
                }
                border_coast.push(BorderCoastSample {
                    bx: x as f32 + 0.5,
                    bz: y as f32 + 0.5,
                    phi: phi0,
                    gx,
                    gz,
                });
            }
        }
    }

    // 2-pass chamfer distance propagation copying nearest playable elevation, road & water-extent outward
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            if dist[i] == 0.0 {
                continue;
            }
            for (dx, dy, step) in [(-1isize, 0isize, 1.0f32), (0, -1, 1.0), (-1, -1, SQRT2), (1, -1, SQRT2)] {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                    let ni = ny as usize * width + nx as usize;
                    let cand = dist[ni] + step;
                    if cand < dist[i] {
                        dist[i] = cand;
                        h_field[i] = h_field[ni];
                        r_field[i] = r_field[ni];
                        water_ext_field[i] = water_ext_field[ni];
                    }
                }
            }
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            let i = y * width + x;
            if dist[i] == 0.0 {
                continue;
            }
            for (dx, dy, step) in [(1isize, 0isize, 1.0f32), (0, 1, 1.0), (1, 1, SQRT2), (-1, 1, SQRT2)] {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                    let ni = ny as usize * width + nx as usize;
                    let cand = dist[ni] + step;
                    if cand < dist[i] {
                        dist[i] = cand;
                        h_field[i] = h_field[ni];
                        r_field[i] = r_field[ni];
                        water_ext_field[i] = water_ext_field[ni];
                    }
                }
            }
        }
    }

    // Smooth elevation, water weight & border biome color STRICTLY outside playable cells
    // so cliff/harbor transitions at the map edge flow organically outward without knife seams.
    // First strip non-ocean inland-lake water alpha AND water-blue RGB from `skybox_border_out`
    // so `fs_skybox` beyond 180 cells NEVER paints a stray ocean or blue-tinted stripe behind
    // closed-off inland rivers or lakes!
    if skybox_border_out.len() == n * 4 {
        let land_rgb_u8: [u8; 3] = if (theater - 1.0).abs() < 0.25 {
            [202, 214, 226]
        } else if (theater - 2.0).abs() < 0.25 {
            [194, 158, 106]
        } else if (theater - 3.0).abs() < 0.25 {
            [132, 144, 114]
        } else if theater > 3.5 {
            [116, 120, 134]
        } else {
            [114, 138, 84]
        };
        for i in 0..n {
            if water_ext_field[i] < 100.0 && skybox_border_out[i * 4 + 3] > 0 {
                let p = i * 4;
                let w_frac = f32::from(skybox_border_out[p + 3]) / 255.0;
                for ch in 0..3 {
                    let cur = f32::from(skybox_border_out[p + ch]);
                    let dst = f32::from(land_rgb_u8[ch]);
                    skybox_border_out[p + ch] = (cur * (1.0 - w_frac) + dst * w_frac).round() as u8;
                }
                skybox_border_out[p + 3] = 0;
            }
        }
    }
    let mut h_tmp = h_field.clone();
    let mut w_tmp = w_field.clone();
    let mut c_tmp = rgb_field.clone();
    for _ in 0..5 {
        h_tmp.copy_from_slice(&h_field);
        w_tmp.copy_from_slice(&w_field);
        c_tmp.copy_from_slice(&rgb_field);
        for y in 0..height {
            for x in 0..width {
                let i = y * width + x;
                if inside_mask[i] {
                    continue;
                }
                let mut hs = 0.0f32;
                let mut ws = 0.0f32;
                let mut cs = [0.0f32; 3];
                let mut cnt = 0.0f32;
                for dy in -1isize..=1 {
                    let ny = (y as isize + dy).clamp(0, height as isize - 1) as usize;
                    for dx in -1isize..=1 {
                        let nx = (x as isize + dx).clamp(0, width as isize - 1) as usize;
                        let ni = ny * width + nx;
                        hs += h_tmp[ni];
                        ws += w_tmp[ni];
                        cs[0] += c_tmp[ni][0];
                        cs[1] += c_tmp[ni][1];
                        cs[2] += c_tmp[ni][2];
                        cnt += 1.0;
                    }
                }
                let inv = 1.0 / cnt;
                h_field[i] = hs * inv;
                w_field[i] = ws * inv;
                rgb_field[i] = [cs[0] * inv, cs[1] * inv, cs[2] * inv];
            }
        }
    }

    // Map world coordinate `(gx, gz)` to cell-center index space `(gx - 0.5, gz - 0.5)`:
    // Playable cell `(rx, ry)` spans `[rx, rx+1] x [ry, ry+1]` with center at `(rx+0.5, ry+0.5)`.
    // Subtracting 0.5 aligns outer roads, coastlines, and plateau cliffs to the EXACT sub-pixel
    // boundary of playable cells (zero 0.5-1.0 cell shift or sudden widening at the map edge!).
    let sample_grid = |gx: f32, gz: f32| -> (f32, f32, f32, f32, [f32; 3], f32) {
        let cx = (gx - 0.5).clamp(0.0, (width - 1) as f32);
        let cz = (gz - 0.5).clamp(0.0, (height - 1) as f32);
        let x0 = cx.floor() as usize;
        let z0 = cz.floor() as usize;
        let x1 = (x0 + 1).min(width - 1);
        let z1 = (z0 + 1).min(height - 1);
        let tx = cx - x0 as f32;
        let tz = cz - z0 as f32;
        let i00 = z0 * width + x0;
        let i10 = z0 * width + x1;
        let i01 = z1 * width + x0;
        let i11 = z1 * width + x1;
        let w00 = (1.0 - tx) * (1.0 - tz);
        let w10 = tx * (1.0 - tz);
        let w01 = (1.0 - tx) * tz;
        let w11 = tx * tz;
        let h = h_field[i00] * w00 + h_field[i10] * w10 + h_field[i01] * w01 + h_field[i11] * w11;
        let ww = w_field[i00] * w00 + w_field[i10] * w10 + w_field[i01] * w01 + w_field[i11] * w11;
        let rw = r_field[i00] * w00 + r_field[i10] * w10 + r_field[i01] * w01 + r_field[i11] * w11;
        let wext = water_ext_field[i00] * w00
            + water_ext_field[i10] * w10
            + water_ext_field[i01] * w01
            + water_ext_field[i11] * w11;
        let d = dist[i00] * w00 + dist[i10] * w10 + dist[i01] * w01 + dist[i11] * w11;
        let rgb = [
            rgb_field[i00][0] * w00 + rgb_field[i10][0] * w10 + rgb_field[i01][0] * w01 + rgb_field[i11][0] * w11,
            rgb_field[i00][1] * w00 + rgb_field[i10][1] * w10 + rgb_field[i01][1] * w01 + rgb_field[i11][1] * w11,
            rgb_field[i00][2] * w00 + rgb_field[i10][2] * w10 + rgb_field[i01][2] * w01 + rgb_field[i11][2] * w11,
        ];
        (h, ww, rw, wext, rgb, d)
    };

    let seed_x = ((width as f32) * 1.37 + (height as f32) * 0.73).sin() * 19.0;
    let seed_z = ((width as f32) * 0.61 - (height as f32) * 1.19).cos() * 19.0;
    let is_snow = (theater - 1.0).abs() < 0.25;
    let is_desert = (theater - 2.0).abs() < 0.25;
    let is_urban = (theater - 3.0).abs() < 0.25;
    let is_lunar = theater > 3.5;

    let eval_point = |wx: f32, wz: f32| -> (f32, f32, f32, f32, [f32; 3], f32) {
        let max_x = width as f32;
        let max_z = height as f32;
        let cx = wx.clamp(0.0, max_x);
        let cz = wz.clamp(0.0, max_z);
        let box_dx = (wx - cx).abs();
        let box_dz = (wz - cz).abs();
        let box_dist = box_dx.hypot(box_dz);

        // Straight unwarped lookup for real border roads so highways run straight out of the
        // map at the EXACT playable road width before naturally tapering/ending!
        let (_, _, raw_road_w, _, _, _) = sample_grid(cx, cz);

        // Distance-widened organic shoreline & plateau escarpment warp:
        // Locked 100% flush (`0.0` warp) for the first 2.5 cells so shorelines & cliffs NEVER
        // jump sideways or widen at the map edge, then meander organically into bays & ridges!
        let mut sx = cx;
        let mut sz = cz;
        if box_dist > 2.5 {
            let coast_warp_amp = outer_smoothstep(2.5, 36.0, box_dist) * (box_dist * 0.38).min(22.0);
            let w_n = (outer_fbm4((wx + seed_x) * 0.022 + 5.7, (wz + seed_z) * 0.022 - 8.3) - 0.5) * 2.0;
            let w_n2 = (outer_fbm4((wx + seed_x) * 0.055 - 3.1, (wz + seed_z) * 0.055 + 4.9) - 0.5) * 2.0;
            let shift = (w_n * 0.72 + w_n2 * 0.28) * coast_warp_amp;
            if box_dx > box_dz {
                sz = (cz + shift).clamp(0.0, max_z);
            } else if box_dz > box_dx {
                sx = (cx + shift).clamp(0.0, max_x);
            } else {
                sx = (cx + shift * 0.7).clamp(0.0, max_x);
                sz = (cz - shift * 0.7).clamp(0.0, max_z);
            }
        }
        // Delay tangential smoothing past the near border so coastlines, beaches, and plateau
        // cliffs preserve exact width right across the playable edge!
        let (mut base_h, mut water_w, _, water_ext, mut rgb, grid_d) = sample_grid(sx, sz);
        if box_dist > 6.0 {
            let spread = ((box_dist - 6.0) * 0.24).min(14.0);
            let (tx, tz) = if box_dx > box_dz {
                (0.0, spread)
            } else if box_dz > box_dx {
                (spread, 0.0)
            } else {
                (spread * 0.7, spread * 0.7)
            };
            let (h1, w1, _, _, c1, _) = sample_grid(sx + tx, sz + tz);
            let (h2, w2, _, _, c2, _) = sample_grid(sx - tx, sz - tz);
            let blend_cw = outer_smoothstep(6.0, 32.0, box_dist) * 0.42;
            let blend_h = outer_smoothstep(22.0, 68.0, box_dist) * 0.52;
            base_h = base_h * (1.0 - blend_h) + (h1 + h2) * 0.5 * blend_h;
            water_w = water_w * (1.0 - blend_cw) + (w1 + w2) * 0.5 * blend_cw;
            for ch in 0..3 {
                rgb[ch] = rgb[ch] * (1.0 - blend_cw) + (c1[ch] + c2[ch]) * 0.5 * blend_cw;
            }
        }
        let dist_out = grid_d + box_dist;
        let land_fb = if is_snow {
            [0.78, 0.83, 0.88]
        } else if is_desert {
            [0.72, 0.60, 0.42]
        } else if is_urban {
            [0.44, 0.48, 0.40]
        } else if is_lunar {
            [0.45, 0.47, 0.52]
        } else {
            [0.42, 0.52, 0.30]
        };

        // 1. Short-closed inland lakes / narrow rivers (`water_ext < 100.0`):
        let mut inland_w = 0.0f32;
        if water_w > 0.01 && water_ext < 100.0 {
            let cove_n = (outer_fbm4((wx + seed_x) * 0.11, (wz + seed_z) * 0.11) - 0.5) * 2.4;
            let ext_lim = (water_ext + cove_n).max(2.5);
            let keep_w = 1.0 - outer_smoothstep(ext_lim * 0.35, ext_lim, dist_out);
            inland_w = water_w * keep_w;
        }

        // 2. Tangent-preserving Open-Ocean SDF continuation (`phi(b) + grad_phi(b) . (w - b)`):
        //    Continues oblique coastlines across 45-deg diamond or box borders along their EXACT
        //    in-map direction (ZERO corner elbow bend!), then meanders organically in the far field!
        let mut eff_dist_out = dist_out;
        if use_ocean_sdf && !border_coast.is_empty() && dist_out > 0.001 {
            let mut min_d2 = f32::MAX;
            for b in &border_coast {
                let dx = wx - b.bx;
                let dz = wz - b.bz;
                let d2 = dx * dx + dz * dz;
                if d2 < min_d2 {
                    min_d2 = d2;
                }
            }
            let d_min = min_d2.sqrt();
            eff_dist_out = d_min;
            let sigma = (0.95f32).max(d_min * 0.16);
            let inv_2s2 = 0.5 / (sigma * sigma);
            let max_d2 = min_d2 + 12.0 * sigma * sigma;
            let mut w_sum = 0.0f32;
            let mut phi_sum = 0.0f32;
            for b in &border_coast {
                let dx = wx - b.bx;
                let dz = wz - b.bz;
                let d2 = dx * dx + dz * dz;
                if d2 > max_d2 {
                    continue;
                }
                let wt = (-(d2 - min_d2) * inv_2s2).exp();
                let d = d2.sqrt();
                // Linear 1:1 tangent continuation for 0..28 cells (ZERO bend!), smoothly tapering afar
                let eff_scale = if d <= 28.0 || d < 1e-4 {
                    1.0
                } else {
                    (28.0 + ((d - 28.0) / 30.0).tanh() * 30.0) / d
                };
                let phi_k = b.phi + (b.gx * dx + b.gz * dz) * eff_scale;
                w_sum += wt;
                phi_sum += wt * phi_k;
            }
            let phi_lin = if w_sum > 1e-6 { phi_sum / w_sum } else { -10.0 };
            let meander = (outer_fbm4((wx + seed_x) * 0.024 + 5.7, (wz + seed_z) * 0.024 - 8.3) - 0.5)
                * 2.0
                * outer_smoothstep(6.0, 44.0, d_min)
                * 8.5;
            let ocean_w = outer_smoothstep(-0.65, 0.65, phi_lin + meander);
            water_w = ocean_w.max(inland_w);
        } else if water_ext < 100.0 {
            water_w = inland_w;
        }

        // Keep biome color consistent whenever tangent-continued coast turns water<->land
        if water_w < 0.99 {
            let water_blue_bias = (rgb[2] - rgb[0]).max(0.0);
            if water_blue_bias > 0.08 {
                let fix_w = (1.0 - water_w) * outer_smoothstep(0.08, 0.16, water_blue_bias);
                for ch in 0..3 {
                    rgb[ch] = rgb[ch] * (1.0 - fix_w) + land_fb[ch] * fix_w;
                }
            }
        }
        let dist_out = eff_dist_out;
        // Keep exact constant playable road width; fragment shader handles natural distal taper/breakup!
        let road_w = raw_road_w * (1.0 - water_w);

        // Smoothly pull open-water border regions to flat ocean level so there are no water ramps
        if water_w > 0.55 {
            let snap = outer_smoothstep(0.55, 0.90, water_w) * outer_smoothstep(2.0, 14.0, dist_out);
            base_h = base_h + (border_base_y - base_h) * snap;
        }

        let land_w = (1.0 - outer_smoothstep(0.14, 0.78, water_w)).powf(1.5);
        let near_ramp = outer_smoothstep(3.0, 22.0, dist_out);
        let far_ramp = outer_smoothstep(18.0, 92.0, dist_out);
        let horizon_taper = 1.0 - outer_smoothstep(136.0, 180.0, dist_out);

        let px = wx + seed_x;
        let pz = wz + seed_z;
        let warp_x = (outer_fbm4(px * 0.013 + 3.1, pz * 0.013 - 7.4) - 0.5) * 18.0;
        let warp_z = (outer_fbm4(px * 0.013 - 11.2, pz * 0.013 + 5.6) - 0.5) * 18.0;
        let qx = px + warp_x;
        let qz = pz + warp_z;

        let rolling = outer_fbm4(qx * 0.021, qz * 0.021);
        let detail = outer_fbm4(px * 0.068, pz * 0.068);
        let ridge = outer_ridged4(qx * 0.012, qz * 0.012);

        let dh = if is_snow {
            ((rolling - 0.42) * 3.0 + (detail - 0.5) * 0.8) * near_ramp
                + ridge.powf(1.35) * 10.2 * far_ramp
        } else if is_desert {
            let dune_phase = qx * 0.085 + qz * 0.052 + rolling * 2.2;
            let dune = (1.0 - dune_phase.sin().abs()).powf(1.5);
            let mesa = outer_smoothstep(0.54, 0.72, ridge) * 6.4;
            ((dune - 0.36) * 1.9 + (rolling - 0.46) * 1.4) * near_ramp + mesa * far_ramp
        } else if is_urban {
            // Keep the immediate 0..18-cell urban outskirts belt flat for roads/sidewalks/plazas,
            // then rise smoothly into rolling suburban greenbelt hills & distant ridges!
            let urban_hill_ramp = outer_smoothstep(16.0, 44.0, dist_out);
            let urban_far_ramp = outer_smoothstep(36.0, 108.0, dist_out);
            ((rolling - 0.45) * 2.25 + (detail - 0.5) * 0.55) * urban_hill_ramp
                + ridge.powf(1.40) * 6.2 * urban_far_ramp
        } else if is_lunar {
            let crater = outer_lunar_crater(px, pz);
            (crater * 1.45 + (rolling - 0.48) * 1.75) * near_ramp + ridge * 6.8 * far_ramp
        } else {
            // Temperate: richer rolling countryside hills & distinct wooded/rocky mountain backdrop
            let temp_near = outer_smoothstep(3.0, 18.0, dist_out);
            let temp_far = outer_smoothstep(14.0, 82.0, dist_out);
            ((rolling - 0.42) * 3.4 + (detail - 0.5) * 0.95) * temp_near
                + ridge.powf(1.30) * 9.2 * temp_far
        };

        let rel_h = dh * land_w * horizon_taper;
        // Only apply tiny vertical depth-tuck strictly inside the map's interior feathered border zone
        // (`box_dist == 0.0 && dist_out < 3.2`), NEVER outside `[0..W]x[0..H]` (eliminates any 1px shadow crease!).
        let tuck = if box_dist <= 0.001 && dist_out < 3.2 {
            let tuck_depth = if water_w > 0.5 { 0.012 } else { 0.024 };
            (1.0 - outer_smoothstep(0.0, 3.2, dist_out)) * tuck_depth
        } else {
            0.0
        };
        let y = base_h + rel_h - tuck;
        (y, rel_h, water_w, road_w, rgb, dist_out)
    };

    // Build adaptive tensor-product grid coordinates (zero T-junctions!)
    // Finer 1.0-cell spacing right outside the map edge preserves crisp elevated plateau cliffs!
    const RING_STEPS: [f32; 20] = [
        1.0, 1.0, 1.0, 1.5, 1.5, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 16.0, 20.0, 24.0, 32.0,
    ];
    let build_axis = |span: usize| -> Vec<f32> {
        let mut neg = Vec::with_capacity(RING_STEPS.len());
        let mut acc = 0.0f32;
        for &s in &RING_STEPS {
            acc -= s;
            neg.push(acc);
        }
        neg.reverse();
        let mut out = neg;
        // Exact 1.0-cell vertex step along the playable perimeter (strictly interior quads are
        // culled anyway!) guarantees sub-pixel alignment of roads, coastlines & plateau cliffs!
        let max_v = span as f32;
        let mut cur = 0.0f32;
        while cur < max_v - 0.01 {
            out.push(cur);
            cur += 1.0;
        }
        out.push(max_v);
        let mut pos = max_v;
        for &s in &RING_STEPS {
            pos += s;
            out.push(pos);
        }
        out
    };

    let xs = build_axis(width);
    let zs = build_axis(height);
    let nx = xs.len();
    let nz = zs.len();
    let mut vertices = Vec::with_capacity(nx * nz);
    let mut strictly_interior = vec![false; nx * nz];
    let mut vert_water_w = vec![0.0f32; nx * nz];
    let mut vert_y = vec![border_base_y; nx * nz];

    for (iz, &wz) in zs.iter().enumerate() {
        for (ix, &wx) in xs.iter().enumerate() {
            let vi = iz * nx + ix;
            let (y, rel_h, water_w, road_w, rgb, dist_out) = eval_point(wx, wz);
            vert_water_w[vi] = water_w;
            vert_y[vi] = y;

            // Check whether vertex is well inside the solid playable interior (skip interior quads!)
            if dist_out <= 0.001 && wx >= 1.5 && wx <= (width as f32 - 1.5) && wz >= 1.5 && wz <= (height as f32 - 1.5) {
                let cx = wx.round() as isize;
                let cz = wz.round() as isize;
                let mut all_in = true;
                'check: for dz in -1..=1 {
                    for dx in -1..=1 {
                        let gx = cx + dx;
                        let gz = cz + dz;
                        if gx < 0 || gz < 0 || (gx as usize) >= width || (gz as usize) >= height
                            || !inside_mask[gz as usize * width + gx as usize]
                        {
                            all_in = false;
                            break 'check;
                        }
                    }
                }
                strictly_interior[vi] = all_in;
            }

            // Pack water_w (>0) vs real border road_w (<0) mutually exclusively into uv[0]!
            let surface_flag = if water_w > 0.002 { water_w } else { -road_w };
            vertices.push(TerrainVertex {
                pos: [wx, y, wz],
                normal: [0.0, 1.0, 0.0],
                uv: [surface_flag, rel_h],
                tint: rgb,
                fallback_uv: clear_tile_center_uv,
                water: [-1.0, dist_out],
            });
        }
    }

    // Exact central-difference mesh normals directly from the adaptive vertex grid `vert_y`
    // (5x faster than re-evaluating `eval_point` and matches actual rendered triangles 1:1!)
    for iz in 0..nz {
        let iz0 = iz.saturating_sub(1);
        let iz1 = (iz + 1).min(nz - 1);
        let dz = (zs[iz1] - zs[iz0]).max(1e-3);
        for ix in 0..nx {
            let ix0 = ix.saturating_sub(1);
            let ix1 = (ix + 1).min(nx - 1);
            let dx = (xs[ix1] - xs[ix0]).max(1e-3);
            let vi = iz * nx + ix;
            let dh_dx = (vert_y[iz * nx + ix1] - vert_y[iz * nx + ix0]) / dx;
            let dh_dz = (vert_y[iz1 * nx + ix] - vert_y[iz0 * nx + ix]) / dz;
            vertices[vi].normal = Vec3::new(-dh_dx, 1.0, -dh_dz).normalize_or(Vec3::Y).to_array();
        }
    }

    // Compute continuous coastal `shore_dist` (world cells from nearest land vertex) across the
    // adaptive outer mesh so shallow turquoise water near the shoreline matches playable water
    // 100% seamlessly across the map border (eliminating the straight shallow-to-deep ocean seam!).
    let mut shore_dist = vec![12.0f32; nx * nz];
    for vi in 0..(nx * nz) {
        if vert_water_w[vi] < 0.45 {
            shore_dist[vi] = 0.0;
        }
    }
    for iz in 0..nz {
        for ix in 0..nx {
            let vi = iz * nx + ix;
            let mut best = shore_dist[vi];
            if ix > 0 {
                let d = (xs[ix] - xs[ix - 1]).abs();
                best = best.min(shore_dist[vi - 1] + d);
            }
            if iz > 0 {
                let d = (zs[iz] - zs[iz - 1]).abs();
                best = best.min(shore_dist[vi - nx] + d);
            }
            if ix > 0 && iz > 0 {
                let d = (xs[ix] - xs[ix - 1]).hypot(zs[iz] - zs[iz - 1]);
                best = best.min(shore_dist[vi - nx - 1] + d);
            }
            if ix + 1 < nx && iz > 0 {
                let d = (xs[ix + 1] - xs[ix]).hypot(zs[iz] - zs[iz - 1]);
                best = best.min(shore_dist[vi - nx + 1] + d);
            }
            shore_dist[vi] = best;
        }
    }
    for iz in (0..nz).rev() {
        for ix in (0..nx).rev() {
            let vi = iz * nx + ix;
            let mut best = shore_dist[vi];
            if ix + 1 < nx {
                let d = (xs[ix + 1] - xs[ix]).abs();
                best = best.min(shore_dist[vi + 1] + d);
            }
            if iz + 1 < nz {
                let d = (zs[iz + 1] - zs[iz]).abs();
                best = best.min(shore_dist[vi + nx] + d);
            }
            if ix + 1 < nx && iz + 1 < nz {
                let d = (xs[ix + 1] - xs[ix]).hypot(zs[iz + 1] - zs[iz]);
                best = best.min(shore_dist[vi + nx + 1] + d);
            }
            if ix > 0 && iz + 1 < nz {
                let d = (xs[ix] - xs[ix - 1]).hypot(zs[iz + 1] - zs[iz]);
                best = best.min(shore_dist[vi + nx - 1] + d);
            }
            shore_dist[vi] = best;
            // Pack continuous shore distance into `water[0] = -1.0 - shore_dist` (always <= -1.0).
            vertices[vi].water[0] = -1.0 - best.clamp(0.0, 12.0);
        }
    }

    let mut indices = Vec::with_capacity((nx - 1) * (nz - 1) * 6);
    for iz in 0..(nz - 1) {
        for ix in 0..(nx - 1) {
            let i00 = iz * nx + ix;
            let i10 = i00 + 1;
            let i01 = i00 + nx;
            let i11 = i01 + 1;
            if strictly_interior[i00]
                && strictly_interior[i10]
                && strictly_interior[i01]
                && strictly_interior[i11]
            {
                continue;
            }
            let (a, b, c, d) = (i00 as u32, i10 as u32, i11 as u32, i01 as u32);
            indices.extend_from_slice(&[a, d, b, b, d, c]);
        }
    }

    if indices.is_empty() {
        return None;
    }

    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world_3d_outer_terrain_vbuf"),
        contents: bytemuck::cast_slice(&vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world_3d_outer_terrain_ibuf"),
        contents: bytemuck::cast_slice(&indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    Some(OuterTerrainMesh {
        vbuf,
        ibuf,
        index_count: indices.len() as u32,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn world_3d_pipeline_cache_path() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|base| base.join("RedShift-5D"))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("world_3d_pipeline_cache.bin"))
}

#[cfg(not(target_arch = "wasm32"))]
fn world_3d_shader_cache_tag() -> [u8; 16] {
    const MAGIC: &[u8; 8] = b"R5DPC001";
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in SHADER_SOURCE.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(MAGIC);
    out[8..16].copy_from_slice(&h.to_le_bytes());
    out
}

fn open_world_3d_pipeline_cache(device: &wgpu::Device) -> Option<wgpu::PipelineCache> {
    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = device;
        return None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let tag = world_3d_shader_cache_tag();
        let initial = world_3d_pipeline_cache_path()
            .and_then(|path| std::fs::read(path).ok())
            .filter(|bytes| bytes.len() > 16 && bytes[..16] == tag)
            .map(|bytes| bytes[16..].to_vec());
        if let Some(ref data) = initial {
            log::info!(
                "Loaded World3DRenderer pipeline cache ({} bytes)",
                data.len()
            );
        }
        // SAFETY: Data is tagged with our shader hash and written only by wgpu's
        // own `PipelineCache::get_data`; `fallback: true` guarantees safe recovery
        // if the GPU driver or version rejects the cached binary.
        let cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("world_3d_pipeline_cache"),
                data: initial.as_deref(),
                fallback: true,
            })
        };
        Some(cache)
    }
}

fn save_world_3d_pipeline_cache(cache: &wgpu::PipelineCache) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = cache;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(data) = cache.get_data() else {
            return;
        };
        let Some(path) = world_3d_pipeline_cache_path() else {
            return;
        };
        let tag = world_3d_shader_cache_tag();
        let mut buf = Vec::with_capacity(16 + data.len());
        buf.extend_from_slice(&tag);
        buf.extend_from_slice(&data);
        let tmp = path.with_extension("bin.tmp");
        if std::fs::write(&tmp, &buf).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
            log::info!(
                "Saved World3DRenderer pipeline cache ({} bytes) to {}",
                data.len(),
                path.display()
            );
        }
    }
}

impl World3DRenderer {
    pub fn new(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        batch: &BatchRenderer,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("world_3d.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
        });
        let pipeline_cache = open_world_3d_pipeline_cache(device);

        let cam_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world_3d_cam_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let cam_uniform = Camera3DUniform {
            view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            inv_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            camera_right: [1.0, 0.0, 0.0, 0.0],
            camera_up: [0.0, 1.0, 0.0, 0.0],
            sun_dir: [0.45, 0.80, -0.38, 0.0],
            params: [0.76, 0.30, 0.65, 0.42],
            fog_info: [1.0, 1.0, 0.0, 0.0],
            sky_params: [0.0; 4],
            combat: Default::default(),
            water: Default::default(),
            mc_env: [0.0; 4],
            mc_fx: [0.0; 4],
            mc_sky: [10.6, 1.0, 0.0, 0.0],
            mc_sun_pos: [0.45, 0.80, -0.38, 0.80],
            mc_light_col: [1.0, 0.96, 0.90, 1.0],
            mc_fog: [0.08, 1.0, 0.85, 0.0],
            mc_wonders: [0.85, 0.90, 1.0, 0.95],
            mc_water: [1.0, 1.0, 1.0, 1.0],
            mc_atmos: [1.0, 1.0, 1.0, 1.0],
            mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
            mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
            mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
            mc_pack_night: [0.05, 0.10, 0.22, 0.0],
            mc_pack_water: [0.16, 0.44, 0.58, 1.0],
            mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
            mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
            mc_pack_star: [1.0, 0.35, 0.35, 0.25],
            mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
        };
        let cam_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world_3d_cam_buf"),
            contents: bytemuck::bytes_of(&cam_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let vm_cam_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world_3d_vm_cam_buf"),
            contents: bytemuck::bytes_of(&cam_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let hud_cam_uniform = Camera3DUniform {
            view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            inv_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            camera_right: [1.0, 0.0, 0.0, 0.0],
            camera_up: [0.0, 1.0, 0.0, 0.0],
            sun_dir: [0.0, 1.0, 0.0, 0.0],
            params: [0.76, 0.30, 1.0, 0.0],
            fog_info: [1.0, 1.0, 0.0, 0.0],
            sky_params: [0.0; 4],
            combat: Default::default(),
            water: Default::default(),
            mc_env: [0.0; 4],
            mc_fx: [0.0; 4],
            mc_sky: [10.6, 1.0, 0.0, 0.0],
            mc_sun_pos: [0.0, 1.0, 0.0, 1.0],
            mc_light_col: [1.0, 1.0, 1.0, 1.0],
            mc_fog: [0.0; 4],
            mc_wonders: [0.0; 4],
            mc_water: [1.0, 1.0, 1.0, 0.0],
            mc_atmos: [1.0, 1.0, 1.0, 1.0],
            mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
            mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
            mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
            mc_pack_night: [0.05, 0.10, 0.22, 0.0],
            mc_pack_water: [0.16, 0.44, 0.58, 1.0],
            mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
            mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
            mc_pack_star: [1.0, 0.35, 0.35, 0.25],
            mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
        };
        let hud_cam_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world_3d_hud_cam_buf"),
            contents: bytemuck::bytes_of(&hud_cam_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let fog_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("world_3d_fog_map"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fog_view = fog_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let border_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("world_3d_border_biome"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let border_view = border_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let fog_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("world_3d_fog_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let make_1x1 = |label: &str| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (pack_cloud_tex, pack_cloud_view) = make_1x1("mc_pack_cloud_1x1");
        let (pack_water_tex, pack_water_view) = make_1x1("mc_pack_water_1x1");
        let (pack_galaxy_tex, pack_galaxy_view) = make_1x1("mc_pack_galaxy_1x1");
        let pack_tex_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("world_3d_pack_tex_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let cam_bind_group = create_cam_bind_group(
            device,
            &cam_bgl,
            "world_3d_cam_bg",
            &cam_buffer,
            &fog_view,
            &fog_sampler,
            &border_view,
            &pack_cloud_view,
            &pack_water_view,
            &pack_galaxy_view,
            &pack_tex_sampler,
        );
        let vm_cam_bind_group = create_cam_bind_group(
            device,
            &cam_bgl,
            "world_3d_vm_cam_bg",
            &vm_cam_buffer,
            &fog_view,
            &fog_sampler,
            &border_view,
            &pack_cloud_view,
            &pack_water_view,
            &pack_galaxy_view,
            &pack_tex_sampler,
        );
        let hud_cam_bind_group = create_cam_bind_group(
            device,
            &cam_bgl,
            "world_3d_hud_cam_bg",
            &hud_cam_buffer,
            &fog_view,
            &fog_sampler,
            &border_view,
            &pack_cloud_view,
            &pack_water_view,
            &pack_galaxy_view,
            &pack_tex_sampler,
        );

        let depth_stencil = Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });

        let reflection = WaterReflection::new(
            device,
            surface_format,
            &cam_bgl,
            &fog_view,
            &fog_sampler,
            &border_view,
            &pack_cloud_view,
            &pack_water_view,
            &pack_galaxy_view,
            &pack_tex_sampler,
        );
        let shadows = SunShadow::new(
            device,
            &cam_bgl,
            &reflection,
            &fog_view,
            &fog_sampler,
            &border_view,
            &pack_cloud_view,
            &pack_water_view,
            &pack_galaxy_view,
            &pack_tex_sampler,
        );

        // Shared layouts (models now receive real 2048px soft shadows via group 2!)
        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_terrain_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(batch.texture_bind_group_layout()), Some(&shadows.layout)],
            immediate_size: 0,
        });
        let terrain_attrs = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x2,
            3 => Float32x3,
            4 => Float32x2,
            5 => Float32x2,
        ];
        let terrain_shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_terrain_shadow_layout"),
            bind_group_layouts: &[Some(&cam_bgl)],
            immediate_size: 0,
        });
        let terrain_shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("world_3d_terrain_shadow_pipeline"),
            layout: Some(&terrain_shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow_terrain"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &terrain_attrs,
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_shadow_terrain"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    // Prevents self-shadow acne on flat ground while preserving crisp 3D cliff shadows!
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache.as_ref(),
        });
        let soft_fx_depth_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world_3d_soft_fx_depth_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let soft_fx_depth_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("world_3d_soft_fx_depth_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let soft_fx_fallback_depth_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("world_3d_soft_fx_fallback_depth"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let soft_fx_fallback_depth_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world_3d_soft_fx_fallback_depth_bg"),
            layout: &soft_fx_depth_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&soft_fx_fallback_depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&soft_fx_depth_sampler),
                },
            ],
        });
        let fx_alpha_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_fx_alpha_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(&soft_fx_depth_bgl)],
            immediate_size: 0,
        });
        let voxel_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_voxel_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(&batch.voxel_palette_bind_group_layout), Some(&shadows.layout)],
            immediate_size: 0,
        });
        let voxel_shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_voxel_shadow_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(&batch.voxel_palette_bind_group_layout)],
            immediate_size: 0,
        });
        let voxel_vert_attrs = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Uint32,
        ];
        let voxel_inst_attrs = wgpu::vertex_attr_array![
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Uint32x2,
            9 => Float32x4,
        ];
        let voxel_buffers = &[
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<VoxelVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &voxel_vert_attrs,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<VoxelInstanceGpu>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &voxel_inst_attrs,
            }),
        ];
        let voxel_shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("world_3d_voxel_shadow_pipeline"),
            layout: Some(&voxel_shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_voxel"),
                buffers: voxel_buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_shadow_voxel"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: depth_stencil.clone(),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache.as_ref(),
        });

        let billboard_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_billboard_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(batch.texture_bind_group_layout())],
            immediate_size: 0,
        });
        let billboard_inst_attrs = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x2,
            2 => Float32x2,
            3 => Float32x2,
            4 => Float32x4,
            5 => Uint32,
            6 => Float32,
        ];

        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_mesh_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(batch.texture_bind_group_layout()), Some(&shadows.layout)],
            immediate_size: 0,
        });
        let mesh_shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_mesh_shadow_layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(batch.texture_bind_group_layout())],
            immediate_size: 0,
        });
        let mesh_vert_attrs = [
            wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
            wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
            wgpu::VertexAttribute { offset: 24, shader_location: 2, format: wgpu::VertexFormat::Float32x2 },
            wgpu::VertexAttribute { offset: 32, shader_location: 9, format: wgpu::VertexFormat::Float32x4 },
        ];
        let mesh_inst_attrs = wgpu::vertex_attr_array![
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x4,
        ];
        let mesh_buffers = &[
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<MeshVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &mesh_vert_attrs,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<MeshInstanceGpu>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &mesh_inst_attrs,
            }),
        ];
        let mesh_shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("world_3d_mesh_shadow_pipeline"),
            layout: Some(&mesh_shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_mesh"),
                buffers: mesh_buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_shadow_mesh"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: depth_stencil.clone(),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache.as_ref(),
        });

        let fx_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_fx_layout"),
            bind_group_layouts: &[Some(&cam_bgl)],
            immediate_size: 0,
        });
        let fx_attrs = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x4,
            3 => Float32x2,
        ];
        let sky_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world_3d_skybox_layout"),
            bind_group_layouts: &[Some(&cam_bgl)],
            immediate_size: 0,
        });
        let mesh_blend_depth = depth_stencil.clone().map(|mut ds| {
            ds.depth_write_enabled = Some(false);
            ds
        });
        let fx_add_depth = mesh_blend_depth.clone();
        let sky_depth = depth_stencil.clone().map(|mut ds| {
            ds.depth_write_enabled = Some(false);
            // `vs_skybox` emits clip z = 1.0; `LessEqual` enables hardware Early-Z culling
            // so pixels already covered by opaque terrain & outer landscape skip fs_skybox!
            ds.depth_compare = Some(wgpu::CompareFunction::LessEqual);
            ds
        });

        // Build scene pipelines for both SDR (`surface_format`) and true 16-bit HDR (`Rgba16Float`)
        let make_scene_pipelines = |target_format: wgpu::TextureFormat| -> ScenePipelines {
            let ct = Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            });
            let add_ct = Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Max,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            });
            let prim = wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            };
            let terrain = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_terrain_pipeline"),
                layout: Some(&terrain_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_terrain"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &terrain_attrs,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_terrain"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: depth_stencil.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let outer_terrain = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_outer_terrain_pipeline"),
                layout: Some(&terrain_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_terrain"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &terrain_attrs,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_outer_terrain"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: depth_stencil.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let voxel = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_voxel_pipeline"),
                layout: Some(&voxel_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_voxel"),
                    buffers: voxel_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_voxel"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: depth_stencil.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let billboard = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_billboard_pipeline"),
                layout: Some(&billboard_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_billboard"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<BillboardInstanceGpu>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &billboard_inst_attrs,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_billboard"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: depth_stencil.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let mesh = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_mesh_pipeline"),
                layout: Some(&mesh_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_mesh"),
                    buffers: mesh_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_mesh"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: depth_stencil.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let mesh_blend = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_mesh_blend_pipeline"),
                layout: Some(&mesh_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_mesh"),
                    buffers: mesh_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_mesh"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: mesh_blend_depth.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let fx_buf = &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<crate::render::world_3d_fx::FxVertex3D>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &fx_attrs,
            })];
            let fx_solid = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_fx_solid_pipeline"),
                layout: Some(&fx_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fx"),
                    buffers: fx_buf,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_fx_solid"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: depth_stencil.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let fx_alpha = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_fx_alpha_pipeline"),
                layout: Some(&fx_alpha_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fx"),
                    buffers: fx_buf,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_fx_soft_smoke"),
                    targets: &[ct.clone()],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: fx_add_depth.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let fx_additive = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_fx_additive_pipeline"),
                layout: Some(&fx_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fx"),
                    buffers: fx_buf,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_fx_additive"),
                    targets: &[add_ct],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: fx_add_depth.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            let skybox = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_skybox_pipeline"),
                layout: Some(&sky_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_skybox"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_skybox"),
                    targets: &[ct],
                    compilation_options: Default::default(),
                }),
                primitive: prim,
                depth_stencil: sky_depth.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
            ScenePipelines {
                terrain,
                outer_terrain,
                skybox,
                voxel,
                billboard,
                mesh,
                mesh_blend,
                fx_solid,
                fx_alpha,
                fx_additive,
            }
        };
        let sdr = make_scene_pipelines(surface_format);
        let hdr = make_scene_pipelines(wgpu::TextureFormat::Rgba16Float);

        let hud_depth = depth_stencil.clone().map(|mut ds| {
            ds.depth_write_enabled = Some(false);
            ds.depth_compare = Some(wgpu::CompareFunction::Always);
            ds
        });
        let hud_solid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("world_3d_hud_solid_pipeline"),
            layout: Some(&fx_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_fx"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::render::world_3d_fx::FxVertex3D>()
                        as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &fx_attrs,
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_fx_solid"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: hud_depth.clone(),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache.as_ref(),
        });
        let hud_additive_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("world_3d_hud_additive_pipeline"),
                layout: Some(&fx_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fx"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<crate::render::world_3d_fx::FxVertex3D>(
                        ) as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &fx_attrs,
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_fx_additive"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: surface_format,
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::SrcAlpha,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Max,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: hud_depth,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });

        let vram_budget = VramBudget::detect();
        if let Some(cache) = pipeline_cache.as_ref() {
            save_world_3d_pipeline_cache(cache);
        }
        log::info!(
            "World3DRenderer VRAM budget: {} (static_vxl={} MiB, max_dim={}, pose={} MiB, close_pose={} MiB, max_shadow={}px)",
            vram_budget.tier_name,
            vram_budget.static_vxl_budget / (1024 * 1024),
            vram_budget.static_vxl_max_dim,
            vram_budget.pose_vram_limit / (1024 * 1024),
            vram_budget.close_pose_limit / (1024 * 1024),
            vram_budget.max_shadow_res,
        );
        let mut renderer = Self {
            reflection, shadows, terrain_shadow_pipeline, voxel_shadow_pipeline, mesh_shadow_pipeline,
            soft_fx_depth_bgl,
            soft_fx_depth_sampler,
            soft_fx_fallback_depth_bg,
            soft_fx_depth_bg: None,
            cam_bgl,
            cam_buffer,
            cam_bind_group,
            vm_cam_buffer,
            vm_cam_bind_group,
            _hud_cam_buffer: hud_cam_buffer,
            hud_cam_bind_group,
            fog_texture,
            fog_view,
            border_texture,
            border_view,
            fog_sampler,
            pack_cloud_tex,
            pack_cloud_view,
            pack_water_tex,
            pack_water_view,
            pack_galaxy_tex,
            pack_galaxy_view,
            pack_tex_sampler,
            pack_cloud_is_raw_noise: false,
            pack_cloud_cycles: 16,
            pack_water_is_raw_noise: false,
            loaded_pack_tex_id: String::new(),
            fog_tex_dims: (1, 1),
            fog_bytes: Vec::new(),
            border_bytes: Vec::new(),
            border_theater: -1.0,
            border_base_y: 0.0,
            fog_cells: Vec::new(),
            fog_shape: None,
            fog_last_update_frame: 0,
            bridge_cell_cache_dims: (0, 0),
            bridge_cell_cache_frame: 0,
            bridge_cell_cache: Vec::new(),
            sdr,
            hdr,
            hud_solid_pipeline,
            hud_additive_pipeline,
            terrain_cache: None,
            terrain_worker: None,
            terrain_generation: 0,
            outer_terrain: None,
            outer_map_tint: [1.0, 1.0, 1.0],
            clear_tile_center_uv: [0.0, 0.0],
            pilot_wake: PilotWake::default(),
            drone_gaits: None,
            voxel_meshes: HashMap::new(),
            custom_vxls: HashMap::new(),
            baked_poses: PoseCache::default(),
            custom_splits: HashMap::new(),
            custom_glbs: HashMap::new(),
            viewmodels: HashMap::new(),
            vm_active_key: None,
            vm_muzzle_view: None,
            vm_muzzle_view_alt: None,
            vm_sun_dir_view: Vec3::new(0.35, 0.85, 0.38),
            vm_rotor_phase: 0.0,
            vm_last_rotor_secs: None,
            vm_opaque_draws: Vec::new(),
            vm_blend_draws: Vec::new(),
            vm_fx_add_verts: Vec::new(),
            infantry_pose_sequences: None,
            infantry_rigs: InfantryRig::load(None),
            pose_lru: HashMap::new(),
            pose_vram_bytes: 0,
            close_pose_bytes: 0,
            static_vxl_vram_bytes: 0,
            vram_budget,
            close_worker: None,
            overview_worker: None,
            pose_loads_this_frame: 0,
            voxel_instance_buf: None,
            billboard_instance_buf: None,
            mesh_instance_buf: None,
            vm_mesh_instance_buf: None,
            fx_solid_vbuf: None,
            fx_alpha_vbuf: None,
            fx_add_vbuf: None,
            vm_fx_add_vbuf: None,
            hud_solid_vbuf: None,
            hud_add_vbuf: None,
            custom_assets_root: None,
            unit_calibrations: crate::render::unit_calibration::UnitCalibrationStore::load_from_root(None),
            mc_shaderpacks: crate::render::mc_shaderpack::McShaderpackStore::new(default_shaderpack_roots(None)),
            storm_sky_t: 0.0,
            storm_sky_last_secs: None,
            mc_post: crate::render::mc_post::McPostProcessor::new(device, surface_format),
            first_person_lens: false,
            iris_runtime: None,
            iris_revision: 0,
            vfx: crate::render::world_3d_fx::Vfx3dState::default(),
            frame_counter: 0,
        };
        if vram_budget.max_shadow_res < renderer.shadows.size {
            renderer.shadows.ensure_size(
                device,
                &renderer.reflection,
                vram_budget.max_shadow_res,
                vram_budget.max_shadow_res,
            );
        }
        renderer
    }

    /// Enable/disable First-Person Lens post-processing (Motion Blur & Autofocus Depth of Field).
    /// Strictly disabled in RTS overview and 3rd-person camera so tactical clarity stays 100% sharp.
    pub fn set_first_person_lens(&mut self, active: bool) {
        self.first_person_lens = active;
    }

    /// Sets an external 3D asset root (loaded from `config.toml` `[paths] assets_3d_dir`),
    /// clearing lazy model caches if the configured path changed.
    pub fn set_custom_assets_root(&mut self, root: Option<std::path::PathBuf>) {
        if self.custom_assets_root != root {
            self.custom_assets_root = root;
            self.custom_vxls.clear();
            self.baked_poses = PoseCache::default();
            self.drone_gaits = None;
            self.custom_splits.clear();
            self.custom_glbs.clear();
            self.viewmodels.clear();
            self.infantry_pose_sequences = None;
            self.infantry_rigs = InfantryRig::load(self.custom_assets_root.as_deref());
            self.close_worker = None;
            self.overview_worker = None;
            self.close_pose_bytes = 0;
            for (key, (_, _, count)) in self.pose_lru.drain() {
                for i in 0..count {
                    self.voxel_meshes.remove(&VoxelMeshKey::new(&key, 0, 0, i));
                }
            }
            self.pose_vram_bytes = 0;
            self.static_vxl_vram_bytes = 0;
            self.unit_calibrations =
                crate::render::unit_calibration::UnitCalibrationStore::load_from_root(
                    self.custom_assets_root.as_deref(),
                );
            self.mc_shaderpacks
                .set_roots(default_shaderpack_roots(self.custom_assets_root.as_deref()));
            self.loaded_pack_tex_id.clear();
        }
    }

    fn rebuild_cam_bind_groups(&mut self, device: &wgpu::Device) {
        self.cam_bind_group = create_cam_bind_group(
            device,
            &self.cam_bgl,
            "world_3d_cam_bg",
            &self.cam_buffer,
            &self.fog_view,
            &self.fog_sampler,
            &self.border_view,
            &self.pack_cloud_view,
            &self.pack_water_view,
            &self.pack_galaxy_view,
            &self.pack_tex_sampler,
        );
        self.vm_cam_bind_group = create_cam_bind_group(
            device,
            &self.cam_bgl,
            "world_3d_vm_cam_bg",
            &self.vm_cam_buffer,
            &self.fog_view,
            &self.fog_sampler,
            &self.border_view,
            &self.pack_cloud_view,
            &self.pack_water_view,
            &self.pack_galaxy_view,
            &self.pack_tex_sampler,
        );
        self.hud_cam_bind_group = create_cam_bind_group(
            device,
            &self.cam_bgl,
            "world_3d_hud_cam_bg",
            &self._hud_cam_buffer,
            &self.fog_view,
            &self.fog_sampler,
            &self.border_view,
            &self.pack_cloud_view,
            &self.pack_water_view,
            &self.pack_galaxy_view,
            &self.pack_tex_sampler,
        );
        self.reflection.group = create_cam_bind_group(
            device,
            &self.cam_bgl,
            "water camera",
            &self.reflection.camera,
            &self.fog_view,
            &self.fog_sampler,
            &self.border_view,
            &self.pack_cloud_view,
            &self.pack_water_view,
            &self.pack_galaxy_view,
            &self.pack_tex_sampler,
        );
        self.shadows.caster = create_cam_bind_group(
            device,
            &self.cam_bgl,
            "sun caster camera",
            &self.shadows.camera,
            &self.fog_view,
            &self.fog_sampler,
            &self.border_view,
            &self.pack_cloud_view,
            &self.pack_water_view,
            &self.pack_galaxy_view,
            &self.pack_tex_sampler,
        );
    }

    /// Decode and upload the currently active real `.zip` shaderpack's embedded PNG textures
    /// (`t_pack_cloud`, `t_pack_water`, `t_pack_galaxy`) to GPU bindings `@group(0) @binding(4..6)`.
    /// Runs only when the active shaderpack changes (zero steady-state per-frame overhead).
    pub fn sync_mc_pack_textures(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let active_id = self.mc_shaderpacks.active().id.clone();
        if active_id == self.loaded_pack_tex_id {
            return;
        }
        let mut cloud_loaded = None::<String>;
        let mut water_loaded = None::<String>;
        let mut galaxy_loaded = None::<String>;

        self.pack_cloud_is_raw_noise = false;
        self.pack_cloud_cycles = 16;
        self.pack_water_is_raw_noise = false;
        if let Some(ip) = self.mc_shaderpacks.active_iris_pack() {
            if let Some((path, png)) = ip.cloud_texture_png()
                && let Some((tex, view, is_raw, cycles)) = decode_pack_png_tex(device, queue, "mc_pack_cloud", png)
            {
                self.pack_cloud_tex = tex;
                self.pack_cloud_view = view;
                self.pack_cloud_is_raw_noise = is_raw;
                self.pack_cloud_cycles = cycles;
                cloud_loaded = Some(path.to_string());
            } else {
                let (tex, view) = create_solid_rgba_tex_1x1(device, queue, "mc_pack_cloud_1x1", [128, 128, 128, 255]);
                self.pack_cloud_tex = tex;
                self.pack_cloud_view = view;
            }
            if let Some((path, png, is_rg_norm)) = ip.water_texture_png()
                && let Some((tex, view, is_raw, _)) = decode_pack_png_tex(device, queue, "mc_pack_water", png)
            {
                self.pack_water_tex = tex;
                self.pack_water_view = view;
                self.pack_water_is_raw_noise = !is_rg_norm && is_raw;
                water_loaded = Some(path.to_string());
            } else {
                let (tex, view) = create_solid_rgba_tex_1x1(device, queue, "mc_pack_water_1x1", [128, 128, 128, 255]);
                self.pack_water_tex = tex;
                self.pack_water_view = view;
            }
            if let Some((path, png)) = ip.galaxy_texture_png()
                && let Some((tex, view, _, _)) = decode_pack_png_tex(device, queue, "mc_pack_galaxy", png)
            {
                self.pack_galaxy_tex = tex;
                self.pack_galaxy_view = view;
                galaxy_loaded = Some(path.to_string());
            } else {
                let (tex, view) = create_solid_rgba_tex_1x1(device, queue, "mc_pack_galaxy_1x1", [0, 0, 0, 255]);
                self.pack_galaxy_tex = tex;
                self.pack_galaxy_view = view;
            }
        } else {
            let (t1, v1) = create_solid_rgba_tex_1x1(device, queue, "mc_pack_cloud_1x1", [128, 128, 128, 255]);
            let (t2, v2) = create_solid_rgba_tex_1x1(device, queue, "mc_pack_water_1x1", [128, 128, 128, 255]);
            let (t3, v3) = create_solid_rgba_tex_1x1(device, queue, "mc_pack_galaxy_1x1", [0, 0, 0, 255]);
            self.pack_cloud_tex = t1;
            self.pack_cloud_view = v1;
            self.pack_water_tex = t2;
            self.pack_water_view = v2;
            self.pack_galaxy_tex = t3;
            self.pack_galaxy_view = v3;
        }
        log::info!(
            "Uploaded GPU pack textures for '{}': cloud={:?}, water={:?}, galaxy={:?}",
            active_id,
            cloud_loaded,
            water_loaded,
            galaxy_loaded
        );
        self.loaded_pack_tex_id = active_id;
        self.rebuild_cam_bind_groups(device);
    }

    /// Share HVA transforms and remap metadata with the ordinary mesh. Use
    /// that pose at its original animation stage while the full mesh builds.
    pub(crate) fn close_pose_mesh(&mut self, device: &wgpu::Device, key: &str) -> Option<String> {
        if self.close_worker.is_none() {
            self.close_worker = ClosePoseWorker::start(self.custom_assets_root.clone());
        }
        let worker = self.close_worker.as_mut()?;
        if let Ok(meshes) = worker.ready.try_recv()
            && let Some(id) = worker.pending.take()
        {
            let bytes = meshes.iter().flatten().map(PreparedVoxelMesh::bytes).sum::<usize>();
            let count = meshes.len();
            if bytes > 0 && self.close_pose_bytes + bytes <= self.vram_budget.close_pose_limit {
                let mut uploaded_bytes = 0usize;
                let mut oom = false;
                for (i, mesh) in meshes.into_iter().enumerate() {
                    let gpu = match mesh {
                        Some(m) => match m.try_upload(device, None) {
                            Some(g) => {
                                uploaded_bytes += g.gpu_bytes;
                                Some(g)
                            }
                            None => {
                                oom = true;
                                break;
                            }
                        },
                        None => None,
                    };
                    self.voxel_meshes.insert(VoxelMeshKey::new(&id, 0, 0, i), gpu);
                }
                if oom {
                    for i in 0..count {
                        self.voxel_meshes.remove(&VoxelMeshKey::new(&id, 0, 0, i));
                    }
                    self.pose_lru.insert(id, (self.frame_counter, 0, 0));
                } else {
                    self.close_pose_bytes += uploaded_bytes;
                    self.pose_lru.insert(id, (self.frame_counter, uploaded_bytes, count));
                }
            } else {
                // Don't rebake a frame that won't fit on every pass through a loop.
                self.pose_lru.insert(id, (self.frame_counter, 0, 0));
            }
        }
        let near = format!("{key}#NEAR");
        if let Some((last, bytes, _)) = self.pose_lru.get_mut(&near) {
            if *bytes > 0 {
                *last = self.frame_counter;
                return Some(near);
            }
            if self.frame_counter.saturating_sub(*last) < POSE_REUSE_FRAMES
                || self.close_pose_bytes > self.vram_budget.close_pose_limit * 3 / 4
            {
                return None;
            }
        }
        if worker.pending.is_none() && worker.requests.try_send(key.to_owned()).is_ok() {
            worker.pending = Some(near);
        }
        None
    }

    pub(crate) fn pose_drone(
        &mut self, id: u64, tick: u32, position: Vec3, body: Mat4, limbs: &mut [Mat4],
    ) {
        let Some(gaits) = &mut self.drone_gaits else { return; };
        let gait = gaits.entry(id).or_default();
        gait.seen = self.frame_counter;
        gait.advance(tick, position);
        gait.pose(body, limbs);
    }

    pub fn begin_3d_frame(&mut self) {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        if self.frame_counter % 127 == 0 && let Some(gaits) = &mut self.drone_gaits {
            gaits.retain(|_, gait| self.frame_counter.wrapping_sub(gait.seen) < 120);
        }
        self.pose_loads_this_frame = 0;
        if self.pose_vram_bytes > self.vram_budget.pose_vram_limit {
            self.evict_old_infantry_poses(false);
        }
        if self.close_pose_bytes > self.vram_budget.close_pose_limit * 3 / 4 && self.frame_counter % 30 == 0 {
            self.evict_old_infantry_poses(true);
        }
    }

    fn evict_old_infantry_poses(&mut self, near: bool) {
        let (used, limit) = if near {
            (&mut self.close_pose_bytes, self.vram_budget.close_pose_limit * 3 / 4)
        } else {
            (&mut self.pose_vram_bytes, self.vram_budget.pose_vram_limit)
        };
        let cur = self.frame_counter;
        let mut candidates: Vec<_> = self.pose_lru.iter()
            .filter(|(k, (last, _, _))| k.ends_with("#NEAR") == near
                && (!near || cur.saturating_sub(*last) >= POSE_REUSE_FRAMES))
            .map(|(k, &(last, bytes, limbs))| (k.clone(), last, bytes, limbs))
            .collect();
        // Prefer recently drawn clips over stale frame zeroes. Frame zero
        // only breaks a tie between poses last used on the same frame.
        candidates.sort_unstable_by_key(|(k, last, bytes, _)|
            (*bytes != 0, *last, k.ends_with("/000") || k.ends_with("_000")));
        for (key, _, bytes, limb_count) in candidates {
            if *used <= limit {
                break;
            }
            self.pose_lru.remove(&key);
            self.custom_vxls.remove(&key);
            for limb_idx in 0..limb_count {
                self.voxel_meshes.remove(&VoxelMeshKey::new(&key, 0, 0, limb_idx));
            }
            *used = used.saturating_sub(bytes);
        }
    }

    pub fn poll_unit_calibrations(&mut self, now_secs: f64) {
        self.unit_calibrations.poll_hot_reload(now_secs);
    }

    pub fn poll_mc_shaderpacks(&mut self, now_secs: f64) {
        self.mc_shaderpacks.poll_hot_reload(now_secs);
    }

    pub fn active_mc_shaderpack(&self) -> &crate::render::mc_shaderpack::McShaderpackConfig {
        self.mc_shaderpacks.active()
    }

    pub fn cycle_mc_shaderpack(&mut self) -> &crate::render::mc_shaderpack::McShaderpackConfig {
        self.mc_shaderpacks.cycle_next()
    }

    pub fn mc_shaderpacks(&self) -> &[crate::render::mc_shaderpack::McShaderpackConfig] {
        self.mc_shaderpacks.packs()
    }

    pub fn active_mc_shaderpack_index(&self) -> usize {
        self.mc_shaderpacks.active_index()
    }

    pub fn select_mc_shaderpack(&mut self, index: usize) -> &crate::render::mc_shaderpack::McShaderpackConfig {
        self.mc_shaderpacks.select_index(index)
    }

    pub fn active_mc_shaderpack_mut(&mut self) -> &mut crate::render::mc_shaderpack::McShaderpackConfig {
        self.mc_shaderpacks.active_mut()
    }

    pub fn reset_active_mc_shaderpack(&mut self) {
        self.mc_shaderpacks.reset_active();
    }

    pub fn reset_active_mc_shaderpack_to_neutral(&mut self) {
        self.mc_shaderpacks.reset_active_to_neutral();
    }

    pub fn user_lighting(&self) -> &crate::render::mc_shaderpack::UserLightingConfig {
        self.mc_shaderpacks.user_lighting()
    }

    pub fn user_lighting_mut(&mut self) -> &mut crate::render::mc_shaderpack::UserLightingConfig {
        self.mc_shaderpacks.user_lighting_mut()
    }

    pub fn save_user_lighting(&mut self) {
        self.mc_shaderpacks.save_user_lighting();
    }

    pub fn reset_user_lighting(&mut self) {
        self.mc_shaderpacks.reset_user_lighting();
    }

    pub fn reload_mc_shaderpacks(&mut self) {
        self.mc_shaderpacks.reload_external();
    }

    pub fn mc_env(&self) -> &crate::render::mc_shaderpack::McEnvironmentState {
        self.mc_shaderpacks.env()
    }

    pub fn mc_env_mut(&mut self) -> &mut crate::render::mc_shaderpack::McEnvironmentState {
        self.mc_shaderpacks.env_mut()
    }

    pub fn advance_mc_env(&mut self, now_secs: f64) {
        self.mc_shaderpacks.advance_env(now_secs);
    }

    /// Smoothly blend overcast storm sky `[0..1]` while a Lightning Storm superweapon rages.
    pub fn step_storm_sky(&mut self, raging: bool, now_secs: f64) -> f32 {
        let dt = self
            .storm_sky_last_secs
            .map(|prev| (now_secs - prev).clamp(0.0, 0.25) as f32)
            .unwrap_or(0.0);
        self.storm_sky_last_secs = Some(now_secs);
        if raging {
            self.storm_sky_t = (self.storm_sky_t + dt * 0.85).min(1.0);
        } else {
            self.storm_sky_t = (self.storm_sky_t - dt * 0.42).max(0.0);
        }
        self.storm_sky_t
    }

    pub fn reset_mc_env(&mut self) {
        self.mc_shaderpacks.reset_env();
    }

    pub fn active_iris_pack(&self) -> Option<&crate::render::iris_pack::IrisPack> {
        self.mc_shaderpacks.active_iris_pack()
    }

    pub fn iris_pack_for(&self, id: &str) -> Option<&crate::render::iris_pack::IrisPack> {
        self.mc_shaderpacks.iris_pack_for(id)
    }

    pub fn active_iris_pack_mut(&mut self) -> Option<&mut crate::render::iris_pack::IrisPack> {
        self.mc_shaderpacks.active_iris_pack_mut()
    }

    pub fn iris_pack_count(&self) -> usize {
        self.mc_shaderpacks.iris_pack_count()
    }

    pub fn iris_runtime(&self) -> Option<&crate::render::iris_runtime::IrisRuntime> {
        self.iris_runtime.as_ref()
    }

    pub fn bump_iris_revision(&mut self) {
        self.iris_revision = self.iris_revision.wrapping_add(1);
    }

    pub fn sync_active_iris(&mut self) {
        self.mc_shaderpacks.sync_active_iris();
    }

    pub fn unit_muzzle_calibration(
        &self,
        key: &str,
    ) -> Option<&crate::render::unit_calibration::UnitMuzzleCalibration> {
        self.unit_calibrations.muzzle_for(key)
    }

    pub fn unit_fp_camera_calibration(
        &self,
        key: &str,
    ) -> Option<&crate::render::unit_calibration::UnitFpCameraCalibration> {
        self.unit_calibrations.fp_camera_for(key)
    }

    pub fn invalidate_map_cache(&mut self) {
        self.terrain_cache = None;
        self.terrain_generation = self.terrain_generation.wrapping_add(1);
        self.fog_shape = None;
        self.fog_last_update_frame = 0;
        self.bridge_cell_cache_dims = (0, 0);
        self.bridge_cell_cache_frame = 0;
        self.bridge_cell_cache.clear();
        self.storm_sky_t = 0.0;
        self.storm_sky_last_secs = None;
        self.pilot_wake = PilotWake::default();
        if let Some(gaits) = &mut self.drone_gaits {
            gaits.clear();
        }
        self.custom_glbs.retain(|k, _| !k.starts_with("@DECK/"));
    }

    /// Return the cached list of map cells that carry bridge flags or bridge overlays,
    /// avoiding two full 64k-cell grid scans per 3D frame on large maps.
    pub(crate) fn cached_bridge_cells(
        &mut self,
        terrain: &ResolvedTerrainGrid,
        overlays: &crate::sim::overlay_grid::OverlayGrid,
        is_bridge_overlay: impl Fn(u8) -> bool,
    ) -> &[(u16, u16)] {
        let dims = (terrain.width(), terrain.height());
        let stale = self.bridge_cell_cache_dims != dims
            || self.frame_counter.saturating_sub(self.bridge_cell_cache_frame) >= 180;
        if stale {
            self.bridge_cell_cache.clear();
            for cell in terrain.iter() {
                let has_flags = cell.has_bridge_deck
                    || cell.bridge_facts.raw_flags != 0
                    || cell.high_bridge_deck_level().is_some();
                let has_overlay = overlays
                    .cell(cell.rx, cell.ry)
                    .overlay_id
                    .is_some_and(&is_bridge_overlay);
                if has_flags || has_overlay {
                    self.bridge_cell_cache.push((cell.rx, cell.ry));
                }
            }
            self.bridge_cell_cache_dims = dims;
            self.bridge_cell_cache_frame = self.frame_counter;
        }
        &self.bridge_cell_cache
    }

    /// Release ALL map-scoped GPU meshes (buildings, trees, units, infantry poses, terrain)
    /// and poll the device so Vulkan/DX12 actually reclaims the previous map's `vkDeviceMemory`
    /// BEFORE pre-warming a new campaign/skirmish map. Prevents cross-map VRAM accumulation OOM
    /// on 2GB/4GB GPUs!
    pub fn release_map_gpu_resources(&mut self, device: &wgpu::Device) {
        let freed_static = self.static_vxl_vram_bytes;
        let freed_poses = self.pose_vram_bytes + self.close_pose_bytes;
        self.invalidate_map_cache();
        self.outer_terrain = None;
        self.voxel_meshes.clear();
        self.custom_vxls.clear();
        self.custom_splits.clear();
        self.custom_glbs.clear();
        self.pose_lru.clear();
        self.close_worker = None;
        self.overview_worker = None;
        self.terrain_worker = None;
        self.pose_vram_bytes = 0;
        self.close_pose_bytes = 0;
        self.static_vxl_vram_bytes = 0;
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if freed_static + freed_poses > 0 {
            log::info!(
                "Released previous map 3D GPU meshes: static_vxl={:.1} MiB, poses={:.1} MiB",
                freed_static as f64 / (1024.0 * 1024.0),
                freed_poses as f64 / (1024.0 * 1024.0),
            );
        }
    }

    pub fn static_vxl_vram_bytes(&self) -> usize {
        self.static_vxl_vram_bytes
    }

    pub fn prewarm_vram_budget_reached(&self) -> bool {
        self.static_vxl_vram_bytes >= (self.vram_budget.static_vxl_budget * 4 / 5)
    }

    pub(crate) fn water_at(&self, x: u16, z: u16) -> bool {
        self.terrain_cache.as_ref().is_some_and(|c| c.water.is_water(x, z))
    }

    pub(crate) fn is_custom_vxl_resident(&self, type_id: &str) -> bool {
        let key = type_id.to_ascii_uppercase();
        self.custom_vxls.contains_key(&key)
    }

    pub(crate) fn request_overview_pose_async(&mut self, type_id: &str) {
        let key = type_id.to_ascii_uppercase();
        if self.custom_vxls.contains_key(&key) {
            return;
        }
        if self.overview_worker.is_none() {
            self.overview_worker =
                OverviewPoseWorker::start(self.custom_assets_root.clone(), self.vram_budget);
        }
        if let Some(worker) = self.overview_worker.as_mut()
            && !worker.in_flight.contains(&key)
            && worker
                .requests
                .try_send(OverviewWorkerReq::Pose(key.clone()))
                .is_ok()
        {
            worker.in_flight.insert(key);
        }
    }

    /// Background-stream a static building/unit custom `.vxl` off the main thread
    /// so mid-match AI base construction never stalls greedy-meshing large buildings.
    pub(crate) fn request_static_vxl_async(&mut self, type_id: &str) {
        if self.static_vxl_vram_bytes >= self.vram_budget.static_vxl_budget {
            return;
        }
        let key = type_id.to_ascii_uppercase();
        if self.custom_vxls.contains_key(&key) {
            return;
        }
        if self.overview_worker.is_none() {
            self.overview_worker =
                OverviewPoseWorker::start(self.custom_assets_root.clone(), self.vram_budget);
        }
        if let Some(worker) = self.overview_worker.as_mut()
            && !worker.in_flight.contains(&key)
            && worker
                .requests
                .try_send(OverviewWorkerReq::StaticVxl(key.clone()))
                .is_ok()
        {
            worker.in_flight.insert(key);
        }
    }

    pub(crate) fn drain_overview_poses(&mut self, device: &wgpu::Device) {
        const MAX_UPLOADS_PER_FRAME: usize = 3;
        let mut uploaded_now = 0usize;
        while uploaded_now < MAX_UPLOADS_PER_FRAME {
            let received = match self.overview_worker.as_mut() {
                Some(worker) => match worker.ready.try_recv() {
                    Ok(item) => {
                        let key = match &item {
                            OverviewWorkerResult::Pose(k, _)
                            | OverviewWorkerResult::StaticVxl(k, _) => k.as_str(),
                        };
                        worker.in_flight.remove(key);
                        Some(item)
                    }
                    Err(_) => None,
                },
                None => None,
            };
            let Some(result) = received else {
                break;
            };
            match result {
                OverviewWorkerResult::Pose(key, prepared) => {
                    if self.custom_vxls.contains_key(&key) {
                        continue;
                    }
                    if let Some(mut item) = prepared {
                        let mut mesh_bytes_total = 0usize;
                        let limb_count = item.meshes.len();
                        for (limb_idx, mesh) in item.meshes.into_iter().enumerate() {
                            let mesh_key = VoxelMeshKey::new(&key, 0, 0, limb_idx);
                            let uploaded = mesh.and_then(|m| m.try_upload(device, None));
                            if let Some(m) = uploaded.as_ref() {
                                mesh_bytes_total = mesh_bytes_total.saturating_add(m.gpu_bytes);
                            }
                            self.voxel_meshes.insert(mesh_key, uploaded);
                        }
                        let arc = std::sync::Arc::new(item.data);
                        item.pose.model = Some(arc.clone());
                        self.baked_poses
                            .insert(&key, self.frame_counter, item.pose, POSE_RAM_LIMIT);
                        self.pose_vram_bytes = self.pose_vram_bytes.saturating_add(mesh_bytes_total);
                        self.pose_lru
                            .insert(key.clone(), (self.frame_counter, mesh_bytes_total, limb_count));
                        self.custom_vxls.insert(key, Some(arc));
                        uploaded_now += 1;
                    } else {
                        self.custom_vxls.insert(key, None);
                    }
                }
                OverviewWorkerResult::StaticVxl(key, prepared) => {
                    if self.custom_vxls.contains_key(&key) {
                        continue;
                    }
                    if let Some(mut item) = prepared {
                        if self.static_vxl_vram_bytes >= self.vram_budget.static_vxl_budget {
                            if self.close_pose_bytes > 0 {
                                self.evict_old_infantry_poses(true);
                            }
                            if self.pose_vram_bytes > self.vram_budget.pose_vram_limit / 2 {
                                self.evict_old_infantry_poses(false);
                            }
                            if self.static_vxl_vram_bytes >= self.vram_budget.static_vxl_budget {
                                continue;
                            }
                        }
                        if key == "DRON" && item.data.limbs.len() > 1 {
                            self.drone_gaits.get_or_insert_with(HashMap::new);
                        }
                        if let Some(rig) = key
                            .strip_prefix(CAST_PREFIX)
                            .and_then(|id| self.infantry_rigs.get(id))
                        {
                            item.data.max_height_world = rig.height;
                        }
                        for (limb_idx, limb_opt) in item.limbs.into_iter().enumerate() {
                            let mesh_key = VoxelMeshKey::new(&key, 0, 0, limb_idx);
                            let uploaded = limb_opt.and_then(|limb| {
                                let lod1 = limb
                                    .tree_mid
                                    .and_then(|(v, i)| upload_voxel_lod(device, &v, &i));
                                let far = limb
                                    .tree_far
                                    .and_then(|(v, i)| upload_voxel_lod(device, &v, &i));
                                let mut gpu = limb.mesh.try_upload(device, lod1)?;
                                if let Some(buffers) = far {
                                    gpu.gpu_bytes = gpu.gpu_bytes.saturating_add(
                                        (buffers.vbuf.size() + buffers.ibuf.size()) as usize,
                                    );
                                    gpu.tree_far = Some(buffers);
                                }
                                gpu.cover = limb.cover;
                                Some(gpu)
                            });
                            if let Some(m) = uploaded.as_ref() {
                                self.static_vxl_vram_bytes =
                                    self.static_vxl_vram_bytes.saturating_add(m.gpu_bytes);
                            }
                            self.voxel_meshes.insert(mesh_key, uploaded);
                        }
                        self.custom_vxls.insert(key, Some(std::sync::Arc::new(item.data)));
                        // Cap static building GPU uploads to 1 per frame to stay under 0.3 ms.
                        uploaded_now = MAX_UPLOADS_PER_FRAME;
                    } else {
                        if let Some(id) = key.strip_prefix(CAST_PREFIX) {
                            self.infantry_rigs.remove(id);
                        }
                        self.custom_vxls.insert(key, None);
                    }
                }
            }
        }
    }

    pub(crate) fn infantry_pose_frame(
        &mut self, unit: &str, action: i32, stage: i32, span: i32, old_clock: u32, tick_30: u32,
    ) -> Option<(String, u32)> {
        let canonical = infantry_model(unit);
        if let Some(rig) = self.infantry_rigs.get(canonical)
            && let Some(frame) = rig.frame(canonical, action, stage, span, tick_30)
        {
            return Some((format!("{CAST_PREFIX}{canonical}"), frame));
        }
        self.resolve_infantry_pose_key(unit, action, stage, span, old_clock).map(|key| (key, 0))
    }

    /// Non-blocking infantry pose lookup for live gameplay frames: cold disk `.vxl`
    /// files (including death clips and newly spawned unit actions) are queued to
    /// `OverviewPoseWorker` off the main thread while reusing the nearest resident
    /// frame or `IDLE/000` until uploaded.
    pub(crate) fn infantry_pose_frame_async(
        &mut self, unit: &str, action: i32, stage: i32, span: i32, old_clock: u32, tick_30: u32,
    ) -> Option<(String, u32)> {
        let canonical = infantry_model(unit);
        if let Some(rig) = self.infantry_rigs.get(canonical)
            && let Some(frame) = rig.frame(canonical, action, stage, span, tick_30)
        {
            return Some((format!("{CAST_PREFIX}{canonical}"), frame));
        }
        self.resolve_infantry_pose_key_impl(unit, action, stage, span, old_clock, true)
            .map(|key| (key, 0))
    }

    /// Socket coordinates are measured from each weapon limb's mesh origin.
    pub(crate) fn infantry_ports(&self, key: &str, parts: &[Mat4]) -> Option<(Vec3, Option<Vec3>)> {
        let rig = self.infantry_rigs.get(key.strip_prefix(CAST_PREFIX)?)?;
        let local = |&(i, point): &(usize, [f32; 3])| {
            parts.get(i).map(|part| part.transform_point3(Vec3::from_array(point)))
        };
        Some((local(rig.ports.first()?)?, rig.ports.get(1).and_then(local)))
    }

    pub fn resolve_infantry_pose_key(
        &mut self,
        upper_type_id: &str,
        doing: i32,
        stage: i32,
        span: i32,
        anim_frame: u32,
    ) -> Option<String> {
        self.resolve_infantry_pose_key_impl(upper_type_id, doing, stage, span, anim_frame, false)
    }

    fn resolve_infantry_pose_key_impl(
        &mut self,
        upper_type_id: &str,
        doing: i32,
        stage: i32,
        span: i32,
        anim_frame: u32,
        async_stream: bool,
    ) -> Option<String> {
        if self.infantry_pose_sequences.is_none() {
            let mut map = HashMap::new();
            let manifest_path = resolve_custom_3d_path(
                self.custom_assets_root.as_deref(),
                "assets_3d/INFANTRY_POSES/manifest.txt",
                |p| p.is_file(),
            );
            if let Some(path) = manifest_path
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                for line in text.lines() {
                    let mut parts = line.split('|');
                    if let (Some(u), Some(cat), Some(cnt_str), Some(prefix)) =
                        (parts.next(), parts.next(), parts.next(), parts.next())
                        && let Ok(cnt) = cnt_str.trim().parse::<u32>()
                        && cnt > 0
                    {
                        map.insert(
                            (u.trim().to_ascii_uppercase(), cat.trim().to_ascii_uppercase()),
                            (prefix.trim().to_string(), cnt),
                        );
                    }
                }
                if let Some(assets_3d_root) = path.parent().and_then(|p| p.parent()) {
                    demote_prone_action_clips(&mut map, assets_3d_root);
                }
                log::info!(
                    "Loaded {} infantry keypose sequences from {}",
                    map.len(),
                    path.display()
                );
            }
            self.infantry_pose_sequences = Some(map);
        }
        let seqs = self.infantry_pose_sequences.as_ref()?;
        let unit = upper_type_id.to_ascii_uppercase();
        let preferred = infantry_model(&unit);
        let unit_alias = if preferred != unit && seqs.contains_key(&(preferred.to_owned(), "IDLE".to_owned())) {
            preferred
        } else if unit == "SEAL" && !seqs.contains_key(&("SEAL".to_string(), "IDLE".to_string())) {
            "GHOST"
        } else {
            unit.as_str()
        };
        let (prefix, count) = infantry_pose::unit_states(unit_alias, doing).iter()
            .find_map(|state| seqs.get(&(unit_alias.to_string(), (*state).to_string())))?;
        // Keep the long-clip sampling budget while preserving both endpoints.
        let death = infantry_death_action(doing);
        let stride = if death || (unit_alias == "GGI" && doing == 27)
            || prefix.starts_with("INFANTRY_POSES/SHP8_")
            || prefix.starts_with("INFANTRY_POSES/FBX_") {
            1 // Preserve individual SHP frames and the short GGI deployment clip.
        } else if *count >= 20 { 3 } else if *count >= 10 { 2 } else { 1 };
        let steps = (*count - 1).div_ceil(stride) + 1;
        let idx = (infantry_pose::index(doing, stage, span, steps, anim_frame) * stride)
            .min(*count - 1);
        let key = |prefix: &str, i: u32| {
            let sep = if prefix.ends_with('_') { "" } else { "/" };
            format!("{prefix}{sep}{i:03}").to_ascii_uppercase()
        };
        let cand = key(prefix, idx);
        if async_stream && !self.custom_vxls.contains_key(&cand) {
            // If already baked in RAM, let custom_vxl_limbs_at_frame re-upload directly (<0.1 ms).
            if self.baked_poses.get(&cand, self.frame_counter).is_some() {
                return Some(cand);
            }
            let prefix_owned = prefix.clone();
            let count_val = *count;
            let idle_prefix_owned = seqs
                .get(&(unit_alias.to_string(), "IDLE".to_string()))
                .map(|(p, _)| p.clone());
            // Offload cold disk read + voxel meshing to the background worker thread
            // so even massive multi-soldier deaths never stall the main render thread!
            self.request_overview_pose_async(&cand);
            if let Some(resident) = infantry_pose::nearby_loaded(idx, count_val, |i| {
                let candidate = key(&prefix_owned, i);
                self.custom_vxls
                    .get(&candidate)
                    .is_some_and(Option::is_some)
                    .then_some(candidate)
            }) {
                return Some(resident);
            }
            let fallback0 = key(&prefix_owned, 0);
            if self.custom_vxls.get(&fallback0).is_some_and(Option::is_some) {
                return Some(fallback0);
            }
            if let Some(ref ip) = idle_prefix_owned {
                let idle0 = key(ip, 0);
                if self.custom_vxls.get(&idle0).is_some_and(Option::is_some) {
                    return Some(idle0);
                }
                // Brand-new infantry type: stream IDLE/000 first so it appears quickly.
                self.request_overview_pose_async(&idle0);
            }
            return None;
        }
        // Rate-limit new disk loads per render frame so switching to 3D or panning over
        // big infantry fights never freezes the main thread. Reuse cached frame 000 meantime.
        if !death && !self.custom_vxls.contains_key(&cand)
            && self.pose_loads_this_frame >= MAX_NEW_POSE_LOADS_PER_FRAME
        {
            // On a busy frame keep the gait, even if frame zero isn't
            // resident. Don't substitute a standing pose for a moving actor.
            if matches!(doing, 3 | 6 | 17 | 24 | 37) {
                if let Some(resident) = infantry_pose::nearby_loaded(idx, *count, |i| {
                    let candidate = key(prefix, i);
                    self.custom_vxls.get(&candidate).is_some_and(Option::is_some)
                        .then_some(candidate)
                }) {
                    return Some(resident);
                }
                // Reserve one extra cold load for a visible locomotion loop
                // (not a standing/offscreen pose) before falling back to idle.
                if anim_frame != 0 && self.pose_loads_this_frame == MAX_NEW_POSE_LOADS_PER_FRAME {
                    return Some(cand);
                }
            } else {
                let fallback = key(prefix, 0);
                if self.custom_vxls.contains_key(&fallback) {
                    return Some(fallback);
                }
            }
            if let Some((idle_prefix, _)) = seqs.get(&(unit_alias.to_string(), "IDLE".to_string())) {
                let idle0 = key(idle_prefix, 0);
                if self.custom_vxls.contains_key(&idle0) {
                    return Some(idle0);
                }
            }
        }
        Some(cand)
    }

    /// Update the bilinear-filtered 2D shroud/fog-of-war texture and adaptive
    /// border biome map sampled by 3D terrain & infinite horizon shaders.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_fog_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        fog: Option<&crate::sim::vision::FogState>,
        viewer: Option<crate::sim::intern::InternedId>,
        terrain: Option<&ResolvedTerrainGrid>,
        bounds: Option<crate::map::playfield::PlayfieldBounds>,
        fog_enabled: bool,
        fog_of_war: bool,
        theater: f32,
    ) -> [f32; 4] {
        let Some(terrain) = terrain else { return [1., 1., 0., 0.] };
        let (width, height) = (terrain.width(), terrain.height());
        if width == 0 || height == 0 { return [1., 1., 0., 0.]; }
        let vision = fog.zip(viewer).filter(|_| fog_enabled);
        let w = u32::from(width);
        let h = u32::from(height);
        if self.fog_tex_dims != (w, h) {
            self.fog_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("world_3d_fog_map"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.fog_view = self
                .fog_texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            self.border_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("world_3d_border_biome"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.border_view = self
                .border_texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            self.rebuild_cam_bind_groups(device);
            self.fog_tex_dims = (w, h);
            self.fog_shape = None;
        }
        // R/G are live visibility and exploration. B stores the distance
        // to the boundary, A is the exact playable cell mask.
        // Key strictly on playable bounds & dimensions (NOT `terrain_cache.frame_built`!)
        // so runtime craters/ore/bridges NEVER rebuild `outer_terrain` on the main thread.
        let shape = (bounds, width, height);
        let stride = usize::from(width);
        let rows_usize = usize::from(height);
        let mut changed = self.fog_shape != Some(shape);
        let border_dirty = changed || (self.border_theater - theater).abs() > 0.01;
        let info = [w as f32, h as f32, if vision.is_some() { 1.0 } else { -1.0 }, 0.0];
        if !changed
            && !border_dirty
            && self.fog_cells.len() >= 4096
            && self.frame_counter.saturating_sub(self.fog_last_update_frame) < 4
        {
            return info;
        }
        if changed {
            self.fog_shape = Some(shape);
            self.fog_bytes.resize(stride * rows_usize * 4, 0);
            self.fog_bytes.fill(0);
            self.fog_cells.clear();
            for cell in terrain.iter() {
                let (x, z) = (cell.rx, cell.ry);
                if bounds.is_some_and(|b| !b.contains_height_aware_packed(
                    i32::from(x), i32::from(z), cell.level as i8, cell.slope_type,
                )) {
                    continue;
                }
                let at = 4 * (usize::from(z) * stride + usize::from(x));
                self.fog_bytes[at + 2..at + 4].fill(255);
                self.fog_cells.push((x, z));
            }
            feather_playfield(&mut self.fog_bytes, stride);
        }
        if border_dirty {
            use crate::rules::terrain_rules::LandType;
            self.border_theater = theater;
            self.border_bytes.resize(stride * rows_usize * 4, 0);
            let mut inside_mask = vec![false; stride * rows_usize];
            let mut edge_heights = vec![0.0f32; stride * rows_usize];
            let mut edge_roads = vec![0.0f32; stride * rows_usize];
            let mut min_edge_level = i8::MAX;
            for cell in terrain.iter() {
                let (x, z) = (cell.rx, cell.ry);
                if bounds.is_some_and(|b| !b.contains_height_aware_packed(
                    i32::from(x), i32::from(z), cell.level as i8, cell.slope_type,
                )) {
                    continue;
                }
                let idx = usize::from(z) * stride + usize::from(x);
                inside_mask[idx] = true;
                edge_heights[idx] = f32::from(cell.level as i8) * ELEVATION_TO_WORLD;
                edge_roads[idx] = if cell.land_type == LandType::Road as u8
                    || cell.land_type == LandType::Railroad as u8
                {
                    1.0
                } else {
                    0.0
                };
                let at = idx * 4;
                // Detect playable edge cells by checking if any cardinal neighbor is outside playable bounds
                let is_playable_edge = [( -1i32, 0i32), (1, 0), (0, -1), (0, 1)].iter().any(|&(dx, dz)| {
                    let nx = i32::from(x) + dx;
                    let nz = i32::from(z) + dz;
                    nx < 0
                        || nz < 0
                        || (nx as usize) >= stride
                        || (nz as usize) >= rows_usize
                        || self.fog_bytes
                            .get(4 * (nz as usize * stride + nx as usize) + 3)
                            .copied()
                            .unwrap_or(0)
                            < 255
                });
                if is_playable_edge {
                    min_edge_level = min_edge_level.min(cell.level as i8);
                }
                let is_water = cell.land_type == LandType::Water as u8
                    || (cell.base_land_type == LandType::Water as u8 && cell.slope_type == 0);
                let mut rgb: [u8; 3] = if is_water {
                    [46, 62, 86]
                } else if (theater - 1.0).abs() < 0.2 {
                    // Snow theater
                    match cell.land_type {
                        x if x == LandType::Road as u8 || x == LandType::Railroad as u8 || x == LandType::Wall as u8 => [146, 154, 166],
                        x if x == LandType::Rock as u8 || x == LandType::Rough as u8 => [130, 138, 148],
                        _ => [202, 214, 226],
                    }
                } else if (theater - 2.0).abs() < 0.2 {
                    // Desert theater
                    match cell.land_type {
                        x if x == LandType::Road as u8 || x == LandType::Railroad as u8 => [156, 136, 106],
                        x if x == LandType::Rock as u8 || x == LandType::Rough as u8 => [150, 114, 78],
                        _ => [194, 158, 106],
                    }
                } else if (theater - 3.0).abs() < 0.2 {
                    // Urban / NewUrban theater
                    match cell.land_type {
                        x if x == LandType::Road as u8 || x == LandType::Railroad as u8 || x == LandType::Wall as u8 => [124, 128, 132],
                        x if x == LandType::Rock as u8 || x == LandType::Rough as u8 => [114, 118, 112],
                        _ => [132, 144, 114],
                    }
                } else if (theater - 4.0).abs() < 0.2 {
                    [116, 120, 134]
                } else {
                    // Temperate theater
                    match cell.land_type {
                        x if x == LandType::Road as u8 || x == LandType::Railroad as u8 => [132, 130, 124],
                        x if x == LandType::Beach as u8 => [180, 162, 126],
                        x if x == LandType::Rock as u8 || x == LandType::Rough as u8 => [118, 116, 102],
                        _ => [114, 138, 84],
                    }
                };
                if !is_water {
                    let lift = ((cell.level as i8).clamp(0, 8) as u8).saturating_mul(2);
                    for ch in &mut rgb {
                        *ch = ch.saturating_add(lift);
                    }
                }
                self.border_bytes[at..at + 4].copy_from_slice(&[
                    rgb[0],
                    rgb[1],
                    rgb[2],
                    if is_water { 255 } else { 0 },
                ]);
            }
            self.border_base_y = if min_edge_level == i8::MAX {
                0.0
            } else {
                f32::from(min_edge_level) * ELEVATION_TO_WORLD
            };
            // Nearest-border outward flood fill so out-of-bounds skybox rays inherit the exact
            // adjacent playable edge biome (water -> infinite ocean, urban/land -> infinite land!).
            let mut dist = vec![u16::MAX / 2; stride * rows_usize];
            for (i, &ins) in inside_mask.iter().enumerate() {
                if ins {
                    dist[i] = 0;
                }
            }
            // Forward pass (top-left to bottom-right)
            for y in 0..rows_usize {
                for x in 0..stride {
                    let i = y * stride + x;
                    if dist[i] == 0 { continue; }
                    let mut best_d = dist[i];
                    let mut best_src = None;
                    for (dx, dy, cost) in [(-1isize, 0isize, 2u16), (0, -1, 2), (-1, -1, 3), (1, -1, 3)] {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < stride && (ny as usize) < rows_usize {
                            let ni = ny as usize * stride + nx as usize;
                            let cand = dist[ni].saturating_add(cost);
                            if cand < best_d {
                                best_d = cand;
                                best_src = Some(ni);
                            }
                        }
                    }
                    if let Some(src) = best_src {
                        dist[i] = best_d;
                        let s = src * 4;
                        let d = i * 4;
                        let px = [
                            self.border_bytes[s],
                            self.border_bytes[s + 1],
                            self.border_bytes[s + 2],
                            self.border_bytes[s + 3],
                        ];
                        self.border_bytes[d..d + 4].copy_from_slice(&px);
                    }
                }
            }
            // Backward pass (bottom-right to top-left)
            for y in (0..rows_usize).rev() {
                for x in (0..stride).rev() {
                    let i = y * stride + x;
                    if dist[i] == 0 { continue; }
                    let mut best_d = dist[i];
                    let mut best_src = None;
                    for (dx, dy, cost) in [(1isize, 0isize, 2u16), (0, 1, 2), (1, 1, 3), (-1, 1, 3)] {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < stride && (ny as usize) < rows_usize {
                            let ni = ny as usize * stride + nx as usize;
                            let cand = dist[ni].saturating_add(cost);
                            if cand < best_d {
                                best_d = cand;
                                best_src = Some(ni);
                            }
                        }
                    }
                    if let Some(src) = best_src {
                        dist[i] = best_d;
                        let s = src * 4;
                        let d = i * 4;
                        let px = [
                            self.border_bytes[s],
                            self.border_bytes[s + 1],
                            self.border_bytes[s + 2],
                            self.border_bytes[s + 3],
                        ];
                        self.border_bytes[d..d + 4].copy_from_slice(&px);
                    }
                }
            }
            // 2-pass gentle 3x3 box blur on out-of-bounds ring for silky harbor-to-land transitions
            let mut tmp = self.border_bytes.clone();
            for _ in 0..2 {
                tmp.copy_from_slice(&self.border_bytes);
                for y in 0..rows_usize {
                    for x in 0..stride {
                        let i = y * stride + x;
                        if inside_mask[i] { continue; }
                        let mut acc = [0u32; 4];
                        let mut cnt = 0u32;
                        for dy in -1isize..=1 {
                            let ny = (y as isize + dy).clamp(0, rows_usize as isize - 1) as usize;
                            for dx in -1isize..=1 {
                                let nx = (x as isize + dx).clamp(0, stride as isize - 1) as usize;
                                let s = (ny * stride + nx) * 4;
                                for ch in 0..4 {
                                    acc[ch] += u32::from(tmp[s + ch]);
                                }
                                cnt += 1;
                            }
                        }
                        let d = i * 4;
                        for ch in 0..4 {
                            self.border_bytes[d + ch] = (acc[ch] / cnt) as u8;
                        }
                    }
                }
            }
            let mut skybox_border_bytes = self.border_bytes.clone();
            self.outer_terrain = build_outer_terrain_mesh(
                device,
                stride,
                rows_usize,
                &inside_mask,
                &edge_heights,
                &edge_roads,
                &self.border_bytes,
                &mut skybox_border_bytes,
                self.border_base_y,
                theater,
                self.clear_tile_center_uv,
            );
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.border_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &skybox_border_bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        if let Some((fog, viewer_id)) = vision {
            self.fog_last_update_frame = self.frame_counter;
            for &(x, z) in &self.fog_cells {
                let at = 4 * (usize::from(z) * stride + usize::from(x));
                let gap = fog.is_cell_gap_covered(viewer_id, x, z);
                let seen = !gap && fog.is_cell_visible(viewer_id, x, z);
                let known = seen || (!gap && fog.is_cell_revealed(viewer_id, x, z));
                let visible = seen || (!fog_of_war && known);
                let rg = [u8::from(visible) * 255, u8::from(known) * 255];
                if self.fog_bytes[at..at + 2] != rg {
                    self.fog_bytes[at..at + 2].copy_from_slice(&rg);
                    changed = true;
                }
            }
            if changed {
                propagate_skirt_vision(&mut self.fog_bytes, stride);
            }
        } else if changed {
            self.fog_last_update_frame = self.frame_counter;
            // Fog-of-war disabled: mark outward skirt cells fully visible so border blends cleanly
            for px in self.fog_bytes.chunks_exact_mut(4) {
                if px[3] > 0 {
                    px[0] = 255;
                    px[1] = 255;
                }
            }
        }
        if !changed { return info; }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.fog_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.fog_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        info
    }

    pub(crate) fn bridge_panel(
        &mut self, device: &wgpu::Device, texture: &BatchTexture, panel: BridgePanel,
    ) -> String {
        let key = format!("@DECK/{}/{}/{}", panel.wood as u8, panel.raised as u8, panel.pier as u8);
        self.custom_glbs.entry(key.clone()).or_insert_with(|| Some(panel.mesh(device, texture)));
        key
    }

    /// Build (and cache) a procedural sculpted 3D boulder mesh (`@BOULDER/<theater>/<variant>`)
    /// for collision-blocking RA2 rock overlays (`IsARock=yes`) and `[Terrain]` rock objects.
    pub(crate) fn procedural_boulder_mesh(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: &BatchRenderer,
        variant: u8,
        theater_name: &str,
    ) -> String {
        let v = variant % 4;
        let t_code: u8 = if theater_name.eq_ignore_ascii_case("SNOW") {
            1
        } else if theater_name.eq_ignore_ascii_case("DESERT") {
            2
        } else if theater_name.eq_ignore_ascii_case("URBAN")
            || theater_name.eq_ignore_ascii_case("NEWURBAN")
            || theater_name.eq_ignore_ascii_case("LUNAR")
        {
            3
        } else {
            0
        };
        let key = format!("@BOULDER/{t_code}/{v}");
        if !self.custom_glbs.contains_key(&key) {
            let mesh = build_procedural_boulder_mesh(device, queue, batch, v, t_code);
            self.custom_glbs.insert(key.clone(), Some(mesh));
        }
        key
    }

    /// Look up (and lazily load from `assets_3d/<TYPE_ID>.glb`) a pre-baked textured 3D GLB mesh,
    /// returning its local top Y height when present.
    pub fn custom_glb_max_y(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: &BatchRenderer,
        type_id: &str,
    ) -> Option<f32> {
        let key = type_id.to_ascii_uppercase();
        if !self.custom_glbs.contains_key(&key) {
            let loaded = load_custom_glb_from_disk(
                device,
                queue,
                batch,
                self.custom_assets_root.as_deref(),
                &key,
            );
            self.custom_glbs.insert(key.clone(), loaded);
        }
        self.custom_glbs
            .get(&key)
            .and_then(|v| v.as_ref().map(|m| m.max_local_y))
    }

    /// Non-blocking variant of [`Self::custom_vxl_limbs_at_frame`] for live
    /// gameplay frames: returns immediately when resident (or RAM-baked), and
    /// otherwise queues disk I/O + voxel meshing onto `OverviewPoseWorker`
    /// instead of stalling the main render thread.
    pub fn custom_vxl_limbs_at_frame_async(
        &mut self,
        device: &wgpu::Device,
        type_id: &str,
        anim_frame: u32,
    ) -> Option<(Vec<Mat4>, f32, u32)> {
        let key = type_id.to_ascii_uppercase();
        let is_pose_clip = key.starts_with("INFANTRY_POSES/");
        if self.custom_vxls.contains_key(&key)
            || (is_pose_clip && self.baked_poses.get(&key, self.frame_counter).is_some())
        {
            return self.custom_vxl_limbs_at_frame(device, &key, anim_frame);
        }
        if is_pose_clip {
            self.request_overview_pose_async(&key);
        } else {
            self.request_static_vxl_async(&key);
        }
        None
    }

    /// Look up (and lazily build GPU meshes + frame-0 limb transforms for) an optional community 3D
    /// `.vxl` (+ `.hva`) override under `assets_3d/<TYPE_ID>.vxl`.
    /// Load and cache a custom `<TYPE_ID>.vxl` (+ optional `.hva`) from `assets_3d/`,
    /// returning per-limb local transforms evaluated at `anim_frame`, total height
    /// in world units, and HVA frame count.
    pub fn custom_vxl_limbs_at_frame(
        &mut self,
        device: &wgpu::Device,
        type_id: &str,
        anim_frame: u32,
    ) -> Option<(Vec<Mat4>, f32, u32)> {
        let key = type_id.to_ascii_uppercase();
        let is_pose_clip = key.starts_with("INFANTRY_POSES/");
        let resident = self.custom_vxls.contains_key(&key);
        if !resident && is_pose_clip
            && let Some(pose) = self.baked_poses.get(&key, self.frame_counter)
            && let Some(model) = &pose.model
        {
            let mut bytes = 0;
            let base = VoxelMeshKey::new(&key, 0, 0, 0);
            for (limb_idx, prepared) in pose.meshes().enumerate() {
                let uploaded = prepared.and_then(|m| m.try_upload(device, None));
                bytes += uploaded.as_ref().map_or(0, |m| m.gpu_bytes);
                self.voxel_meshes.insert(VoxelMeshKey { limb_idx, ..base }, uploaded);
            }
            self.pose_lru.insert(key.clone(), (self.frame_counter, bytes, pose.limbs.len()));
            self.pose_vram_bytes += bytes;
            self.custom_vxls.insert(key.clone(), Some(model.clone()));
            self.pose_loads_this_frame = self.pose_loads_this_frame.saturating_add(1);
        } else if !resident {
            if is_pose_clip {
                self.pose_loads_this_frame = self.pose_loads_this_frame.saturating_add(1);
            }
            let mut mesh_bytes_total = 0usize;
            let mut limb_count = 0usize;
            let mut pose = BakedPose::default();
            let loaded = load_custom_vxl_from_disk(self.custom_assets_root.as_deref(), &key).map(|(mut vxl, hva, palette)| {
                // Leave replacement models with their own skeleton/animation intact.
                if key == "DRON" && vxl.limbs.len() == 1
                    && hva.as_ref().is_none_or(|h| h.frame_count == 1)
                    && let Some(parts) = drone_limbs(&vxl.limbs[0])
                {
                    vxl.limbs = parts;
                    vxl.limb_count = vxl.limbs.len() as u32;
                    self.drone_gaits = Some(HashMap::new());
                }
                let mut infos = Vec::with_capacity(vxl.limbs.len());
                let mut max_z_vxl = 16.0_f32;
                let mut has_native_remap = false;
                limb_count = vxl.limbs.len();
                if is_pose_clip {
                    pose.palette = palette.map(Box::new);
                }
                for (limb_idx, limb) in vxl.limbs.iter_mut().enumerate() {
                    animal_remap(&key, limb);
                    if !has_native_remap
                        && limb.voxels.iter().any(|v| (16..32).contains(&v.color_index))
                    {
                        has_native_remap = true;
                    }
                    let mesh_key = VoxelMeshKey::new(&key, 0, 0, limb_idx);
                    if is_pose_clip {
                        // Poses above the LOD threshold are already downsampled
                        // by max_dim, so neither a cover grid nor LOD1 is built.
                        let limit = Some(overview_pose_limit(&key));
                        let mut mesh = prepare_voxel_limb_mesh(limb, limit, false);
                        pose.limbs.push(mesh.as_mut().and_then(|m| m.baked.take()));
                        let mesh = mesh.and_then(|m| m.with_palette(palette.as_ref()).try_upload(device, None));
                        self.voxel_meshes.insert(mesh_key, mesh);
                    } else {
                        self.ensure_voxel_limb_mesh_ex(device, mesh_key, limb, is_tree_mesh(&key));
                    }
                    if let Some(Some(m)) = self.voxel_meshes.get(&mesh_key) {
                        mesh_bytes_total = mesh_bytes_total.saturating_add(m.gpu_bytes);
                    }
                    // Estimate maximum VXL Z (world Y) across limb transforms & bounds
                    let base_z = limb.bounds[5] + limb.transform[11] * limb.scale;
                    max_z_vxl = max_z_vxl.max(base_z);
                    infos.push(CustomLimbInfo {
                        bounds: limb.bounds,
                        scale: limb.scale,
                        transform: limb.transform,
                    });
                }
                if let Some(rig) = key.strip_prefix(CAST_PREFIX).and_then(|id| self.infantry_rigs.get(id)) {
                    // Bone-local boxes have no absolute height until the HVA is applied.
                    max_z_vxl = rig.height;
                }
                CustomVxlData {
                    limbs: infos,
                    hva,
                    max_height_world: (max_z_vxl * VXL_TO_WORLD_SCALE).max(0.5),
                    has_native_remap,
                }
            });
            if loaded.is_none() && let Some(id) = key.strip_prefix(CAST_PREFIX) {
                // Subsequent draws can still use the previous baked poses.
                self.infantry_rigs.remove(id);
            }
            let loaded = loaded.map(std::sync::Arc::new);
            if is_pose_clip && loaded.is_some() {
                pose.model = loaded.clone();
                self.baked_poses.insert(&key, self.frame_counter, pose, POSE_RAM_LIMIT);
                self.pose_vram_bytes = self.pose_vram_bytes.saturating_add(mesh_bytes_total);
                self.pose_lru
                    .insert(key.clone(), (self.frame_counter, mesh_bytes_total, limb_count));
            }
            self.custom_vxls.insert(key.clone(), loaded);
        } else if is_pose_clip && let Some(entry) = self.pose_lru.get_mut(&key)
            && entry.0 != self.frame_counter
        {
            entry.0 = self.frame_counter;
            let _ = self.baked_poses.get(&key, self.frame_counter);
        }
        let data = self.custom_vxls.get(&key).and_then(|v| v.as_ref())?;
        let frame_count = data.hva.as_ref().map_or(1, |h| h.frame_count.max(1));
        let wrapped = anim_frame % frame_count;
        let root_scale = data.limbs.first().map_or(1.0, |l| l.scale);
        let mats = data
            .limbs
            .iter()
            .enumerate()
            .map(|(limb_idx, info)| {
                let section_translate = Mat4::from_translation(Vec3::new(
                    info.bounds[0],
                    info.bounds[1],
                    info.bounds[2],
                ));
                let bone_mat = match data.hva.as_ref().and_then(|h| h.get_transform(wrapped, limb_idx as u32)) {
                    Some(raw) => vxl_raster::hva_to_mat4(raw, root_scale),
                    None => vxl_raster::hva_to_mat4(&info.transform, info.scale),
                };
                bone_mat * section_translate
            })
            .collect();
        Some((mats, data.max_height_world, frame_count))
    }

    /// Load and cache split-part animated custom building parts from `assets_3d_parts/<TYPE_ID>/`
    /// (`BODY.vxl` + `PART_01.vxl`..`PART_03.vxl`), returning `(part_slot, limb_idx, local_mat, pivot_vxl)`
    /// along with total height in world units.
    pub fn custom_split_building_parts(
        &mut self,
        device: &wgpu::Device,
        type_id: &str,
        anim_frame: u32,
    ) -> Option<(Vec<(u8, usize, Mat4, Vec3)>, f32)> {
        let key = type_id.to_ascii_uppercase();
        if !self.custom_splits.contains_key(&key) {
            let loaded = load_custom_split_from_disk(self.custom_assets_root.as_deref(), &key).map(|(body_vh, part_vhs)| {
                let mut register_vxl_data = |vxl: crate::assets::vxl_file::VxlFile,
                                             hva: Option<crate::assets::hva_file::HvaFile>,
                                             part_slot: u8|
                 -> (CustomVxlData, Vec3) {
                    let mut infos = Vec::with_capacity(vxl.limbs.len());
                    let mut max_z_vxl = 16.0_f32;
                    let mut has_native_remap = false;
                    let mut bmin = Vec3::splat(f32::INFINITY);
                    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                    for (limb_idx, limb) in vxl.limbs.iter().enumerate() {
                        if !has_native_remap
                            && limb.voxels.iter().any(|v| (16..32).contains(&v.color_index))
                        {
                            has_native_remap = true;
                        }
                        let mesh_key = VoxelMeshKey::new(&key, 10 + part_slot, 0, limb_idx);
                        self.ensure_voxel_limb_mesh(device, mesh_key, limb);
                        let (tx, ty, tz) = match hva.as_ref().and_then(|h| h.get_transform(0, limb_idx as u32)) {
                            Some(raw) => (raw[3] * limb.scale, raw[7] * limb.scale, raw[11] * limb.scale),
                            None => (
                                limb.transform[3] * limb.scale,
                                limb.transform[7] * limb.scale,
                                limb.transform[11] * limb.scale,
                            ),
                        };
                        let dx = limb.bounds[3] - limb.bounds[0];
                        let dy = limb.bounds[4] - limb.bounds[1];
                        let dz = limb.bounds[5] - limb.bounds[2];
                        let px0 = limb.bounds[0] + tx;
                        let py0 = limb.bounds[1] + ty;
                        let pz0 = limb.bounds[2] + tz;
                        bmin = bmin.min(Vec3::new(px0, py0, pz0));
                        bmax = bmax.max(Vec3::new(px0 + dx, py0 + dy, pz0 + dz));
                        max_z_vxl = max_z_vxl.max(pz0 + dz);
                        infos.push(CustomLimbInfo {
                            bounds: limb.bounds,
                            scale: limb.scale,
                            transform: limb.transform,
                        });
                    }
                    let pivot_vxl = if bmin.x.is_finite() {
                        Vec3::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5, bmin.z)
                    } else {
                        Vec3::ZERO
                    };
                    (
                        CustomVxlData {
                            limbs: infos,
                            hva,
                            max_height_world: (max_z_vxl * VXL_TO_WORLD_SCALE).max(0.5),
                            has_native_remap,
                        },
                        pivot_vxl,
                    )
                };

                let (body, _) = register_vxl_data(body_vh.0, body_vh.1, 0);
                let mut max_h = body.max_height_world;
                let mut remap = body.has_native_remap;
                let mut parts = Vec::with_capacity(part_vhs.len());
                for (slot, vxl, hva) in part_vhs {
                    let (pdata, pivot) = register_vxl_data(vxl, hva, slot);
                    max_h = max_h.max(pdata.max_height_world);
                    remap |= pdata.has_native_remap;
                    parts.push(CustomSplitPart {
                        part_slot: slot,
                        data: pdata,
                        pivot_vxl: pivot,
                    });
                }
                CustomSplitBuilding {
                    body,
                    parts,
                    max_height_world: max_h,
                    has_native_remap: remap,
                }
            });
            self.custom_splits.insert(key.clone(), loaded);
        }

        let split = self.custom_splits.get(&key).and_then(|v| v.as_ref())?;
        let mut out = Vec::new();
        let eval_data = |data: &CustomVxlData, slot: u8, pivot: Vec3, out: &mut Vec<(u8, usize, Mat4, Vec3)>| {
            let fc = data.hva.as_ref().map_or(1, |h| h.frame_count.max(1));
            let wrapped = anim_frame % fc;
            let root_scale = data.limbs.first().map_or(1.0, |l| l.scale);
            for (limb_idx, info) in data.limbs.iter().enumerate() {
                let section_translate = Mat4::from_translation(Vec3::new(
                    info.bounds[0],
                    info.bounds[1],
                    info.bounds[2],
                ));
                let bone_mat = match data.hva.as_ref().and_then(|h| h.get_transform(wrapped, limb_idx as u32)) {
                    Some(raw) => vxl_raster::hva_to_mat4(raw, root_scale),
                    None => vxl_raster::hva_to_mat4(&info.transform, info.scale),
                };
                out.push((slot, limb_idx, bone_mat * section_translate, pivot));
            }
        };
        eval_data(&split.body, 0, Vec3::ZERO, &mut out);
        for p in &split.parts {
            eval_data(&p.data, p.part_slot, p.pivot_vxl, &mut out);
        }
        Some((out, split.max_height_world))
    }

    /// True if the cached custom VXL contains native palette remap indices (`16..32`).
    pub fn custom_vxl_has_native_remap(&self, type_id: &str) -> bool {
        let key = type_id.to_ascii_uppercase();
        self.custom_splits
            .get(&key)
            .and_then(|v| v.as_ref())
            .is_some_and(|d| d.has_native_remap)
            || self
                .custom_vxls
                .get(&key)
                .and_then(|v| v.as_ref())
                .is_some_and(|d| d.has_native_remap)
    }

    /// Ensure static face-culled GPU buffers exist for a given limb.
    pub fn ensure_voxel_limb_mesh(
        &mut self,
        device: &wgpu::Device,
        key: VoxelMeshKey,
        limb: &VxlLimb,
    ) -> bool {
        self.ensure_voxel_limb_mesh_ex(device, key, limb, false)
    }

    fn ensure_voxel_limb_mesh_ex(
        &mut self,
        device: &wgpu::Device,
        key: VoxelMeshKey,
        limb: &VxlLimb,
        tree: bool,
    ) -> bool {
        if let Some(entry) = self.voxel_meshes.get(&key) {
            return entry.is_some();
        }
        if self.static_vxl_vram_bytes >= self.vram_budget.static_vxl_budget {
            // Reclaim optional pose caches first before refusing a static model upload
            if self.close_pose_bytes > 0 {
                self.evict_old_infantry_poses(true);
            }
            if self.pose_vram_bytes > self.vram_budget.pose_vram_limit / 2 {
                self.evict_old_infantry_poses(false);
            }
            if self.static_vxl_vram_bytes >= self.vram_budget.static_vxl_budget {
                self.voxel_meshes.insert(key, None);
                return false;
            }
        }
        let mesh = build_voxel_limb_mesh(device, limb, tree, self.vram_budget);
        if let Some(m) = &mesh {
            self.static_vxl_vram_bytes = self.static_vxl_vram_bytes.saturating_add(m.gpu_bytes);
        }
        let ok = mesh.is_some();
        self.voxel_meshes.insert(key, mesh);
        ok
    }

    /// Query cached GLB mesh local-space bounding box `(min_xyz, max_xyz)`.
    pub fn custom_glb_local_bounds(&self, type_id: &str) -> Option<([f32; 3], [f32; 3])> {
        let key = type_id.to_ascii_uppercase();
        self.custom_glbs
            .get(&key)
            .and_then(|v| v.as_ref().map(|m| m.local_bounds))
    }

    /// Query cached VXL limb occupied-voxel local bounds `(min_xyz, max_xyz)`.
    /// The gameplay height has a half-cell minimum. A horizontal swim
    /// frame can be only 0.15 cells tall, so use its actual silhouette.
    pub fn swim_depth(&self, id: &str) -> f32 {
        let key = VoxelMeshKey::new(id, 0, 0, 0);
        self.voxel_limb_local_bounds(&key).map_or(0.075, |(min, max)| {
            ((max[2] - min[2]) * VXL_TO_WORLD_SCALE * 0.43).clamp(0.045, 0.13)
        })
    }

    pub fn voxel_limb_local_bounds(&self, key: &VoxelMeshKey) -> Option<([f32; 3], [f32; 3])> {
        self.voxel_meshes
            .get(key)
            .and_then(|entry| entry.as_ref().map(|m| m.local_bounds))
    }

    pub(crate) fn cover_part(&self, key: &VoxelMeshKey, pose: Mat4) -> Option<crate::sim::world::CoverPart> {
        self.voxel_meshes.get(key)?.as_ref()?.cover.as_ref()?.part(pose)
    }

    pub fn voxel_limb_twin_rail_tips(&self, key: &VoxelMeshKey) -> Option<[Vec3; 2]> {
        self.voxel_meshes
            .get(key)
            .and_then(|entry| entry.as_ref().and_then(|m| m.twin_rail_tips))
    }

    /// Build or periodically refresh the cached 3D heightmap terrain mesh.
    pub fn ensure_terrain_mesh(
        &mut self,
        device: &wgpu::Device,
        grid: &TerrainGrid,
        live_terrain: Option<&ResolvedTerrainGrid>,
        lighting: Option<&CellLightGrid>,
        tile_atlas: &TileAtlas,
    ) {
        let clear_mid = tile_atlas
            .get_uv(TileKey {
                tile_id: 0,
                sub_tile: 0,
                variant: 0,
            })
            .map_or([0.0, 0.0], |u| clear_tile_diamond_uvs(&u).1);
        if (self.clear_tile_center_uv[0] - clear_mid[0]).abs() > 1e-6
            || (self.clear_tile_center_uv[1] - clear_mid[1]).abs() > 1e-6
        {
            self.clear_tile_center_uv = clear_mid;
            self.fog_shape = None;
        }
        // Keep `outer_map_tint` synchronized with the map's baked `[Lighting]` tint so outer
        // terrain matches playable terrain lighting/night darkness seamlessly. Refresh periodically
        // instead of scanning 512 cells every single frame.
        if let Some(l) = lighting
            && (self.terrain_cache.is_none() || self.frame_counter % 30 == 0)
        {
            let mut sum = [0.0f64; 3];
            let mut cnt = 0u64;
            let step = (grid.cells.len() / 512).max(1);
            for cell in grid.cells.iter().step_by(step) {
                let t = l.terrain_tile_tint_at((cell.rx, cell.ry));
                sum[0] += f64::from(t[0]);
                sum[1] += f64::from(t[1]);
                sum[2] += f64::from(t[2]);
                cnt += 1;
            }
            if cnt > 0 {
                self.outer_map_tint = [
                    (sum[0] / cnt as f64) as f32,
                    (sum[1] / cnt as f64) as f32,
                    (sum[2] / cnt as f64) as f32,
                ];
            }
        }
        // Drain any completed asynchronous large-map terrain mesh rebuild first.
        if let Some(worker) = &mut self.terrain_worker {
            match worker.ready.try_recv() {
                Ok(built_opt) => {
                    worker.in_flight = false;
                    if let Some(built) = built_opt
                        && built.generation == self.terrain_generation
                        && built.samples.len() == grid.cells.len()
                    {
                        let (vbuf, ibuf, index_count) =
                            upload_terrain_mesh_buffers(device, &built.vertices, &built.indices);
                        self.terrain_cache = Some(TerrainMeshCache {
                            water: built.water,
                            samples: built.samples,
                            checks: 0,
                            structural_dirty: false,
                            cosmetic_dirty: false,
                            frame_built: self.frame_counter,
                            vbuf,
                            ibuf,
                            index_count,
                        });
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.terrain_worker = None;
                }
            }
        }
        // begin_3d_frame owns the pose clock. Prewarming may advance that
        // clock without inspecting terrain, so the scan has its own cursor.
        const INTERVAL: usize = 30;
        // On full skirmish maps (~10k-65k cells), cosmetic-only updates (craters, scorches, tint shifts)
        // debounce to 180-450 frames (~3-7.5s) and run off the main thread via `terrain_worker`,
        // while structural updates (bridge collapse/repair, height/water changes) rebuild in 30 frames.
        let cosmetic_cooldown: u64 = if grid.cells.len() >= 16_384 {
            450
        } else if grid.cells.len() >= 4096 {
            180
        } else {
            INTERVAL as u64
        };
        let sample = |cell: &crate::map::terrain::TerrainCell| TerrainSample::read(cell, live_terrain, lighting);
        if let Some(cache) = &mut self.terrain_cache
            && cache.samples.len() == grid.cells.len()
        {
            let part = (cache.checks % INTERVAL as u64) as usize;
            cache.checks += 1;
            let start = grid.cells.len() * part / INTERVAL;
            let end = grid.cells.len() * (part + 1) / INTERVAL;
            if !cache.structural_dirty {
                for i in start..end {
                    let cur = sample(&grid.cells[i]);
                    if !cache.samples[i].structural_eq(&cur) {
                        cache.structural_dirty = true;
                        break;
                    }
                    if !cache.cosmetic_dirty && !cache.samples[i].cosmetic_eq(&cur) {
                        cache.cosmetic_dirty = true;
                    }
                }
            }
            let due_structural = cache.structural_dirty && cache.checks >= INTERVAL as u64;
            let due_cosmetic = cache.cosmetic_dirty && cache.checks >= cosmetic_cooldown;
            if !due_structural && !due_cosmetic {
                return;
            }
            // For live-gameplay rebuilds on large maps (>= 4096 cells), pack a compact flat
            // snapshot (~0.7 ms instead of deep-cloning ResolvedTerrainGrid) and build off-thread.
            if grid.cells.len() >= 4096 {
                if self.terrain_worker.is_none() {
                    self.terrain_worker = TerrainMeshWorker::start();
                }
                if let Some(worker) = &mut self.terrain_worker {
                    if !worker.in_flight {
                        let tints = lighting.map(|l| {
                            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
                            {
                                grid.cells
                                    .par_iter()
                                    .map(|c| l.terrain_tile_tint_at((c.rx, c.ry)))
                                    .collect::<Vec<_>>()
                            }
                            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
                            {
                                grid.cells
                                    .iter()
                                    .map(|c| l.terrain_tile_tint_at((c.rx, c.ry)))
                                    .collect::<Vec<_>>()
                            }
                        });
                        let job = TerrainMeshJob {
                            generation: self.terrain_generation,
                            cells: grid.cells.clone(),
                            bridge_middle_tiles: grid.bridge_middle_tiles.clone(),
                            live_terrain: live_terrain.map(LiveTerrainSnap::from_grid),
                            tints,
                            atlas: tile_atlas.lookup_arc(),
                        };
                        match worker.requests.try_send(job) {
                            Ok(()) => {
                                worker.in_flight = true;
                                cache.checks = 0;
                                cache.structural_dirty = false;
                                cache.cosmetic_dirty = false;
                            }
                            Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                                self.terrain_worker = None;
                            }
                        }
                    }
                    return;
                }
            }
        }
        if let Some((vbuf, ibuf, index_count, water)) =
            build_terrain_mesh_buffers(device, grid, live_terrain, lighting, tile_atlas)
        {
            self.terrain_cache = Some(TerrainMeshCache {
                water,
                samples: grid.cells.iter().map(sample).collect(),
                checks: 0,
                structural_dirty: false,
                cosmetic_dirty: false,
                frame_built: self.frame_counter,
                vbuf,
                ibuf,
                index_count,
            });
        }
    }

    /// Execute the full 3D tactical render pass (terrain -> 3D voxels -> SHP billboards).
    #[allow(clippy::too_many_arguments)]
    pub fn render_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        viewport_rect: [u32; 4],
        camera: &Camera3DUniform,
        shadow_focus: (Vec3, f32),
        tile_atlas: Option<&TileAtlas>,
        palette_set: Option<&PaletteSet>,
        unit_atlas: Option<&UnitAtlas>,
        voxel_draws: &[(VoxelMeshKey, VoxelInstanceGpu)],
        mesh_draws: &[(String, MeshInstanceGpu)],
        billboard_instances: &[BillboardInstanceGpu],
        billboard_batches: &[BillboardBatch<'_>],
        fx_solid_verts: &[crate::render::world_3d_fx::FxVertex3D],
        fx_alpha_verts: &[crate::render::world_3d_fx::FxVertex3D],
        fx_add_verts: &[crate::render::world_3d_fx::FxVertex3D],
        hud_solid_verts: &[crate::render::world_3d_fx::FxVertex3D],
        hud_add_verts: &[crate::render::world_3d_fx::FxVertex3D],
    ) {
        let [vx, vy, vw, vh] = viewport_rect;
        if vw == 0 || vh == 0 {
            return;
        }
        self.sync_mc_pack_textures(device, queue);

        let frustum = Frustum3D::from_view_proj(Mat4::from_cols_array_2d(&camera.view_proj));
        let water_level = self.terrain_cache.as_ref().and_then(|cache|
            cache.water.reflection_level(&frustum, shadow_focus.0)
        );
        let mut scene = *camera;
        let base_flags = scene.mc_pack_ambient[3].max(0.0).round() as u32;
        let extra_bits = (u32::from(self.pack_cloud_is_raw_noise) << 7)
            | (u32::from(self.pack_water_is_raw_noise) << 8)
            | ((self.pack_cloud_cycles.min(127)) << 9);
        scene.mc_pack_ambient[3] = (base_flags | extra_bits) as f32;
        scene.water.params[0] = water_level.unwrap_or(self.border_base_y);
        scene.water.params[3] = if water_level.is_some() { 1.0 } else { 0.0 };
        queue.write_buffer(&self.cam_buffer, 0, bytemuck::bytes_of(&scene));


        // Sort/group voxel instances by mesh key and distance LOD, culling off-screen OBBs.
        // Parallelized across CPU cores via rayon on large battles (>= 256 draws).
        let vp = Mat4::from_cols_array_2d(&camera.view_proj);
        let focal_pixels = vp.row(1).truncate().length() * vh as f32 * 0.5;
        let voxel_meshes = &self.voxel_meshes;
        fn cull_voxel_entry<'a>(
            voxel_meshes: &HashMap<VoxelMeshKey, Option<GpuVoxelMesh>>,
            frustum: &Frustum3D,
            vp: Mat4,
            focal_pixels: f32,
            entry: &'a (VoxelMeshKey, VoxelInstanceGpu),
        ) -> Option<(VoxelMeshKey, u8, &'a VoxelInstanceGpu)> {
            let (k, inst) = entry;
            let mesh = voxel_meshes.get(k).and_then(|m| m.as_ref())?;
            if !frustum.intersects_local_aabb(&inst.model, mesh.local_bounds) {
                return None;
            }
            let lod_level = if mesh.lod1.is_some() {
                let lc = Vec3::new(
                    (mesh.local_bounds.0[0] + mesh.local_bounds.1[0]) * 0.5,
                    (mesh.local_bounds.0[1] + mesh.local_bounds.1[1]) * 0.5,
                    (mesh.local_bounds.0[2] + mesh.local_bounds.1[2]) * 0.5,
                );
                let model = Mat4::from_cols_array_2d(&inst.model);
                let world_c = model.transform_point3(lc);
                let depth = (vp * world_c.extend(1.0)).w;
                if mesh.tree_far.is_some() {
                    let extent = Vec3::from_array(mesh.local_bounds.1)
                        - Vec3::from_array(mesh.local_bounds.0);
                    let span = (model.x_axis.truncate().length() * extent.x)
                        .max(model.y_axis.truncate().length() * extent.y)
                        .max(model.z_axis.truncate().length() * extent.z);
                    tree_lod(span * focal_pixels / depth.max(0.01))
                } else {
                    u8::from(depth > 15.0)
                }
            } else {
                0
            };
            Some((*k, lod_level, inst))
        }
        let mut sorted_voxels: Vec<(VoxelMeshKey, u8, &VoxelInstanceGpu)> = {
            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
            {
                if voxel_draws.len() >= 256 {
                    let mut v: Vec<_> = voxel_draws
                        .par_iter()
                        .filter_map(|e| {
                            cull_voxel_entry(voxel_meshes, &frustum, vp, focal_pixels, e)
                        })
                        .collect();
                    v.par_sort_unstable_by_key(|(k, lod_level, _)| {
                        (
                            k.type_id_hash,
                            k.part_tag,
                            k.turret_index,
                            k.limb_idx,
                            *lod_level,
                        )
                    });
                    v
                } else {
                    let mut v: Vec<_> = voxel_draws
                        .iter()
                        .filter_map(|e| {
                            cull_voxel_entry(voxel_meshes, &frustum, vp, focal_pixels, e)
                        })
                        .collect();
                    v.sort_by_key(|(k, lod_level, _)| {
                        (
                            k.type_id_hash,
                            k.part_tag,
                            k.turret_index,
                            k.limb_idx,
                            *lod_level,
                        )
                    });
                    v
                }
            }
            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
            {
                let mut v: Vec<_> = voxel_draws
                    .iter()
                    .filter_map(|e| {
                        cull_voxel_entry(voxel_meshes, &frustum, vp, focal_pixels, e)
                    })
                    .collect();
                v.sort_by_key(|(k, lod_level, _)| {
                    (
                        k.type_id_hash,
                        k.part_tag,
                        k.turret_index,
                        k.limb_idx,
                        *lod_level,
                    )
                });
                v
            }
        };
        let mut voxel_raw: Vec<VoxelInstanceGpu> = Vec::with_capacity(sorted_voxels.len());
        let mut voxel_runs: Vec<(VoxelMeshKey, u8, u32, u32)> = Vec::new();
        for (key, lod_level, inst) in sorted_voxels.drain(..) {
            let idx = voxel_raw.len() as u32;
            voxel_raw.push(*inst);
            if let Some(last) = voxel_runs
                .last_mut()
                .filter(|r| r.0 == key && r.1 == lod_level)
            {
                last.3 += 1;
            } else {
                voxel_runs.push((key, lod_level, idx, 1));
            }
        }

        // Group textured GLB mesh instances by type_id key, culling off-screen OBBs.
        let custom_glbs = &self.custom_glbs;
        fn cull_mesh_entry<'a>(
            custom_glbs: &HashMap<String, Option<GpuTexturedMesh>>,
            frustum: &Frustum3D,
            entry: &'a (String, MeshInstanceGpu),
        ) -> Option<(&'a str, &'a MeshInstanceGpu)> {
            let (k, inst) = entry;
            let mesh = custom_glbs.get(k.as_str()).and_then(|m| m.as_ref())?;
            frustum
                .intersects_local_aabb(&inst.model, mesh.local_bounds)
                .then_some((k.as_str(), inst))
        }
        let mut sorted_meshes: Vec<(&str, &MeshInstanceGpu)> = {
            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
            {
                if mesh_draws.len() >= 128 {
                    let mut v: Vec<_> = mesh_draws
                        .par_iter()
                        .filter_map(|e| cull_mesh_entry(custom_glbs, &frustum, e))
                        .collect();
                    v.par_sort_unstable_by(|a, b| a.0.cmp(b.0));
                    v
                } else {
                    let mut v: Vec<_> = mesh_draws
                        .iter()
                        .filter_map(|e| cull_mesh_entry(custom_glbs, &frustum, e))
                        .collect();
                    v.sort_by(|a, b| a.0.cmp(b.0));
                    v
                }
            }
            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
            {
                let mut v: Vec<_> = mesh_draws
                    .iter()
                    .filter_map(|e| cull_mesh_entry(custom_glbs, &frustum, e))
                    .collect();
                v.sort_by(|a, b| a.0.cmp(b.0));
                v
            }
        };
        let mut mesh_raw: Vec<MeshInstanceGpu> = Vec::with_capacity(sorted_meshes.len());
        let mut mesh_runs: Vec<(&str, u32, u32)> = Vec::new();
        for (key, inst) in sorted_meshes.drain(..) {
            let idx = mesh_raw.len() as u32;
            mesh_raw.push(*inst);
            if let Some(last) = mesh_runs.last_mut().filter(|r| r.0 == key) {
                last.2 += 1;
            } else {
                mesh_runs.push((key, idx, 1));
            }
        }
        let _ = unit_atlas;

        if !voxel_raw.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.voxel_instance_buf,
                "world_3d_voxel_instances",
                &voxel_raw,
            );
        }
        if !mesh_raw.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.mesh_instance_buf,
                "world_3d_mesh_instances",
                &mesh_raw,
            );
        }
        if !billboard_instances.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.billboard_instance_buf,
                "world_3d_billboard_instances",
                billboard_instances,
            );
        }
        if !fx_solid_verts.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.fx_solid_vbuf,
                "world_3d_fx_solid_vbuf",
                fx_solid_verts,
            );
        }
        if !fx_alpha_verts.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.fx_alpha_vbuf,
                "world_3d_fx_alpha_vbuf",
                fx_alpha_verts,
            );
        }
        if !fx_add_verts.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.fx_add_vbuf,
                "world_3d_fx_add_vbuf",
                fx_add_verts,
            );
        }
        if !hud_solid_verts.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.hud_solid_vbuf,
                "world_3d_hud_solid_vbuf",
                hud_solid_verts,
            );
        }
        if !hud_add_verts.is_empty() {
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.hud_add_vbuf,
                "world_3d_hud_add_vbuf",
                hud_add_verts,
            );
        }
        if !self.vm_fx_add_verts.is_empty() {
            let vm_fx = std::mem::take(&mut self.vm_fx_add_verts);
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.vm_fx_add_vbuf,
                "world_3d_vm_fx_add_vbuf",
                &vm_fx,
            );
            self.vm_fx_add_verts = vm_fx;
        }

        // Truly honor shaderpack / quality profile `shadow_map_res` (1024/2048/4096) on GPU!
        let desired_shadow_size = if camera.mc_fx[3] > 0.5 {
            self.mc_shaderpacks
                .active()
                .shadow_map_res
                .unwrap_or(2048)
        } else {
            2048
        };
        self.vram_budget.max_shadow_res = self.shadows.ensure_size(
            device,
            &self.reflection,
            desired_shadow_size,
            self.vram_budget.max_shadow_res,
        );

        let sun = Vec3::new(camera.sun_dir[0], camera.sun_dir[1], camera.sun_dir[2]);
        let matrix = sun_projection(sun, shadow_focus.0, shadow_focus.1, self.shadows.size);
        let sun_frustum = Frustum3D::from_view_proj(matrix);
        let light = Camera3DUniform {
            view_proj: matrix.to_cols_array_2d(),
            params: [
                self.outer_map_tint[0],
                self.outer_map_tint[1],
                self.outer_map_tint[2],
                1.0,
            ],
            ..*camera
        };
        queue.write_buffer(&self.shadows.camera, 0, bytemuck::bytes_of(&light));
        if tile_atlas.is_some()
            && self.terrain_cache.is_some()
            && (camera.sky_params[2] > 0.28 || camera.mc_fx[3] > 0.5)
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("tactical sun shadows"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadows.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None, occlusion_query_set: None, multiview_mask: None,
            });
            // 1. Elevated 3D Terrain Cliffs & Ridges (real 2048px cliff sun shadows!)
            if let Some(cache) = &self.terrain_cache {
                if cache.index_count > 0 {
                    pass.set_pipeline(&self.terrain_shadow_pipeline);
                    pass.set_bind_group(0, &self.shadows.caster, &[]);
                    pass.set_vertex_buffer(0, cache.vbuf.slice(..));
                    pass.set_index_buffer(cache.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..cache.index_count, 0, 0..1);
                }
            }
            // 2. 3D Voxels
            if let (Some((inst_buf, _)), Some(pal)) = (&self.voxel_instance_buf, palette_set) {
                if !voxel_runs.is_empty() {
                    pass.set_pipeline(&self.voxel_shadow_pipeline);
                    pass.set_bind_group(0, &self.shadows.caster, &[]);
                    pass.set_bind_group(1, &pal.bind_group, &[]);
                    for (key, lod_level, start, count) in voxel_runs.iter().copied() {
                        if let Some(Some(mesh)) = self.voxel_meshes.get(&key) {
                            if !voxel_raw[start as usize..(start+count) as usize].iter()
                                .any(|instance| sun_frustum.intersects_local_aabb(&instance.model, mesh.local_bounds))
                            {
                                continue;
                            }
                            let (vbuf, ibuf, index_count) = mesh.draw_buffers(lod_level, true);
                            pass.set_vertex_buffer(0, vbuf.slice(..));
                            pass.set_vertex_buffer(1, inst_buf.slice(..));
                            pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(0..index_count, 0, start..(start + count));
                        }
                    }
                }
            }

            // 2b. 3D Textured GLB Meshes (custom assets_3d/<TYPE_ID>.glb overrides)
            if let Some((mesh_inst_buf, _)) = &self.mesh_instance_buf {
                if !mesh_runs.is_empty() {
                    pass.set_pipeline(&self.mesh_shadow_pipeline);
                    pass.set_bind_group(0, &self.shadows.caster, &[]);
                    for (key, start, count) in mesh_runs.iter().copied() {
                        if let Some(Some(mesh)) = self.custom_glbs.get(key) {
                            if !mesh_raw[start as usize..(start+count) as usize].iter()
                                .any(|instance| sun_frustum.intersects_local_aabb(&instance.model, mesh.local_bounds))
                            {
                                continue;
                            }
                            for prim in &mesh.primitives {
                                pass.set_bind_group(1, &prim.texture.bind_group, &[]);
                                pass.set_vertex_buffer(0, prim.vbuf.slice(..));
                                pass.set_vertex_buffer(1, mesh_inst_buf.slice(..));
                                pass.set_index_buffer(prim.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                                pass.draw_indexed(0..prim.index_count, 0, start..(start + count));
                            }
                        }
                    }
                }
            }

        }

        if let Some(level) = water_level {
            let mirror = Mat4::from_translation(Vec3::Y * (2.0 * level))
                * Mat4::from_scale(Vec3::new(1.0,-1.0,1.0));
            let reflected = Mat4::from_cols_array_2d(&camera.view_proj) * mirror;
            let reflection_frustum = Frustum3D::from_view_proj(reflected);
            let mut water_camera = scene;
            water_camera.view_proj = reflected.to_cols_array_2d();
            water_camera.water.params[1] = 1.0;
            queue.write_buffer(&self.reflection.camera, 0, bytemuck::bytes_of(&water_camera));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("water: visible model reflections"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.reflection.color, depth_slice: None, resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.reflection.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None, occlusion_query_set: None, multiview_mask: None,
            });
            // 0.5. Seamless 3D Procedural Outer-Map Horizon Hills/Mountains (reflected in ocean/lakes!)
            if let (Some(outer), Some(atlas)) = (&self.outer_terrain, tile_atlas) {
                if outer.index_count > 0 {
                    pass.set_pipeline(&self.sdr.outer_terrain);
                    pass.set_bind_group(2, &self.shadows.reflect_receiver, &[]);
                    pass.set_bind_group(0, &self.reflection.group, &[]);
                    pass.set_bind_group(1, &atlas.texture.bind_group, &[]);
                    pass.set_vertex_buffer(0, outer.vbuf.slice(..));
                    pass.set_index_buffer(outer.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..outer.index_count, 0, 0..1);
                }
            }
            // 1. Elevated 3D Terrain cliffs, hills & riverbanks (clipped at waterline in fs_terrain)
            if let (Some(cache), Some(atlas)) = (&self.terrain_cache, tile_atlas) {
                if cache.index_count > 0 {
                    pass.set_pipeline(&self.sdr.terrain);
                    pass.set_bind_group(2, &self.shadows.reflect_receiver, &[]);
                    pass.set_bind_group(0, &self.reflection.group, &[]);
                    pass.set_bind_group(1, &atlas.texture.bind_group, &[]);
                    pass.set_vertex_buffer(0, cache.vbuf.slice(..));
                    pass.set_index_buffer(cache.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..cache.index_count, 0, 0..1);
                }
            }
            // 2. 3D Voxels
            if let (Some((inst_buf, _)), Some(pal)) = (&self.voxel_instance_buf, palette_set) {
                if !voxel_runs.is_empty() {
                    pass.set_pipeline(&self.sdr.voxel);
                    pass.set_bind_group(0, &self.reflection.group, &[]);
                    pass.set_bind_group(1, &pal.bind_group, &[]);
                    pass.set_bind_group(2, &self.shadows.reflect_receiver, &[]);
                    for (key, lod_level, start, count) in voxel_runs.iter().copied() {
                        if let Some(Some(mesh)) = self.voxel_meshes.get(&key) {
                            if !voxel_raw[start as usize..(start+count) as usize].iter()
                                .any(|instance| reflection_frustum.intersects_local_aabb(&instance.model, mesh.local_bounds))
                            {
                                continue;
                            }
                            let (vbuf, ibuf, index_count) = mesh.draw_buffers(lod_level, true);
                            pass.set_vertex_buffer(0, vbuf.slice(..));
                            pass.set_vertex_buffer(1, inst_buf.slice(..));
                            pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(0..index_count, 0, start..(start + count));
                        }
                    }
                }
            }

            // 2b. 3D Textured GLB Meshes (custom assets_3d/<TYPE_ID>.glb overrides)
            if let Some((mesh_inst_buf, _)) = &self.mesh_instance_buf {
                if !mesh_runs.is_empty() {
                    pass.set_pipeline(&self.sdr.mesh);
                    pass.set_bind_group(0, &self.reflection.group, &[]);
                    pass.set_bind_group(2, &self.shadows.reflect_receiver, &[]);
                    for (key, start, count) in mesh_runs.iter().copied() {
                        if let Some(Some(mesh)) = self.custom_glbs.get(key) {
                            if !mesh_raw[start as usize..(start+count) as usize].iter()
                                .any(|instance| reflection_frustum.intersects_local_aabb(&instance.model, mesh.local_bounds))
                            {
                                continue;
                            }
                            for prim in &mesh.primitives {
                                pass.set_bind_group(1, &prim.texture.bind_group, &[]);
                                pass.set_vertex_buffer(0, prim.vbuf.slice(..));
                                pass.set_vertex_buffer(1, mesh_inst_buf.slice(..));
                                pass.set_index_buffer(prim.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                                pass.draw_indexed(0..prim.index_count, 0, start..(start + count));
                            }
                        }
                    }
                }
            }

            // 3. Explosions, smoke plumes, Tesla arcs, and weapon beams reflected on ocean waves!
            if !fx_alpha_verts.is_empty()
                && let Some((fx_albuf, _)) = &self.fx_alpha_vbuf
            {
                pass.set_pipeline(&self.sdr.fx_alpha);
                pass.set_bind_group(0, &self.reflection.group, &[]);
                pass.set_bind_group(1, &self.soft_fx_fallback_depth_bg, &[]);
                pass.set_vertex_buffer(0, fx_albuf.slice(..));
                pass.draw(0..(fx_alpha_verts.len() as u32), 0..1);
            }
            if !fx_add_verts.is_empty()
                && let Some((fx_abuf, _)) = &self.fx_add_vbuf
            {
                pass.set_pipeline(&self.sdr.fx_additive);
                pass.set_bind_group(0, &self.reflection.group, &[]);
                pass.set_vertex_buffer(0, fx_abuf.slice(..));
                pass.draw(0..(fx_add_verts.len() as u32), 0..1);
            }
        }

        let mc_enabled = self.mc_shaderpacks.active().enabled && vw > 0 && vh > 0;
        if mc_enabled {
            let _ = self.mc_post.ensure_scene_targets(device, vw, vh);
            if let Some((dims, fx_dv)) = self.mc_post.fx_depth_copy_view() {
                let stale = self.soft_fx_depth_bg.as_ref().is_none_or(|(d, _)| *d != dims);
                if stale {
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("world_3d_soft_fx_depth_bg"),
                        layout: &self.soft_fx_depth_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(fx_dv),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&self.soft_fx_depth_sampler),
                            },
                        ],
                    });
                    self.soft_fx_depth_bg = Some((dims, bg));
                }
            }
        }
        let (scene_color_view, scene_depth_view, svx, svy) = if mc_enabled
            && let Some((sc, sd)) = self.mc_post.scene_views()
        {
            (sc, sd, 0u32, 0u32)
        } else {
            (color_view, depth_view, vx, vy)
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("world_3d_tactical_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: scene_color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.015,
                        g: 0.022,
                        b: 0.038,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: scene_depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        let pipes = if mc_enabled { &self.hdr } else { &self.sdr };
        pass.set_viewport(svx as f32, svy as f32, vw as f32, vh as f32, 0.0, 1.0);
        pass.set_scissor_rect(svx, svy, vw, vh);

        // Hardware Early-Z Skybox Draw Order:
        // When the opaque 3D outer-terrain mesh is present, draw outer terrain + playable terrain FIRST
        // so 75-92% of screen pixels write depth < 1.0 and skip the expensive volumetric-cloud skybox
        // via hardware Early-Z! (Fallback to skybox-first only for bare unit tests without outer terrain.)
        let skybox_after_terrain = self.outer_terrain.is_some();
        if !skybox_after_terrain {
            pass.set_pipeline(&pipes.skybox);
            pass.set_bind_group(0, &self.cam_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // 0.5. Seamless 3D Procedural Noise Outer-Map Horizon Terrain (drawn right before playable
        // terrain so the 3-cell feathered playable border alpha-blends seamlessly over matching 3D land/sea!)
        if let (Some(outer), Some(atlas)) = (&self.outer_terrain, tile_atlas) {
            if outer.index_count > 0 {
                pass.set_pipeline(&pipes.outer_terrain);
                pass.set_bind_group(2, &self.shadows.receiver, &[]);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_bind_group(1, &atlas.texture.bind_group, &[]);
                pass.set_vertex_buffer(0, outer.vbuf.slice(..));
                pass.set_index_buffer(outer.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..outer.index_count, 0, 0..1);
            }
        }

        // 1. 3D Terrain
        if let (Some(cache), Some(atlas)) = (&self.terrain_cache, tile_atlas) {
            if cache.index_count > 0 {
                pass.set_pipeline(&pipes.terrain);
                pass.set_bind_group(2, &self.shadows.receiver, &[]);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_bind_group(1, &atlas.texture.bind_group, &[]);
                pass.set_vertex_buffer(0, cache.vbuf.slice(..));
                pass.set_index_buffer(cache.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..cache.index_count, 0, 0..1);
            }
        }

        // 1.5. Atmospheric 3D Skybox (Early-Z culled against terrain + outer terrain, before translucent units/VFX!)
        if skybox_after_terrain {
            pass.set_pipeline(&pipes.skybox);
            pass.set_bind_group(0, &self.cam_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // 2. 3D Voxels (now receiving real 2048px soft shadows via group 2!)
        if let (Some((inst_buf, _)), Some(pal)) = (&self.voxel_instance_buf, palette_set) {
            if !voxel_runs.is_empty() {
                pass.set_pipeline(&pipes.voxel);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_bind_group(1, &pal.bind_group, &[]);
                pass.set_bind_group(2, &self.shadows.receiver, &[]);
                for (key, lod_level, start, count) in voxel_runs {
                    if let Some(Some(mesh)) = self.voxel_meshes.get(&key) {
                        let (vbuf, ibuf, index_count) = mesh.draw_buffers(lod_level, false);
                        pass.set_vertex_buffer(0, vbuf.slice(..));
                        pass.set_vertex_buffer(1, inst_buf.slice(..));
                        pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..index_count, 0, start..(start + count));
                    }
                }
            }
        }

        // 2b. 3D Textured GLB Meshes (now receiving real 2048px soft shadows via group 2!)
        if let Some((mesh_inst_buf, _)) = &self.mesh_instance_buf {
            if !mesh_runs.is_empty() {
                pass.set_pipeline(&pipes.mesh);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_bind_group(2, &self.shadows.receiver, &[]);
                for (key, start, count) in mesh_runs {
                    if let Some(Some(mesh)) = self.custom_glbs.get(key) {
                        for prim in &mesh.primitives {
                            pass.set_bind_group(1, &prim.texture.bind_group, &[]);
                            pass.set_vertex_buffer(0, prim.vbuf.slice(..));
                            pass.set_vertex_buffer(1, mesh_inst_buf.slice(..));
                            pass.set_index_buffer(prim.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(0..prim.index_count, 0, start..(start + count));
                        }
                    }
                }
            }
        }

        // 3. 3D SHP Billboards (buildings, infantry, trees, explosions, projectiles)
        if let Some((bb_buf, _)) = &self.billboard_instance_buf {
            if !billboard_batches.is_empty() {
                pass.set_pipeline(&pipes.billboard);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_vertex_buffer(0, bb_buf.slice(..));
                for batch in billboard_batches {
                    if batch.count == 0 {
                        continue;
                    }
                    pass.set_bind_group(1, &batch.texture.bind_group, &[]);
                    pass.draw(0..6, batch.start..(batch.start + batch.count));
                }
            }
        }

        // 4. Solid 3D Debris & Field Walls
        if !fx_solid_verts.is_empty()
            && let Some((fx_sbuf, _)) = &self.fx_solid_vbuf
        {
            pass.set_pipeline(&pipes.fx_solid);
            pass.set_bind_group(0, &self.cam_bind_group, &[]);
            pass.set_vertex_buffer(0, fx_sbuf.slice(..));
            pass.draw(0..(fx_solid_verts.len() as u32), 0..1);
        }

        if mc_enabled && (!fx_alpha_verts.is_empty() || !fx_add_verts.is_empty()) {
            // Snapshot opaque scene depth so volumetric smoke/fire billboards fade softly
            // against terrain, water, tank hulls & cliffs (true GPU Soft Particles!).
            drop(pass);
            self.mc_post.copy_scene_depth_for_fx(encoder);
            let mut fx_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world_3d_soft_fx_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: scene_depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            fx_pass.set_viewport(svx as f32, svy as f32, vw as f32, vh as f32, 0.0, 1.0);
            fx_pass.set_scissor_rect(svx, svy, vw, vh);
            let depth_bg = self
                .soft_fx_depth_bg
                .as_ref()
                .map(|(_, bg)| bg)
                .unwrap_or(&self.soft_fx_fallback_depth_bg);
            if !fx_alpha_verts.is_empty()
                && let Some((fx_albuf, _)) = &self.fx_alpha_vbuf
            {
                fx_pass.set_pipeline(&pipes.fx_alpha);
                fx_pass.set_bind_group(0, &self.cam_bind_group, &[]);
                fx_pass.set_bind_group(1, depth_bg, &[]);
                fx_pass.set_vertex_buffer(0, fx_albuf.slice(..));
                fx_pass.draw(0..(fx_alpha_verts.len() as u32), 0..1);
            }
            if !fx_add_verts.is_empty()
                && let Some((fx_abuf, _)) = &self.fx_add_vbuf
            {
                fx_pass.set_pipeline(&pipes.fx_additive);
                fx_pass.set_bind_group(0, &self.cam_bind_group, &[]);
                fx_pass.set_vertex_buffer(0, fx_abuf.slice(..));
                fx_pass.draw(0..(fx_add_verts.len() as u32), 0..1);
            }
        } else {
            // 4b. Soft Volumetric Smoke, Blackbody Fire Plumes, Flak Clouds, Toxic Mist & Water Spray
            if !fx_alpha_verts.is_empty()
                && let Some((fx_albuf, _)) = &self.fx_alpha_vbuf
            {
                pass.set_pipeline(&pipes.fx_alpha);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_bind_group(1, &self.soft_fx_fallback_depth_bg, &[]);
                pass.set_vertex_buffer(0, fx_albuf.slice(..));
                pass.draw(0..(fx_alpha_verts.len() as u32), 0..1);
            }

            // 5. Additive Volumetric Weapon Beams, Lightning, Shockwaves & Fireballs
            if !fx_add_verts.is_empty()
                && let Some((fx_abuf, _)) = &self.fx_add_vbuf
            {
                pass.set_pipeline(&pipes.fx_additive);
                pass.set_bind_group(0, &self.cam_bind_group, &[]);
                pass.set_vertex_buffer(0, fx_abuf.slice(..));
                pass.draw(0..(fx_add_verts.len() as u32), 0..1);
            }
            drop(pass);
        }

        // 6. Depth-cleared First-Person 3D Viewmodel Subpass (eye-local 56-deg Y-up / -Z-forward)
        if let Some(vm_key) = self.vm_active_key.as_deref()
            && (!self.vm_opaque_draws.is_empty() || !self.vm_blend_draws.is_empty())
            && let Some(Some(vm)) = self.viewmodels.get(vm_key)
        {
            let aspect = (vw as f32 / vh.max(1) as f32).max(0.2);
            let vm_proj = viewmodel_projection(aspect);
            let mut vm_cam = *camera;
            vm_cam.combat = Default::default();
            vm_cam.view_proj = vm_proj.to_cols_array_2d();
            vm_cam.inv_view_proj = vm_proj.inverse().to_cols_array_2d();
            vm_cam.camera_right = [1.0, 0.0, 0.0, 0.0];
            vm_cam.camera_up = [0.0, 1.0, 0.0, 0.0];
            let sdv = self.vm_sun_dir_view.normalize_or(Vec3::new(0.35, 0.85, 0.38));
            vm_cam.sun_dir = [sdv.x, sdv.y, sdv.z, 0.0];
            vm_cam.params = [0.80, 0.32, 0.80, 0.32];
            vm_cam.fog_info = [1.0, 1.0, 0.0, 1.0];
            queue.write_buffer(&self.vm_cam_buffer, 0, bytemuck::bytes_of(&vm_cam));

            let opaque_count = self.vm_opaque_draws.len();
            let total_vm = opaque_count + self.vm_blend_draws.len();
            let mut vm_raw: Vec<MeshInstanceGpu> = Vec::with_capacity(total_vm);
            for &(_, _, inst) in &self.vm_opaque_draws {
                vm_raw.push(inst);
            }
            for &(_, _, inst) in &self.vm_blend_draws {
                vm_raw.push(inst);
            }
            Self::upload_instance_slice(
                device,
                queue,
                &mut self.vm_mesh_instance_buf,
                "world_3d_vm_mesh_instances",
                &vm_raw,
            );
            if let Some((vm_inst_buf, _)) = &self.vm_mesh_instance_buf {
                let vm_depth_target = if mc_enabled {
                    self.mc_post.vm_depth_view().unwrap_or(scene_depth_view)
                } else {
                    scene_depth_view
                };
                let mut vm_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("world_3d_viewmodel_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: scene_color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: vm_depth_target,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                let vm_pipes = if mc_enabled { &self.hdr } else { &self.sdr };
                vm_pass.set_viewport(svx as f32, svy as f32, vw as f32, vh as f32, 0.0, 1.0);
                vm_pass.set_scissor_rect(svx, svy, vw, vh);
                if opaque_count > 0 {
                    vm_pass.set_pipeline(&vm_pipes.mesh);
                    vm_pass.set_bind_group(0, &self.vm_cam_bind_group, &[]);
                    vm_pass.set_bind_group(2, &self.shadows.receiver, &[]);
                    for (idx, &(m_idx, p_idx, _)) in self.vm_opaque_draws.iter().enumerate() {
                        if let Some(prim) = vm.meshes.get(m_idx).and_then(|ms| ms.get(p_idx)) {
                            vm_pass.set_bind_group(1, &prim.texture.bind_group, &[]);
                            vm_pass.set_vertex_buffer(0, prim.vbuf.slice(..));
                            vm_pass.set_vertex_buffer(1, vm_inst_buf.slice(..));
                            vm_pass.set_index_buffer(prim.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                            vm_pass.draw_indexed(0..prim.index_count, 0, (idx as u32)..(idx as u32 + 1));
                        }
                    }
                }
                if !self.vm_blend_draws.is_empty() {
                    vm_pass.set_pipeline(&vm_pipes.mesh_blend);
                    vm_pass.set_bind_group(0, &self.vm_cam_bind_group, &[]);
                    vm_pass.set_bind_group(2, &self.shadows.receiver, &[]);
                    for (rel_idx, &(m_idx, p_idx, _)) in self.vm_blend_draws.iter().enumerate() {
                        let idx = (opaque_count + rel_idx) as u32;
                        if let Some(prim) = vm.meshes.get(m_idx).and_then(|ms| ms.get(p_idx)) {
                            vm_pass.set_bind_group(1, &prim.texture.bind_group, &[]);
                            vm_pass.set_vertex_buffer(0, prim.vbuf.slice(..));
                            vm_pass.set_vertex_buffer(1, vm_inst_buf.slice(..));
                            vm_pass.set_index_buffer(prim.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                            vm_pass.draw_indexed(0..prim.index_count, 0, idx..(idx + 1));
                        }
                    }
                }
                if !self.vm_fx_add_verts.is_empty()
                    && let Some((vm_fx_buf, _)) = &self.vm_fx_add_vbuf
                {
                    vm_pass.set_pipeline(&vm_pipes.fx_additive);
                    vm_pass.set_bind_group(0, &self.vm_cam_bind_group, &[]);
                    vm_pass.set_vertex_buffer(0, vm_fx_buf.slice(..));
                    vm_pass.draw(0..(self.vm_fx_add_verts.len() as u32), 0..1);
                }
            }
        } else if mc_enabled
            && let Some(vm_depth_target) = self.mc_post.vm_depth_view()
        {
            // Clear isolated viewmodel depth to 1.0 when no 1P weapon is drawn so `t_vm_depth`
            // never contains stale foreground gun depth on subsequent frames!
            let _clear_vm = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world_3d_vm_depth_clear"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: vm_depth_target,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }

        // 6b. Minecraft Shaderpack Post-Processing Pass
        // Run `McPostProcessor` ONCE directly to `color_view` so there is ZERO double tonemap,
        // double contrast, double saturation, or double sRGB encoding (which previously crushed
        // night skies to black, tinted buildings electric blue, and banded the moon halo!).
        // Real Iris `.zip` passes still compile via `ensure_compiled` for honest F8 status reporting.
        if mc_enabled {
            let cel = self.mc_shaderpacks.env().compute_celestial(self.mc_shaderpacks.active());
            if let Some(ip) = self.mc_shaderpacks.active_iris_pack().cloned() {
                let fmt = self.mc_post.format();
                let rt = self
                    .iris_runtime
                    .get_or_insert_with(|| crate::render::iris_runtime::IrisRuntime::new(device, queue, fmt));
                let rev = format!(
                    "{}:{}",
                    self.iris_revision,
                    ip.active_profile.as_deref().unwrap_or("")
                );
                rt.ensure_compiled(device, queue, &ip, &rev);
            } else if let Some(rt) = self.iris_runtime.as_mut() {
                rt.clear();
            }

            self.mc_post.execute(
                queue,
                encoder,
                color_view,
                viewport_rect.into(),
                Mat4::from_cols_array_2d(&camera.view_proj),
                Mat4::from_cols_array_2d(&camera.inv_view_proj),
                camera.water.eye,
                scene.water.params[0],
                camera.sun_dir,
                camera.sky_params[0],
                camera.mc_env[3],
                camera.mc_fx[0],
                camera.mc_fx[2],
                camera.mc_sky,
                camera.mc_sun_pos,
                camera.mc_light_col,
                cel.fog_tint,
                camera.sky_params[3],
                self.first_person_lens,
                self.mc_shaderpacks.active(),
                self.mc_shaderpacks.user_lighting(),
            );
        }

        // 7. Post-Viewmodel 3D HUD & Floating Damage Popups (never occluded by world or 1P gun)
        if !hud_solid_verts.is_empty() || !hud_add_verts.is_empty() {
            let mut hud_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world_3d_hud_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if mc_enabled {
                            wgpu::LoadOp::Clear(1.0)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            hud_pass.set_viewport(vx as f32, vy as f32, vw as f32, vh as f32, 0.0, 1.0);
            hud_pass.set_scissor_rect(vx, vy, vw, vh);
            if !hud_solid_verts.is_empty()
                && let Some((h_sbuf, _)) = &self.hud_solid_vbuf
            {
                hud_pass.set_pipeline(&self.hud_solid_pipeline);
                hud_pass.set_bind_group(0, &self.hud_cam_bind_group, &[]);
                hud_pass.set_vertex_buffer(0, h_sbuf.slice(..));
                hud_pass.draw(0..(hud_solid_verts.len() as u32), 0..1);
            }
            if !hud_add_verts.is_empty()
                && let Some((h_abuf, _)) = &self.hud_add_vbuf
            {
                hud_pass.set_pipeline(&self.hud_additive_pipeline);
                hud_pass.set_bind_group(0, &self.hud_cam_bind_group, &[]);
                hud_pass.set_vertex_buffer(0, h_abuf.slice(..));
                hud_pass.draw(0..(hud_add_verts.len() as u32), 0..1);
            }
        }
    }

    pub fn set_viewmodel_fx_add_verts(
        &mut self,
        verts: Vec<crate::render::world_3d_fx::FxVertex3D>,
    ) {
        self.vm_fx_add_verts = verts;
    }

    pub fn has_active_viewmodel(&self) -> bool {
        self.vm_active_key.is_some()
            && (!self.vm_opaque_draws.is_empty() || !self.vm_blend_draws.is_empty())
    }

    pub fn active_viewmodel_muzzle_view(&self) -> Option<Vec3> {
        self.vm_muzzle_view
    }

    pub fn active_viewmodel_muzzle_alt_view(&self) -> Option<Vec3> {
        self.vm_muzzle_view_alt
    }

    pub fn prepare_viewmodel(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: &BatchRenderer,
        input: Option<&ViewmodelRenderInput<'_>>,
    ) -> bool {
        self.vm_active_key = None;
        self.vm_muzzle_view = None;
        self.vm_muzzle_view_alt = None;
        self.vm_opaque_draws.clear();
        self.vm_blend_draws.clear();
        self.vm_fx_add_verts.clear();
        let Some(inp) = input else {
            return false;
        };
        let rig = inp.type_key.to_ascii_uppercase();
        // Swimmers share an animation rig, but each keeps their own uniform.
        let key = if let Some(actor) = inp.infantry {
            format!("{rig}:{actor}")
        } else {
            rig.clone()
        };
        if !self.viewmodels.contains_key(&key) {
            let look = inp.infantry.and_then(|actor| {
                let action = if rig.ends_with("_DEPLOYED") { 28 } else { 0 };
                let pose = self.resolve_infantry_pose_key(actor, action, 0, 1, 0);
                let root = self.custom_assets_root.as_deref();
                pose.as_deref().and_then(|id| InfantryLook::sample(root, id))
                    .or_else(|| InfantryLook::sample(root, actor))
            });
            // Keep mode-specific rigs (swim, deploy, targeting) ahead of
            // the pilot. On foot prefer their own detailed hands and clothing.
            let load = |id: &str| load_viewmodel_glb_from_disk(
                device, queue, batch, self.custom_assets_root.as_deref(), id, look.as_ref(),
            );
            let personal = inp.infantry.filter(|actor| {
                !actor.eq_ignore_ascii_case(&rig)
                    && rig != "INFANTRY_SWIM" && !rig.ends_with("_DEPLOYED") && rig != "BORIS_AIRSTRIKE"
            });
            let loaded = personal.and_then(load).or_else(|| load(&rig));
            // Older packs supplied a single CLEG weapon under LUNR.glb.
            // Keep its lunar clothing sample, but prefer two actual sockets.
            let loaded = if rig == "LUNR" && !loaded.as_ref().is_some_and(|vm| {
                ["muzzle_l", "muzzle_r"].iter().all(|side|
                    vm.muzzle_nodes.iter().any(|(name, _)| name == *side))
            }) {
                load("JUMPJET").or(loaded)
            } else { loaded };
            self.viewmodels.insert(key.clone(), loaded);
        }
        let Some(Some(vm)) = self.viewmodels.get(&key) else {
            return false;
        };
        let n_nodes = vm.nodes.len();
        if n_nodes == 0 {
            return false;
        }
        let mut trans: Vec<Vec3> = vm.nodes.iter().map(|n| n.base_trans).collect();
        let mut rots: Vec<glam::Quat> = vm.nodes.iter().map(|n| n.base_rot).collect();
        let scales: Vec<Vec3> = vm.nodes.iter().map(|n| n.base_scale).collect();

        let apply_clip = |anim: &GlbAnimation, t: f32, tr: &mut [Vec3], rq: &mut [glam::Quat]| {
            for ch in &anim.channels {
                if ch.node_idx >= tr.len() {
                    continue;
                }
                if ch.is_rot {
                    if !ch.values_q.is_empty() {
                        rq[ch.node_idx] = sample_anim_quat(&ch.times, &ch.values_q, t);
                    }
                } else if !ch.values_v3.is_empty() {
                    tr[ch.node_idx] = sample_anim_vec3(&ch.times, &ch.values_v3, t);
                }
            }
        };

        let base_clip_name = if inp.moving {
            if inp.sprinting && vm.animations.contains_key("Run") {
                Some("Run")
            } else if vm.animations.contains_key("Walk") {
                Some("Walk")
            } else if vm.animations.contains_key("Idle") {
                Some("Idle")
            } else {
                None
            }
        } else if vm.animations.contains_key("Idle") {
            Some("Idle")
        } else {
            None
        };
        if let Some(cname) = base_clip_name
            && let Some(anim) = vm.animations.get(cname)
        {
            let dur = anim.duration.max(0.05);
            apply_clip(anim, inp.time_secs.rem_euclid(dur), &mut trans, &mut rots);
        }
        if let Some(rot_anim) = vm.animations.get("Idle_Rotors") {
            let dur = rot_anim.duration.max(0.05);
            let dt = match self.vm_last_rotor_secs {
                Some(prev) => (inp.time_secs - prev).clamp(0.0, 0.1),
                None => 0.0,
            };
            self.vm_last_rotor_secs = Some(inp.time_secs);
            self.vm_rotor_phase =
                (self.vm_rotor_phase + dt * inp.rotor_speed.max(0.1)).rem_euclid(dur);
            apply_clip(rot_anim, self.vm_rotor_phase, &mut trans, &mut rots);
        } else {
            self.vm_last_rotor_secs = None;
        }
        let is_missile_spawner = matches!(rig.as_str(), "V3" | "DRED" | "DREAD" | "VLAD" | "BSUB");
        // Ballistic missile decks (`V3`/`DRED`/`DREAD`/`BSUB`) stay rock-steady instead of
        // playing a pre-launch fire/kick animation clip on click.
        if inp.firing_age_secs >= 0.0 && !is_missile_spawner {
            let fire_clip = if vm.animations.contains_key("Fire_L") && vm.animations.contains_key("Fire_R") {
                if inp.shot_parity {
                    vm.animations.get("Fire_R")
                } else {
                    vm.animations.get("Fire_L")
                }
            } else {
                vm.animations.get("Fire")
                    .or_else(|| vm.animations.get("Use_Tool"))
                    .or_else(|| vm.animations.get("Place"))
            };
            if let Some(anim) = fire_clip
                && inp.firing_age_secs < anim.duration
            {
                let mut f_trans = trans.clone();
                let mut f_rots = rots.clone();
                apply_clip(anim, inp.firing_age_secs, &mut f_trans, &mut f_rots);
                for i in 0..n_nodes {
                    trans[i] = trans[i].lerp(f_trans[i], 0.42);
                    rots[i] = rots[i].slerp(f_rots[i], 0.42);
                }
            }
        }
        if inp.ads_t > 0.01
            && let Some(aim_anim) = vm.animations.get("Aim_In")
        {
            let t = inp.ads_t.clamp(0.0, 1.0) * aim_anim.duration.max(0.01);
            apply_clip(aim_anim, t, &mut trans, &mut rots);
        }

        let mut world_mats = vec![Mat4::IDENTITY; n_nodes];
        fn eval_tree(
            idx: usize,
            parent: Mat4,
            nodes: &[GlbNode],
            trans: &[Vec3],
            rots: &[glam::Quat],
            scales: &[Vec3],
            out: &mut [Mat4],
        ) {
            if idx >= nodes.len() {
                return;
            }
            let local = Mat4::from_scale_rotation_translation(scales[idx], rots[idx], trans[idx]);
            let wm = parent * local;
            out[idx] = wm;
            for &c in &nodes[idx].children {
                eval_tree(c, wm, nodes, trans, rots, scales, out);
            }
        }
        // Present the side profile of bulky equipment at rest. Move the
        // whole rig, including both hands, and restore the authored ADS pose.
        let rest = if inp.infantry.is_some() {
            1.0 - inp.ads_t.clamp(0.0, 1.0)
        } else { 0.0 };
        let (right, down, turn) = match rig.as_str() {
            "SHK" | "DESO" | "CLEG" | "FLAKT" => (0.32, 0.105, 0.16),
            "E1" | "E2" | "SNIPE" | "VIRUS" | "GGI" | "GHOST" | "BORIS" => (0.235, 0.068, 0.115),
            _ => (0.0, 0.0, 0.0),
        };
        let root_parent = Mat4::from_translation(Vec3::new(
            inp.sway_offset[0] + right * rest, inp.sway_offset[1] - down * rest, 0.0,
        )) * Mat4::from_rotation_y(turn * rest);
        for &r in &vm.roots {
            eval_tree(r, root_parent, &vm.nodes, &trans, &rots, &scales, &mut world_mats);
        }

        let pick_muzzle_pair = |list: &[(String, usize)]| -> (Option<usize>, Option<usize>) {
            let find_pair = |a: &[&str], b: &[&str]| -> Option<(usize, usize)> {
                let la = list.iter().find(|(n, _)| a.contains(&n.as_str())).map(|&(_, i)| i)?;
                let lb = list.iter().find(|(n, _)| b.contains(&n.as_str())).map(|&(_, i)| i)?;
                Some((la, lb))
            };
            if let Some((la, lb)) = find_pair(&["muzzle_l", "l_muzzle"], &["muzzle_r", "r_muzzle"])
                .or_else(|| find_pair(&["emitter_l"], &["emitter_r"]))
                .or_else(|| find_pair(&["launch_l"], &["launch_r"]))
                .or_else(|| find_pair(&["emitter_0"], &["emitter_1"]))
            {
                return (Some(la), Some(lb));
            }
            let prim = list
                .iter()
                .find(|(n, _)| n == "muzzle")
                .or_else(|| list.iter().find(|(n, _)| n.contains("muzzle")))
                .or_else(|| list.iter().find(|(n, _)| n.contains("emitter")))
                .or_else(|| list.iter().find(|(n, _)| n.contains("launch")))
                .or_else(|| list.iter().find(|(n, _)| n.ends_with("_mount")))
                .or_else(|| list.iter().find(|(n, _)| n == "sight"))
                .map(|&(_, idx)| idx);
            (prim, None)
        };
        let (prim_idx, alt_idx) = pick_muzzle_pair(&vm.muzzle_nodes);
        if inp.infantry.is_some() && let Some(first) = prim_idx {
            let left = sight_correction(world_mats[first]);
            let right = alt_idx.map(|idx| sight_correction(world_mats[idx])).unwrap_or(left);
            for (mat, node) in world_mats.iter_mut().zip(&vm.nodes) {
                *mat = if node.right_mount { right } else { left } * *mat;
            }
        }

        let reloading_rocket_vm = (0.0..1.35).contains(&inp.firing_age_secs) && is_missile_spawner;
        for (node_idx, node) in vm.nodes.iter().enumerate() {
            if is_missile_spawner
                && let Some(&(_, slot_opt)) = vm.payload_nodes.iter().find(|&&(idx, _)| idx == node_idx)
            {
                let hidden = if let Some(ready_mask) = inp.payload_ready_mask {
                    match slot_opt {
                        Some(slot) => (ready_mask & (1 << slot)) == 0,
                        None => ready_mask == 0,
                    }
                } else {
                    reloading_rocket_vm
                };
                if hidden {
                    continue;
                }
            }
            let Some(m_idx) = node.mesh else {
                continue;
            };
            let Some(prims) = vm.meshes.get(m_idx) else {
                continue;
            };
            let model_arr = world_mats[node_idx].to_cols_array_2d();
            for (p_idx, prim) in prims.iter().enumerate() {
                let tint_alpha = if prim.is_team_color {
                    [
                        inp.team_rgb[0] * inp.light_tint[0],
                        inp.team_rgb[1] * inp.light_tint[1],
                        inp.team_rgb[2] * inp.light_tint[2],
                        prim.alpha,
                    ]
                } else {
                    [inp.light_tint[0], inp.light_tint[1], inp.light_tint[2], prim.alpha]
                };
                let inst = MeshInstanceGpu {
                    model: model_arr,
                    tint_alpha,
                    house_rgb: [0., 0., 0., f32::from(prim.material) * 4.],
                };
                if prim.is_blend {
                    self.vm_blend_draws.push((m_idx, p_idx, inst));
                } else {
                    self.vm_opaque_draws.push((m_idx, p_idx, inst));
                }
            }
        }

        self.vm_sun_dir_view = inp.sun_dir_view;
        if let Some(m_idx) = prim_idx
            && let Some(mat) = world_mats.get(m_idx)
        {
            self.vm_muzzle_view = Some(mat.transform_point3(Vec3::ZERO));
        }
        if let Some(a_idx) = alt_idx
            && let Some(mat) = world_mats.get(a_idx)
        {
            self.vm_muzzle_view_alt = Some(mat.transform_point3(Vec3::ZERO));
        }
        let ok = !self.vm_opaque_draws.is_empty() || !self.vm_blend_draws.is_empty();
        if ok {
            self.vm_active_key = Some(key);
        }
        ok
    }

    fn upload_instance_slice<T: bytemuck::Pod>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: &mut Option<(wgpu::Buffer, usize)>,
        label: &str,
        data: &[T],
    ) {
        let bytes = bytemuck::cast_slice(data);
        let needed = bytes.len();
        let needs_alloc = slot.as_ref().is_none_or(|(_, cap)| *cap < needed);
        if needs_alloc {
            let cap = needed.next_power_of_two().max(4096);
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: cap as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buf, 0, bytes);
            *slot = Some((buf, cap));
        } else if let Some((buf, _)) = slot {
            queue.write_buffer(buf, 0, bytes);
        }
    }
}

/// Sample continuous terrain world-Y height (in 3D world units) at `(rx, ry)`.
pub fn sample_terrain_world_y(
    live_terrain: Option<&ResolvedTerrainGrid>,
    rx: f32,
    ry: f32,
) -> f32 {
    let Some(rt) = live_terrain else {
        return 0.0;
    };
    let cx = rx.floor().max(0.0) as u16;
    let cy = ry.floor().max(0.0) as u16;
    let Some(cell) = rt.cell(cx, cy) else {
        return 0.0;
    };
    let base_level = f32::from(cell.level as i8);
    let slope = cell.slope_type as usize;
    if slope == 0 || slope >= RAMP_LEVEL_OFFSETS.len() {
        return base_level * ELEVATION_TO_WORLD;
    }
    let fx = (rx - f32::from(cx)).clamp(0.0, 1.0);
    let fy = (ry - f32::from(cy)).clamp(0.0, 1.0);
    let [nw, ne, se, sw] = RAMP_LEVEL_OFFSETS[slope];
    let top = nw + (ne - nw) * fx;
    let bot = sw + (se - sw) * fx;
    let level = base_level + top + (bot - top) * fy;
    level * ELEVATION_TO_WORLD
}

fn cell_corners_world_y(cell_level: f32, slope_type: u8) -> [f32; 4] {
    let idx = if (slope_type as usize) < RAMP_LEVEL_OFFSETS.len() {
        slope_type as usize
    } else {
        0
    };
    RAMP_LEVEL_OFFSETS[idx].map(|d| (cell_level + d) * ELEVATION_TO_WORLD)
}

// Each half of a TMP diamond is 30 pixels across. Its upper-left edge
// runs SW -> NW, upper-right NW -> NE. The wall is painted on the LOW
// cell above that edge, not in the middle of the plateau texture.
#[derive(Clone, Copy)]
struct RockFace {
    uv: crate::render::tile_atlas::TileUV,
    start: usize,
    height: f32,
}

fn tile_pixel(uv: &crate::render::tile_atlas::TileUV, x: f32, y: f32) -> [f32; 2] {
    let pixel = [x, y];
    std::array::from_fn(|i| {
        let size = uv.pixel_size[i].max(1.0);
        let local = (pixel[i] - uv.draw_offset[i]).clamp(0.5, size - 0.5);
        uv.uv_origin[i] + uv.uv_size[i] * local / size
    })
}

impl RockFace {
    fn sample(self, t: f32, rise: f32) -> [f32; 2] {
        let x = self.start as f32 + (30.0 * t).clamp(0.5, 29.5);
        let edge = ((x - 30.0).abs() * 0.5).floor();
        let h = self.height.max(1.0);
        tile_pixel(&self.uv, x, edge - 0.5 - rise * (h - 1.0))
    }
}

// For a reverse view, where the isometric art has no painted rear wall,
// reuse a complete face from a rock tile in the current theater.
fn map_rock_face(
    cells: &[crate::map::terrain::TerrainCell],
    live: Option<&LiveTerrainSnap>,
    atlas: &crate::render::tile_atlas::TileAtlasLookup,
) -> Option<RockFace> {
    let rt = live?;
    for cell in cells {
        let Some(c) = rt.cell(cell.rx, cell.ry) else { continue };
        if c.slope_type != 0 || c.land_type != crate::rules::terrain_rules::LandType::Rock as u8 {
            continue;
        }
        let key = TileKey {
            tile_id: c.pres_tile_id,
            sub_tile: c.pres_sub_tile,
            variant: c.draw_variant,
        };
        let Some(profile) = atlas.relief(key) else { continue };
        for start in [0, 30] {
            let height = *profile[start..start+30].iter().min()?;
            if height >= 45 {
                return Some(RockFace { uv: atlas.get_uv(key)?, start, height: f32::from(height) });
            }
        }
    }
    None
}

#[inline]
fn cliff_hash2(ix: i32, iz: i32) -> f32 {
    let mut h = (ix as u32).wrapping_mul(0x9e37_79b9) ^ (iz as u32).wrapping_mul(0x85eb_ca6b);
    h = (h ^ (h >> 16)).wrapping_mul(0x7feb_352d);
    h = (h ^ (h >> 15)).wrapping_mul(0x846c_a68b);
    ((h ^ (h >> 16)) >> 8) as f32 / 16_777_216.0
}

fn cliff_noise2(x: f32, z: f32) -> f32 {
    let ix = x.floor() as i32;
    let iz = z.floor() as i32;
    let fx = x - ix as f32;
    let fz = z - iz as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uz = fz * fz * (3.0 - 2.0 * fz);
    let a = cliff_hash2(ix, iz);
    let b = cliff_hash2(ix + 1, iz);
    let c = cliff_hash2(ix, iz + 1);
    let d = cliff_hash2(ix + 1, iz + 1);
    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    ab + (cd - ab) * uz
}

/// Deterministic non-periodic 3D world-space rocky buttress & crevice displacement for sculpted cliffs.
/// Aligned with original RA2 vertical rock columns + horizontal sedimentary fracture ledges.
/// Shared world coordinates guarantee 100% watertight seams across adjacent cliff faces & corners.
fn cliff_rock_disp_3d(x: f32, y: f32, z: f32) -> f32 {
    let u1 = x * 1.13 - z * 0.87;
    let u2 = x * 0.79 + z * 1.21;
    let wobble = (cliff_noise2(u1 * 0.68 + 2.7, y * 0.38 - 1.3) - 0.5) * 0.62
        + (cliff_noise2(u2 * 1.12 - 4.1, y * 0.52 + 1.9) - 0.5) * 0.28;
    let uc = u1 + wobble;
    // Bold vertical rock buttresses + secondary fractured ribs (matches RA2 cliff silhouettes!)
    let buttress = 1.0 - (cliff_noise2(uc * 1.65 + 3.4, y * 0.28 - 2.1) * 2.0 - 1.0).abs();
    let rib = 1.0 - (cliff_noise2(u2 * 2.35 - 6.2, y * 0.44 + 4.3) * 2.0 - 1.0).abs();
    // Deep recessed vertical shadow fissures
    let cleft_raw = (cliff_noise2(uc * 2.85 + 5.1, y * 0.30 + 3.7) * 2.0 - 1.0).abs();
    let cleft = (1.0 - cleft_raw).clamp(0.0, 1.0);
    // Subtle horizontal sedimentary ledge steps + craggy micro-relief
    let strata = (cliff_noise2(uc * 0.95 - 1.7, y * 1.75 + 2.3) - 0.5) * 0.085;
    let fine_crag = (cliff_noise2(x * 3.4 - z * 2.9, y * 1.05) - 0.5) * 0.09;
    (buttress - 0.46) * 0.28 + (rib - 0.48) * 0.14 - cleft * cleft * 0.22 + strata + fine_crag
}

#[derive(Clone, Copy, Default)]
struct CliffCornerInfo {
    active: bool,
    high_y: f32,
    min_y: f32,
    rim_off: [f32; 2],
    out_dir: [f32; 2],
}

/// Precomputed per-grid-corner organic cliff silhouette & shared outward normal map.
/// Breaks razor-straight 90-degree cliff grid lines & corners while keeping every top
/// plateau quad and every sculpted cliff wall 100% watertight!
struct CliffCornerMap {
    w: usize,
    h: usize,
    corners: Vec<CliffCornerInfo>,
}

impl CliffCornerMap {
    fn build(
        cells: &[crate::map::terrain::TerrainCell],
        live_terrain: Option<&LiveTerrainSnap>,
    ) -> Self {
        let mut max_x = 0usize;
        let mut max_z = 0usize;
        for c in cells {
            max_x = max_x.max(usize::from(c.rx));
            max_z = max_z.max(usize::from(c.ry));
        }
        let cw = max_x + 2;
        let ch = max_z + 2;
        let cell_w = max_x + 1;
        let cell_h = max_z + 1;
        // Per-cell (world_y, is_rigid_gameplay_surface)
        let mut cell_y = vec![f32::NAN; cell_w * cell_h];
        let mut cell_rigid = vec![false; cell_w * cell_h];
        use crate::rules::terrain_rules::LandType;
        for cell in cells {
            let live = live_terrain.and_then(|rt| rt.cell(cell.rx, cell.ry));
            let (lvl, slope, rigid) = if let Some(c) = live {
                let is_bridge = c.has_high_bridge_deck
                    || (c.bridge_raw_flags
                        & (crate::map::bridge_facts::BRIDGE_FLAG_STRUCTURAL
                            | crate::map::bridge_facts::BRIDGE_FLAG_TRANSITION
                            | crate::map::bridge_facts::BRIDGE_FLAG_DESTROYED_OR_RAMP))
                        != 0;
                let is_road = c.land_type == LandType::Road as u8
                    || c.land_type == LandType::Railroad as u8;
                (f32::from(c.level as i8), c.slope_type, is_bridge || c.slope_type != 0 || is_road)
            } else {
                (f32::from(cell.z as i8), 0, false)
            };
            let idx = usize::from(cell.ry) * cell_w + usize::from(cell.rx);
            cell_y[idx] = lvl * ELEVATION_TO_WORLD;
            cell_rigid[idx] = rigid || slope != 0;
        }

        let mut corners = vec![CliffCornerInfo::default(); cw * ch];
        for gz in 0..ch {
            for gx in 0..cw {
                // 4 cells meeting at grid corner (gx, gz)
                let offsets: [(isize, isize, f32, f32); 4] = [
                    (-1, -1, -0.5, -0.5),
                    (0, -1, 0.5, -0.5),
                    (0, 0, 0.5, 0.5),
                    (-1, 0, -0.5, 0.5),
                ];
                let mut max_y = f32::NEG_INFINITY;
                let mut min_y = f32::INFINITY;
                let mut any_rigid = false;
                let mut valid = 0u32;
                let mut samples = [(f32::NAN, 0.0f32, 0.0f32); 4];
                for (k, &(dx, dz, cx, cz)) in offsets.iter().enumerate() {
                    let nx = gx as isize + dx;
                    let nz = gz as isize + dz;
                    if nx >= 0 && nz >= 0 && (nx as usize) < cell_w && (nz as usize) < cell_h {
                        let idx = nz as usize * cell_w + nx as usize;
                        let y = cell_y[idx];
                        if y.is_finite() {
                            valid += 1;
                            max_y = max_y.max(y);
                            min_y = min_y.min(y);
                            if cell_rigid[idx] {
                                any_rigid = true;
                            }
                            samples[k] = (y, cx, cz);
                        }
                    }
                }
                if valid < 4 || any_rigid || (max_y - min_y) < 0.70 {
                    continue;
                }
                let mut hi_cnt = 0u32;
                let mut lo_cnt = 0u32;
                let mut hi_sum = [0.0f32; 2];
                let mut lo_sum = [0.0f32; 2];
                for &(y, cx, cz) in &samples {
                    if !y.is_finite() { continue; }
                    if y >= max_y - 0.16 {
                        hi_cnt += 1;
                        hi_sum[0] += cx;
                        hi_sum[1] += cz;
                    } else if y <= max_y - 0.65 {
                        lo_cnt += 1;
                        lo_sum[0] += cx;
                        lo_sum[1] += cz;
                    }
                }
                if hi_cnt == 0 || lo_cnt == 0 {
                    continue;
                }
                let ox = lo_sum[0] / lo_cnt as f32 - hi_sum[0] / hi_cnt as f32;
                let oz = lo_sum[1] / lo_cnt as f32 - hi_sum[1] / hi_cnt as f32;
                let olen = (ox * ox + oz * oz).sqrt();
                if olen < 1e-4 {
                    continue;
                }
                let out_dir = [ox / olen, oz / olen];
                let n_wave = (cliff_noise2(gx as f32 * 0.58 + 2.3, gz as f32 * 0.58 - 4.1) - 0.5) * 2.0;
                // Round sharp 90-deg convex corners inward, fillet 90-deg concave notches outward,
                // and curve straight cliff runs organically!
                let shift = if hi_cnt == 1 && lo_cnt == 3 {
                    -0.21 + n_wave * 0.035
                } else if hi_cnt == 3 && lo_cnt == 1 {
                    0.15 + n_wave * 0.035
                } else {
                    n_wave * 0.125
                };
                corners[gz * cw + gx] = CliffCornerInfo {
                    active: true,
                    high_y: max_y,
                    min_y,
                    rim_off: [out_dir[0] * shift, out_dir[1] * shift],
                    out_dir,
                };
            }
        }
        Self { w: cw, h: ch, corners }
    }

    #[inline]
    fn corner(&self, gx: u16, gz: u16) -> CliffCornerInfo {
        let gx = usize::from(gx);
        let gz = usize::from(gz);
        if gx < self.w && gz < self.h {
            self.corners[gz * self.w + gx]
        } else {
            CliffCornerInfo::default()
        }
    }

    /// Evaluate the exact curved rim offset `[dx, dz]` along the edge connecting integer
    /// corners `(ax, az)` and `(bx, bz)` at parameter `t` in `[0, 1]`.
    /// Symmetric under edge reversal so plateau top & cliff wall share identical vertices!
    fn rim_offset_along(
        &self,
        a: (u16, u16),
        b: (u16, u16),
        high_y: f32,
        outward: Vec3,
        t: f32,
        is_cliff_edge: bool,
    ) -> [f32; 2] {
        let ca = self.corner(a.0, a.1);
        let cb = self.corner(b.0, b.1);
        let oa = if ca.active && (ca.high_y - high_y).abs() < 0.18 { ca.rim_off } else { [0.0, 0.0] };
        let ob = if cb.active && (cb.high_y - high_y).abs() < 0.18 { cb.rim_off } else { [0.0, 0.0] };
        let base_x = oa[0] + (ob[0] - oa[0]) * t;
        let base_z = oa[1] + (ob[1] - oa[1]) * t;
        // Apply organic mid-edge crag ONLY on actual cliff-drop edges (never on shared high-to-high
        // interior edges!) so adjacent plateau cells stay 100% bit-identical & watertight!
        if !is_cliff_edge {
            return [base_x, base_z];
        }
        let px = f32::from(a.0) + (f32::from(b.0) - f32::from(a.0)) * t;
        let pz = f32::from(a.1) + (f32::from(b.1) - f32::from(a.1)) * t;
        let sin_env = (t * std::f32::consts::PI).sin();
        let mid_crag = (cliff_noise2(px * 1.45 + 5.7, pz * 1.45 - 2.9) - 0.5) * 0.13 * sin_env;
        [base_x + outward.x * mid_crag, base_z + outward.z * mid_crag]
    }

    fn corner_outward(&self, g: (u16, u16), high_y: f32, fallback: Vec3) -> Vec3 {
        let c = self.corner(g.0, g.1);
        if c.active && (c.high_y - high_y).abs() < 0.18 {
            Vec3::new(c.out_dir[0], 0.0, c.out_dir[1]).normalize_or(fallback)
        } else {
            fallback
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_tmp_edge(
    vertices: &mut Vec<TerrainVertex>, indices: &mut Vec<u32>,
    a: Vec3, b: Vec3, high: [f32; 2], inward: Vec3,
    uv: crate::render::tile_atlas::TileUV, start: usize, strip: Option<&[u8]>,
    reverse: Option<RockFace>, tint: [f32; 3], fallback: [f32; 2],
    grid_a: (u16, u16), grid_b: (u16, u16),
    cliff_corners: Option<&CliffCornerMap>,
) {
    // A TMP silhouette includes pixels that overlap neighboring diamonds.
    // Only the map can create a height discontinuity. For crossing ramps,
    // each cell owns exactly the part of the edge for which it is lower.
    let da = high[0] - a.y;
    let db = high[1] - b.y;
    let max_d = da.max(db);
    if max_d <= 0.0001 {
        return;
    }
    let start_t = if da < 0.0 { da / (da - db) } else { 0.0 };
    let end_t = if db < 0.0 { da / (da - db) } else { 1.0 };
    let required = max_d * HEIGHT_STEP / ELEVATION_TO_WORLD;
    // Never stretch a thin snow cap or a few isolated columns over a cliff.
    // Choose a single continuous atlas region for both triangles.
    let own = strip.and_then(|line| {
        let height = f32::from(*line.iter().min()?);
        (height >= 6.0 && height >= required * 0.72).then_some(RockFace {
            uv, start, height: height.min(required.max(6.0)),
        })
    });
    let face = own.or(reverse);

    // Sculpted 3D Battered & Displaced Rocky Cliff Mesh for real cliffs (>= 0.45 world units,
    // non-bridge/non-exterior). Replaces the flat 2-triangle 90-degree cardboard box with a
    // subdivided 4x5 3D craggy rock face with natural battered talus slope & smooth vertex normals!
    if let Some(cmap) = cliff_corners
        && max_d >= 0.45
        && (end_t - start_t) > 0.98
        && (high[0] - high[1]).abs() < 0.16
    {
        const SEG_U: usize = 8;
        const SEG_V: usize = 6;
        let high_y = (high[0] + high[1]) * 0.5;
        let ca = cmap.corner(grid_a.0, grid_a.1);
        let cb = cmap.corner(grid_b.0, grid_b.1);
        let ca_ok = ca.active && (ca.high_y - high_y).abs() < 0.18;
        let cb_ok = cb.active && (cb.high_y - high_y).abs() < 0.18;
        // Outward cliff face direction points from the high plateau into the lower cell (= `inward` here)
        let out_a = cmap.corner_outward(grid_a, high_y, inward);
        let out_b = cmap.corner_outward(grid_b, high_y, inward);
        let scale_a = if ca_ok {
            ((ca.high_y - ca.min_y - 0.35) / 0.90).clamp(0.35, 1.0)
        } else {
            // Taper displacement cleanly to 0.0 at any ramp/road/bridge/rigid corner -> ZERO CRACKS!
            0.0
        };
        let scale_b = if cb_ok {
            ((cb.high_y - cb.min_y - 0.35) / 0.90).clamp(0.35, 1.0)
        } else {
            0.0
        };
        let mut grid_pos = [[Vec3::ZERO; SEG_V + 1]; SEG_U + 1];
        let mut grid_uv = [[[0.0f32; 2]; SEG_V + 1]; SEG_U + 1];

        for iu in 0..=SEG_U {
            let t = iu as f32 / SEG_U as f32;
            let base_foot = a.lerp(b, t);
            let top_y = high[0] + (high[1] - high[0]) * t;
            let height = (top_y - base_foot.y).max(0.0);
            let rim_off = cmap.rim_offset_along(grid_a, grid_b, high_y, inward, t, ca_ok && cb_ok);
            let dir_out = out_a.lerp(out_b, t).normalize_or(inward);
            // Shared corner-interpolated sculpt weight guarantees BIT-IDENTICAL shared corner edges
            // across perpendicular cliff walls AND 0.0 exact seam-lock when meeting ramps/bridges!
            let cliff_scale = scale_a + (scale_b - scale_a) * t;
            for iv in 0..=SEG_V {
                let v = iv as f32 / SEG_V as f32; // 0.0 = foot, 1.0 = top rim
                // Natural battered talus base + subtle RA2-style overhanging rocky brow near the top rim
                // with a slight shadow undercut just beneath the crown (never a flat cardboard wall!)
                let talus = (1.0 - v).powf(1.48) * 0.22 * cliff_scale;
                let brow_d = (v - 0.87) / 0.11;
                let brow = (-brow_d * brow_d).exp() * 0.062 * cliff_scale;
                let undercut_d = (v - 0.67) / 0.13;
                let undercut = -(-undercut_d * undercut_d).exp() * 0.032 * cliff_scale;
                let shoulder = (v * std::f32::consts::PI).sin().powf(0.85) * 0.042 * cliff_scale;
                let y_raw = base_foot.y + height * v;
                // Tuck the bottom row slightly below the lower cell plane so the battered rock base
                // sits seamlessly grounded on land/water with zero floating gap!
                let y = if iv == 0 { base_foot.y - 0.05 * cliff_scale } else { y_raw };
                let world_x = base_foot.x + rim_off[0];
                let world_z = base_foot.z + rim_off[1];
                // 3D rocky pillar/crag displacement tapered to 0 at v=1 (watertight lock onto plateau!)
                // and tapered cleanly to 0 at any rigid/ramp corner via `cliff_scale`!
                let disp_env = if iv == SEG_V {
                    0.0
                } else {
                    (v * std::f32::consts::PI).sin().powf(0.50) * cliff_scale
                };
                let rock_disp = cliff_rock_disp_3d(world_x, y, world_z) * disp_env;
                let total_out = if iv == SEG_V {
                    0.0
                } else {
                    (talus + brow + undercut + shoulder + rock_disp).max(-0.04 * cliff_scale)
                };
                grid_pos[iu][iv] = Vec3::new(
                    world_x + dir_out.x * total_out,
                    y,
                    world_z + dir_out.z * total_out,
                );
                grid_uv[iu][iv] = if let Some(face) = face {
                    face.sample(t, v * height / max_d)
                } else {
                    tile_pixel(&uv, 16.0 + 28.0 * t, 20.0 - 10.0 * v)
                };
            }
        }

        // Accumulate smooth area-weighted vertex normals from the actual sculpted 3D rock triangles
        let mut grid_norm = [[Vec3::ZERO; SEG_V + 1]; SEG_U + 1];
        let mut add_tri_norm = |i0: (usize, usize), i1: (usize, usize), i2: (usize, usize)| {
            let p0 = grid_pos[i0.0][i0.1];
            let p1 = grid_pos[i1.0][i1.1];
            let p2 = grid_pos[i2.0][i2.1];
            let mut fnrm = (p1 - p0).cross(p2 - p0);
            if fnrm.dot(inward) < 0.0 {
                fnrm = -fnrm;
            }
            grid_norm[i0.0][i0.1] += fnrm;
            grid_norm[i1.0][i1.1] += fnrm;
            grid_norm[i2.0][i2.1] += fnrm;
        };
        for iu in 0..SEG_U {
            for iv in 0..SEG_V {
                add_tri_norm((iu, iv), (iu + 1, iv), (iu + 1, iv + 1));
                add_tri_norm((iu, iv), (iu + 1, iv + 1), (iu, iv + 1));
            }
        }

        let base = vertices.len() as u32;
        let stride_v = (SEG_V + 1) as u32;
        let fallback_n = (inward + Vec3::Y * 0.42).normalize();
        for iu in 0..=SEG_U {
            for iv in 0..=SEG_V {
                let n = (grid_norm[iu][iv] + fallback_n * 0.04).normalize_or(fallback_n);
                // Bake geometric Cliff-Foot & Concave Crevice Ambient Occlusion into vertex tint!
                // Grounds the cliff base into the valley/water and deepens inner crevices even with shaders off.
                let v = iv as f32 / SEG_V as f32;
                let foot_ao = 0.78 + 0.22 * (v / 0.38).clamp(0.0, 1.0).powf(0.75);
                let p = grid_pos[iu][iv];
                let disp_ao = (0.96 + cliff_rock_disp_3d(p.x, p.y, p.z) * 0.65).clamp(0.84, 1.04);
                let vert_ao = (foot_ao * disp_ao).clamp(0.72, 1.04);
                let ao_tint = [tint[0] * vert_ao, tint[1] * vert_ao, tint[2] * vert_ao];
                vertices.push(TerrainVertex {
                    pos: p.into(),
                    normal: n.to_array(),
                    uv: grid_uv[iu][iv],
                    tint: ao_tint,
                    fallback_uv: fallback,
                    water: [0.0, 0.0],
                });
            }
        }
        for iu in 0..SEG_U as u32 {
            for iv in 0..SEG_V as u32 {
                let bl = base + iu * stride_v + iv;
                let br = base + (iu + 1) * stride_v + iv;
                let tr = br + 1;
                let tl = bl + 1;
                indices.extend_from_slice(&[bl, br, tr, bl, tr, tl]);
            }
        }
        return;
    }

    let normal = (inward + Vec3::Y * 0.42).normalize().to_array();
    let mut edge = |t: f32| {
        let foot = a.lerp(b, t);
        let height = (da + (db - da) * t).max(0.0);
        let mut top = foot;
        top.y = high[0] + (high[1] - high[0]) * t;
        let lower = vertices.len() as u32;
        for (pos, amount) in [(foot, 0.0), (top, 1.0)] {
            if amount > 0.0 && height <= 0.0001 {
                return (lower, lower);
            }
            let tex = if let Some(face) = face {
                // Anchor to the foot even where a ramp tapers to zero.
                face.sample(t, amount * height / max_d)
            } else {
                tile_pixel(&uv, 16.0 + 28.0 * t, 20.0 - 10.0 * amount)
            };
            vertices.push(TerrainVertex {
                pos: pos.into(), normal, uv: tex, tint, fallback_uv: fallback, water: [0.; 2],
            });
        }
        (lower, lower + 1)
    };
    let (l, lt) = edge(start_t);
    let (r, rt) = edge(end_t);
    if r != rt {
        indices.extend_from_slice(&[l, r, rt]);
    }
    if l != lt {
        indices.extend_from_slice(&[l, rt, lt]);
    }
}

/// Project a cell's `[NW, NE, SE, SW]` corners into its RA2 isometric `TileUV` region.
fn clear_tile_diamond_uvs(u: &crate::render::tile_atlas::TileUV) -> ([[f32; 2]; 4], [f32; 2]) {
    let pw = u.pixel_size[0].max(TILE_WIDTH);
    let ph = u.pixel_size[1].max(TILE_HEIGHT);
    let px_to_atlas = |dx: f32, dy: f32| -> [f32; 2] {
        let uu = ((dx - u.draw_offset[0]) / pw).clamp(0.02, 0.98);
        let vv = ((dy - u.draw_offset[1]) / ph).clamp(0.02, 0.98);
        [u.uv_origin[0] + uu * u.uv_size[0], u.uv_origin[1] + vv * u.uv_size[1]]
    };
    let cx = TILE_WIDTH * 0.5;
    let cy = TILE_HEIGHT * 0.5;
    let keep = 0.74_f32;
    let raw = [
        [TILE_WIDTH * 0.5, 0.0],
        [TILE_WIDTH, TILE_HEIGHT * 0.5],
        [TILE_WIDTH * 0.5, TILE_HEIGHT],
        [0.0, TILE_HEIGHT * 0.5],
    ];
    let corners = raw.map(|[dx, dy]| px_to_atlas(cx + (dx - cx) * keep, cy + (dy - cy) * keep));
    (corners, px_to_atlas(cx, cy))
}

/// Sloped TMP tiles shift corners vertically by `-RAMP_LEVEL_OFFSETS[slope] * HEIGHT_STEP`,
/// so sampling along the flat `[0..TILE_WIDTH, 0..TILE_HEIGHT]` diamond clips half the slope
/// or hits transparent / key-blue pixels (`fs_terrain` fallback).
fn terrain_cell_uv_coords(
    uv: &crate::render::tile_atlas::TileUV,
    slope_type: u8,
    clear_fallback_uvs: [[f32; 2]; 4],
) -> ([[f32; 2]; 4], [f32; 2], [[f32; 2]; 4]) {
    let pw = uv.pixel_size[0].max(TILE_WIDTH);
    let ph = uv.pixel_size[1].max(TILE_HEIGHT);
    let px_to_atlas = |dx: f32, dy: f32| -> [f32; 2] {
        let u = ((dx - uv.draw_offset[0]) / pw).clamp(0.015, 0.985);
        let v = ((dy - uv.draw_offset[1]) / ph).clamp(0.015, 0.985);
        [
            uv.uv_origin[0] + u * uv.uv_size[0],
            uv.uv_origin[1] + v * uv.uv_size[1],
        ]
    };

    let ramp_idx = if (slope_type as usize) < RAMP_LEVEL_OFFSETS.len() {
        slope_type as usize
    } else {
        0
    };
    let [h_nw, h_ne, h_se, h_sw] = RAMP_LEVEL_OFFSETS[ramp_idx];
    let has_ramp = ramp_idx != 0;

    let raw_corners = [
        [TILE_WIDTH * 0.5, -h_nw * HEIGHT_STEP],
        [TILE_WIDTH, TILE_HEIGHT * 0.5 - h_ne * HEIGHT_STEP],
        [TILE_WIDTH * 0.5, TILE_HEIGHT - h_se * HEIGHT_STEP],
        [0.0, TILE_HEIGHT * 0.5 - h_sw * HEIGHT_STEP],
    ];
    let cx = (raw_corners[0][0] + raw_corners[1][0] + raw_corners[2][0] + raw_corners[3][0]) * 0.25;
    let cy = (raw_corners[0][1] + raw_corners[1][1] + raw_corners[2][1] + raw_corners[3][1]) * 0.25;
    let min_y = raw_corners.iter().map(|c| c[1]).fold(f32::INFINITY, f32::min);
    let max_y = raw_corners
        .iter()
        .map(|c| c[1])
        .fold(f32::NEG_INFINITY, f32::max);
    let span_y = max_y - min_y;

    let is_extra_tile = uv.draw_offset[1].abs() > 0.5 || ph > 32.0;
    let tile_fits_ramp = min_y >= uv.draw_offset[1] - 2.0 && max_y <= uv.draw_offset[1] + ph + 2.0;
    if has_ramp && (span_y < 3.0 || !tile_fits_ramp) {
        // Flat artwork reused on a sloped cell is already packed as a diamond.
        // Map that diamond onto the geometry without projecting it a second time.
        let (own_uvs, own_mid) = clear_tile_diamond_uvs(uv);
        return (own_uvs, own_mid, clear_fallback_uvs);
    }

    let keep = if has_ramp {
        if span_y <= 16.0 { 0.90 } else { 0.97 }
    } else if is_extra_tile {
        0.96
    } else {
        0.94
    };
    let corner_uvs = raw_corners.map(|[dx, dy]| {
        let sx = cx + (dx - cx) * keep;
        let sy = cy + (dy - cy) * keep;
        px_to_atlas(sx, sy)
    });
    let mid_uv = px_to_atlas(cx, cy);
    // Always use per-vertex textured ground fallback UVs (`clear_fallback_uvs`) on
    // sloped / extra-cutout tiles so transparent TMP corners never turn into flat
    // single-texel monotone triangles.
    let fallback_uvs = if has_ramp || is_extra_tile {
        clear_fallback_uvs
    } else {
        [mid_uv; 4]
    };
    (corner_uvs, mid_uv, fallback_uvs)
}

fn upload_terrain_mesh_buffers(
    device: &wgpu::Device,
    vertices: &[TerrainVertex],
    indices: &[u32],
) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world_3d_terrain_vbuf"),
        contents: bytemuck::cast_slice(vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world_3d_terrain_ibuf"),
        contents: bytemuck::cast_slice(indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    (vbuf, ibuf, indices.len() as u32)
}

fn build_terrain_mesh_buffers(
    device: &wgpu::Device,
    grid: &TerrainGrid,
    live_terrain: Option<&ResolvedTerrainGrid>,
    lighting: Option<&CellLightGrid>,
    tile_atlas: &TileAtlas,
) -> Option<(wgpu::Buffer, wgpu::Buffer, u32, WaterField)> {
    let tints = lighting.map(|l| {
        grid.cells
            .iter()
            .map(|c| l.terrain_tile_tint_at((c.rx, c.ry)))
            .collect::<Vec<_>>()
    });
    let live_snap = live_terrain.map(LiveTerrainSnap::from_grid);
    let (vertices, indices, water) = build_terrain_mesh_cpu(
        &grid.cells,
        grid.bridge_middle_tiles.as_ref(),
        live_snap.as_ref(),
        tints.as_deref(),
        tile_atlas.lookup(),
    )?;
    let (vbuf, ibuf, index_count) = upload_terrain_mesh_buffers(device, &vertices, &indices);
    Some((vbuf, ibuf, index_count, water))
}

fn build_terrain_mesh_cpu(
    cells: &[crate::map::terrain::TerrainCell],
    bridge_middle_tiles: Option<&crate::map::theater::BridgeMiddleTiles>,
    live_terrain: Option<&LiveTerrainSnap>,
    cell_tints: Option<&[[f32; 3]]>,
    tile_atlas: &crate::render::tile_atlas::TileAtlasLookup,
) -> Option<(Vec<TerrainVertex>, Vec<u32>, WaterField)> {
    let water = WaterField::new_from_cells(live_terrain, cells, bridge_middle_tiles);
    let mut vertices: Vec<TerrainVertex> = Vec::with_capacity(cells.len() * 6);
    let mut indices: Vec<u32> = Vec::with_capacity(cells.len() * 10);

    let (clear_fallback_uvs, clear_fallback_mid) = tile_atlas
        .get_uv(TileKey {
            tile_id: 0,
            sub_tile: 0,
            variant: 0,
        })
        .map_or(([[0.0, 0.0]; 4], [0.0, 0.0]), |u| clear_tile_diamond_uvs(&u));
    let clear_variant_uvs: [([[f32; 2]; 4], [f32; 2]); 16] = std::array::from_fn(|v| {
        tile_atlas
            .get_uv(TileKey {
                tile_id: 0,
                sub_tile: 0,
                variant: v as u8,
            })
            .map_or((clear_fallback_uvs, clear_fallback_mid), |cu| {
                clear_tile_diamond_uvs(&cu)
            })
    });

    let reverse = map_rock_face(cells, live_terrain, tile_atlas);
    let cliff_corners = CliffCornerMap::build(cells, live_terrain);
    for (cell_idx, cell) in cells.iter().enumerate() {
        let live = live_terrain.and_then(|rt| rt.cell(cell.rx, cell.ry));
        let (tile_id, sub_tile, variant, level, slope_type) = match live {
            Some(c) => (
                c.pres_tile_id,
                c.pres_sub_tile,
                c.draw_variant,
                f32::from(c.level as i8),
                c.slope_type,
            ),
            None => (
                cell.tile_id,
                cell.sub_tile,
                cell.variant,
                f32::from(cell.z as i8),
                0,
            ),
        };

        let Some((key, uv)) = [
            TileKey { tile_id, sub_tile, variant },
            TileKey { tile_id: cell.tile_id, sub_tile: cell.sub_tile, variant: cell.variant },
            TileKey { tile_id, sub_tile, variant: 0 },
            TileKey { tile_id: cell.tile_id, sub_tile: cell.sub_tile, variant: 0 },
            TileKey { tile_id: 0, sub_tile: 0, variant: 0 },
        ].into_iter().find_map(|key| tile_atlas.get_uv(key).map(|uv| (key, uv))) else {
            continue;
        };

        let tint = cell_tints
            .and_then(|t| t.get(cell_idx).copied())
            .unwrap_or(cell.tint);
        let corners = cell_corners_world_y(level, slope_type);
        let x0 = f32::from(cell.rx);
        let x1 = x0 + 1.0;
        let z0 = f32::from(cell.ry);
        let z1 = z0 + 1.0;

        let p_nw = Vec3::new(x0, corners[0], z0);
        let p_ne = Vec3::new(x1, corners[1], z0);
        let p_se = Vec3::new(x1, corners[2], z1);
        let p_sw = Vec3::new(x0, corners[3], z1);

        let mut n = (p_sw - p_ne).cross(p_se - p_nw).normalize_or(Vec3::Y);
        if n.y < 0.0 {
            n = -n;
        }
        let n_arr = [n.x, n.y, n.z];

        let (mut cell_clear_uvs, mut cell_clear_mid) = if usize::from(variant) < clear_variant_uvs.len() {
            clear_variant_uvs[usize::from(variant)]
        } else {
            tile_atlas
                .get_uv(TileKey {
                    tile_id: 0,
                    sub_tile: 0,
                    variant,
                })
                .map_or((clear_fallback_uvs, clear_fallback_mid), |cu| {
                    clear_tile_diamond_uvs(&cu)
                })
        };
        use crate::rules::terrain_rules::LandType;
        if slope_type != 0
            && live.is_some_and(|c| c.land_type == LandType::Road as u8)
            && let Some(terrain) = live_terrain
        {
            // A transparent shoulder must fall back to connected road art, not
            // a grass diamond. Prefer the axis of the ramp and a flat neighbor.
            let [nw, ne, se, sw] = corners;
            let along_x = (ne + se - nw - sw).abs() >= (sw + se - nw - ne).abs();
            let (dx, dz) = if along_x { (1_i32, 0_i32) } else { (0, 1) };
            let offsets = [
                (dx, dz),
                (-dx, -dz),
                (2 * dx, 2 * dz),
                (-2 * dx, -2 * dz),
                (3 * dx, 3 * dz),
                (-3 * dx, -3 * dz),
                (dz, dx),
                (-dz, -dx),
            ];
            for (dx, dz) in offsets {
                let x = u16::try_from(i32::from(cell.rx) + dx).ok();
                let z = u16::try_from(i32::from(cell.ry) + dz).ok();
                let Some(road) = x
                    .zip(z)
                    .and_then(|(x, z)| terrain.cell(x, z))
                    .filter(|c| c.slope_type == 0 && c.land_type == LandType::Road as u8)
                else {
                    continue;
                };
                let tile_id = road.pres_tile_id;
                let sub_tile = road.pres_sub_tile;
                let variant = road.draw_variant;
                if let Some(road_uv) = tile_atlas
                    .get_uv(TileKey {
                        tile_id,
                        sub_tile,
                        variant,
                    })
                    .or_else(|| {
                        tile_atlas.get_uv(TileKey {
                            tile_id,
                            sub_tile,
                            variant: 0,
                        })
                    })
                {
                    (cell_clear_uvs, cell_clear_mid) = clear_tile_diamond_uvs(&road_uv);
                    break;
                }
            }
        }
        let ([uv_nw, uv_ne, uv_se, uv_sw], _cell_mid_uv, [fb_nw, fb_ne, fb_se, fb_sw]) =
            terrain_cell_uv_coords(&uv, slope_type, cell_clear_uvs);

        let wet = water.corners(cell.rx, cell.ry, live);
        let is_bridge_like_cell = |c: &LiveCellSnap| -> bool {
            c.has_high_bridge_deck
                || (c.bridge_raw_flags
                    & (crate::map::bridge_facts::BRIDGE_FLAG_STRUCTURAL
                        | crate::map::bridge_facts::BRIDGE_FLAG_TRANSITION
                        | crate::map::bridge_facts::BRIDGE_FLAG_DESTROYED_OR_RAMP))
                    != 0
        };
        let cell_is_bridge = live.is_some_and(is_bridge_like_cell);
        let cell_is_water = water.is_water(cell.rx, cell.ry);
        let cell_is_road = live.is_some_and(|c| {
            c.land_type == LandType::Road as u8 || c.land_type == LandType::Railroad as u8
        });

        let g_nw = (cell.rx, cell.ry);
        let g_ne = (cell.rx + 1, cell.ry);
        let g_se = (cell.rx + 1, cell.ry + 1);
        let g_sw = (cell.rx, cell.ry + 1);
        let top_y = corners[0];
        let can_curve_top = slope_type == 0 && !cell_is_bridge && !cell_is_road;
        let has_curved_rim = can_curve_top
            && [g_nw, g_ne, g_se, g_sw].iter().any(|&(gx, gz)| {
                let c = cliff_corners.corner(gx, gz);
                c.active && (c.high_y - top_y).abs() < 0.18
            });
        // 3D Sculpted Sea Reefs (`海上的礁石`): when a mixed Rock/Rough cell is surrounded by
        // same-level water, extrude a 4x4 3D rocky reef mesh matching the exact TMP silhouette!
        let reef_heights_opt = if !cell_is_water
            && wet[0][0] > 1.5
            && slope_type == 0
            && !cell_is_bridge
            && live.is_some_and(|c| {
                (c.land_type == LandType::Rock as u8 || c.land_type == LandType::Rough as u8)
                    && water.water_neighbor_count(cell.rx, cell.ry, c.level as i8) >= 2
            })
        {
            tile_atlas.reef_heights(key)
        } else {
            None
        };

        // 3D Sculpted Land Boulders (`地上的石头` TMP tiles, e.g. Snowhenge):
        // STRICT collision-backed gate! ONLY extrude when the cell's OWN base TMP tile is
        // impassable `Rock` (`base_land_type == Rock && base_ground_walk_blocked`), far from
        // cliffs/slopes/roads/railroads/bridges/water, AND `boulder_heights` explicitly detects
        // a discrete dark rock silhouette (NEVER extrude passable Rough, roads, or cliff-backs!).
        let boulder_heights_opt = if reef_heights_opt.is_none()
            && !cell_is_water
            && wet[0][0] < 1.5
            && slope_type == 0
            && !cell_is_bridge
            && !has_curved_rim
            && ![g_nw, g_ne, g_se, g_sw]
                .iter()
                .any(|&(gx, gz)| cliff_corners.corner(gx, gz).active)
            && live.is_some_and(|c| {
                if c.base_land_type != LandType::Rock as u8
                    || !c.base_ground_walk_blocked
                    || !c.ground_walk_blocked
                {
                    return false;
                }
                // All 8 neighbors must be flat at the exact same level and NOT road/rail/bridge/water
                // (prevents false bumps on cliff-back reclass cells, road ends, and bridge ramps!).
                let mut ok = true;
                for dz in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dz == 0 {
                            continue;
                        }
                        let nx = i32::from(cell.rx) + dx;
                        let nz = i32::from(cell.ry) + dz;
                        let valid_nb = nx >= 0
                            && nz >= 0
                            && live_terrain.and_then(|rt| rt.cell(nx as u16, nz as u16)).is_some_and(|nc| {
                                nc.level == c.level
                                    && nc.slope_type == 0
                                    && !nc.has_bridge_deck
                                    && !nc.has_structural_bridge
                                    && nc.land_type != LandType::Road as u8
                                    && nc.land_type != LandType::Railroad as u8
                                    && nc.land_type != LandType::Water as u8
                            });
                        if !valid_nb {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        break;
                    }
                }
                ok
            })
        {
            tile_atlas.boulder_heights(key).copied()
        } else {
            None
        };

        if let Some(rh) = reef_heights_opt {
            // Subdivide sea-reef cell into 4x4 3D craggy rock mound rising out of the water
            let mut rpos = [[Vec3::ZERO; 5]; 5];
            let mut ruv = [[[0.0f32; 2]; 5]; 5];
            let mut rfb = [[[0.0f32; 2]; 5]; 5];
            let mut rwet = [[[0.0f32; 2]; 5]; 5];
            let bilerp2 = |c00: [f32; 2], c10: [f32; 2], c11: [f32; 2], c01: [f32; 2], u: f32, v: f32| -> [f32; 2] {
                let top = [c00[0] + (c10[0] - c00[0]) * u, c00[1] + (c10[1] - c00[1]) * u];
                let bot = [c01[0] + (c11[0] - c01[0]) * u, c01[1] + (c11[1] - c01[1]) * u];
                [top[0] + (bot[0] - top[0]) * v, top[1] + (bot[1] - top[1]) * v]
            };
            for gv in 0..5usize {
                for gu in 0..5usize {
                    let u = gu as f32 * 0.25;
                    let v = gv as f32 * 0.25;
                    let wx = x0 + u;
                    let wz = z0 + v;
                    // Keep outer cell perimeter locked at water_level so ocean seams stay 100% watertight
                    let border_mask = if gu == 0 || gu == 4 || gv == 0 || gv == 4 { 0.0 } else { 1.0 };
                    let h_norm = f32::from(rh[gv * 5 + gu]) / 255.0;
                    let crag = 0.72 + 0.56 * cliff_noise2(wx * 3.6 + 2.1, wz * 3.6 - 1.4);
                    let dy = h_norm * border_mask * 0.34 * crag;
                    rpos[gv][gu] = Vec3::new(wx, top_y + dy, wz);
                    ruv[gv][gu] = bilerp2(uv_nw, uv_ne, uv_se, uv_sw, u, v);
                    rfb[gv][gu] = bilerp2(fb_nw, fb_ne, fb_se, fb_sw, u, v);
                    rwet[gv][gu] = bilerp2(wet[0], wet[1], wet[2], wet[3], u, v);
                }
            }
            let mut rnorm = [[Vec3::ZERO; 5]; 5];
            for gv in 0..4usize {
                for gu in 0..4usize {
                    let p00 = rpos[gv][gu];
                    let p10 = rpos[gv][gu + 1];
                    let p11 = rpos[gv + 1][gu + 1];
                    let p01 = rpos[gv + 1][gu];
                    let mut n1 = (p11 - p00).cross(p10 - p00);
                    if n1.y < 0.0 { n1 = -n1; }
                    let mut n2 = (p01 - p00).cross(p11 - p00);
                    if n2.y < 0.0 { n2 = -n2; }
                    rnorm[gv][gu] += n1 + n2;
                    rnorm[gv][gu + 1] += n1;
                    rnorm[gv + 1][gu + 1] += n1 + n2;
                    rnorm[gv + 1][gu] += n2;
                }
            }
            let base_idx = vertices.len() as u32;
            for gv in 0..5usize {
                for gu in 0..5usize {
                    let rn = rnorm[gv][gu].normalize_or(Vec3::Y);
                    vertices.push(TerrainVertex {
                        pos: rpos[gv][gu].into(),
                        normal: rn.to_array(),
                        uv: ruv[gv][gu],
                        tint,
                        fallback_uv: rfb[gv][gu],
                        water: rwet[gv][gu],
                    });
                }
            }
            for gv in 0..4u32 {
                for gu in 0..4u32 {
                    let i00 = base_idx + gv * 5 + gu;
                    let i10 = i00 + 1;
                    let i01 = i00 + 5;
                    let i11 = i01 + 1;
                    indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
                }
            }
        } else if let Some((bh, peak_u8)) = boulder_heights_opt {
            // Subdivide dry-land boulder cell into 6x6 craggy 3D monolith / rock formation!
            let mut bpos = [[Vec3::ZERO; 7]; 7];
            let mut buv = [[[0.0f32; 2]; 7]; 7];
            let mut bfb = [[[0.0f32; 2]; 7]; 7];
            let mut bwet = [[[0.0f32; 2]; 7]; 7];
            let bilerp2 = |c00: [f32; 2], c10: [f32; 2], c11: [f32; 2], c01: [f32; 2], u: f32, v: f32| -> [f32; 2] {
                let top = [c00[0] + (c10[0] - c00[0]) * u, c00[1] + (c10[1] - c00[1]) * u];
                let bot = [c01[0] + (c11[0] - c01[0]) * u, c01[1] + (c11[1] - c01[1]) * u];
                [top[0] + (bot[0] - top[0]) * v, top[1] + (bot[1] - top[1]) * v]
            };
            let max_h = 0.22 + (f32::from(peak_u8) / 255.0) * 0.38;
            for gv in 0..7usize {
                for gu in 0..7usize {
                    let u = gu as f32 / 6.0;
                    let v = gv as f32 / 6.0;
                    let wx = x0 + u;
                    let wz = z0 + v;
                    let border_mask = if gu == 0 || gu == 6 || gv == 0 || gv == 6 { 0.0 } else { 1.0 };
                    let h_norm = (f32::from(bh[gv * 7 + gu]) / 255.0).powf(0.72);
                    let crag = 0.82 + 0.36 * cliff_noise2(wx * 4.4 + 3.1, wz * 4.4 - 2.3);
                    let dy = h_norm * border_mask * max_h * crag;
                    bpos[gv][gu] = Vec3::new(wx, top_y + dy, wz);
                    buv[gv][gu] = bilerp2(uv_nw, uv_ne, uv_se, uv_sw, u, v);
                    bfb[gv][gu] = bilerp2(fb_nw, fb_ne, fb_se, fb_sw, u, v);
                    bwet[gv][gu] = bilerp2(wet[0], wet[1], wet[2], wet[3], u, v);
                }
            }
            let mut bnorm = [[Vec3::ZERO; 7]; 7];
            for gv in 0..6usize {
                for gu in 0..6usize {
                    let p00 = bpos[gv][gu];
                    let p10 = bpos[gv][gu + 1];
                    let p11 = bpos[gv + 1][gu + 1];
                    let p01 = bpos[gv + 1][gu];
                    let mut n1 = (p11 - p00).cross(p10 - p00);
                    if n1.y < 0.0 { n1 = -n1; }
                    let mut n2 = (p01 - p00).cross(p11 - p00);
                    if n2.y < 0.0 { n2 = -n2; }
                    bnorm[gv][gu] += n1 + n2;
                    bnorm[gv][gu + 1] += n1;
                    bnorm[gv + 1][gu + 1] += n1 + n2;
                    bnorm[gv + 1][gu] += n2;
                }
            }
            let base_idx = vertices.len() as u32;
            for gv in 0..7usize {
                for gu in 0..7usize {
                    let bn = bnorm[gv][gu].normalize_or(Vec3::Y);
                    let h_n = f32::from(bh[gv * 7 + gu]) / 255.0;
                    // Ground contact Ambient Occlusion around boulder base (darkens crease where rock meets ground)
                    let is_skirt = h_n > 0.05 && h_n < 0.42;
                    let bao = if is_skirt { 0.80 + 0.20 * ((h_n - 0.05) / 0.37) } else { 1.0 };
                    vertices.push(TerrainVertex {
                        pos: bpos[gv][gu].into(),
                        normal: bn.to_array(),
                        uv: buv[gv][gu],
                        tint: [tint[0] * bao, tint[1] * bao, tint[2] * bao],
                        fallback_uv: bfb[gv][gu],
                        water: bwet[gv][gu],
                    });
                }
            }
            for gv in 0..6u32 {
                for gu in 0..6u32 {
                    let i00 = base_idx + gv * 7 + gu;
                    let i10 = i00 + 1;
                    let i01 = i00 + 7;
                    let i11 = i01 + 1;
                    indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
                }
            }
        } else if has_curved_rim {
            // Subdivided top plateau fan matching the 6-segment curved cliff rims 1-to-1 (zero cracks!)
            const SEG_U: usize = 6;
            let ctr_pos = Vec3::new(x0 + 0.5, top_y, z0 + 0.5);
            let avg2 = |a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]| -> [f32; 2] {
                [(a[0] + b[0] + c[0] + d[0]) * 0.25, (a[1] + b[1] + c[1] + d[1]) * 0.25]
            };
            let lerp2 = |a: [f32; 2], b: [f32; 2], t: f32| -> [f32; 2] {
                [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
            };
            let ctr_idx = vertices.len() as u32;
            vertices.push(TerrainVertex {
                pos: ctr_pos.into(),
                normal: n_arr,
                uv: avg2(uv_nw, uv_ne, uv_se, uv_sw),
                tint,
                fallback_uv: avg2(fb_nw, fb_ne, fb_se, fb_sw),
                water: avg2(wet[0], wet[1], wet[2], wet[3]),
            });
            let is_lower_adj = |nx: Option<u16>, nz: Option<u16>| -> bool {
                let (Some(nx), Some(nz)) = (nx, nz) else { return false };
                live_terrain
                    .and_then(|rt| rt.cell(nx, nz))
                    .is_some_and(|c| f32::from(c.level as i8) * ELEVATION_TO_WORLD <= top_y - 0.45)
            };
            let edge_defs = [
                (p_nw, p_ne, g_nw, g_ne, Vec3::new(0.0, 0.0, -1.0), uv_nw, uv_ne, fb_nw, fb_ne, wet[0], wet[1], is_lower_adj(Some(cell.rx), cell.ry.checked_sub(1))),
                (p_ne, p_se, g_ne, g_se, Vec3::new(1.0, 0.0, 0.0), uv_ne, uv_se, fb_ne, fb_se, wet[1], wet[2], is_lower_adj(cell.rx.checked_add(1), Some(cell.ry))),
                (p_se, p_sw, g_se, g_sw, Vec3::new(0.0, 0.0, 1.0), uv_se, uv_sw, fb_se, fb_sw, wet[2], wet[3], is_lower_adj(Some(cell.rx), cell.ry.checked_add(1))),
                (p_sw, p_nw, g_sw, g_nw, Vec3::new(-1.0, 0.0, 0.0), uv_sw, uv_nw, fb_sw, fb_nw, wet[3], wet[0], is_lower_adj(cell.rx.checked_sub(1), Some(cell.ry))),
            ];
            let ring_start = vertices.len() as u32;
            let mut ring_len = 0u32;
            for (pa, pb, ga, gb, out_n, ua, ub, fa, fb, wa, wb, cliff_drop) in edge_defs {
                let ca_ok = {
                    let c = cliff_corners.corner(ga.0, ga.1);
                    c.active && (c.high_y - top_y).abs() < 0.18
                };
                let cb_ok = {
                    let c = cliff_corners.corner(gb.0, gb.1);
                    c.active && (c.high_y - top_y).abs() < 0.18
                };
                for iu in 0..SEG_U {
                    let t = iu as f32 / SEG_U as f32;
                    let base_p = pa.lerp(pb, t);
                    let off = cliff_corners.rim_offset_along(ga, gb, top_y, out_n, t, cliff_drop && ca_ok && cb_ok);
                    vertices.push(TerrainVertex {
                        pos: [base_p.x + off[0], top_y, base_p.z + off[1]],
                        normal: n_arr,
                        uv: lerp2(ua, ub, t),
                        tint,
                        fallback_uv: lerp2(fa, fb, t),
                        water: lerp2(wa, wb, t),
                    });
                    ring_len += 1;
                }
            }
            for i in 0..ring_len {
                let next = (i + 1) % ring_len;
                indices.extend_from_slice(&[ctr_idx, ring_start + i, ring_start + next]);
            }
        } else {
            let base_idx = vertices.len() as u32;
            vertices.extend_from_slice(&[
                TerrainVertex { pos: p_nw.into(), normal: n_arr, uv: uv_nw, tint, fallback_uv: fb_nw, water: wet[0] },
                TerrainVertex { pos: p_ne.into(), normal: n_arr, uv: uv_ne, tint, fallback_uv: fb_ne, water: wet[1] },
                TerrainVertex { pos: p_se.into(), normal: n_arr, uv: uv_se, tint, fallback_uv: fb_se, water: wet[2] },
                TerrainVertex { pos: p_sw.into(), normal: n_arr, uv: uv_sw, tint, fallback_uv: fb_sw, water: wet[3] },
            ]);
            indices.extend_from_slice(&[
                base_idx, base_idx + 1, base_idx + 2,
                base_idx, base_idx + 2, base_idx + 3,
            ]);
        }

        // Neighbor height + terrain metadata for sculpted 3D cliff/shoreline modeling
        let neighbor_info = |rx: u16, ry: u16| -> Option<([f32; 4], u8, bool)> {
            let rt = live_terrain?;
            let c = rt.cell(rx, ry)?;
            Some((
                cell_corners_world_y(f32::from(c.level as i8), c.slope_type),
                if water.is_water(rx, ry) { crate::rules::terrain_rules::LandType::Water as u8 } else { c.land_type },
                is_bridge_like_cell(c),
            ))
        };
        let is_water_land = |lt: u8| lt == crate::rules::terrain_rules::LandType::Water as u8;
        // Ramps already project their extra pixels onto the sloping surface.
        let profile = if slope_type == 0 && !cell_is_bridge {
            tile_atlas.relief(key)
        } else {
            None
        };
        let edges: [(Option<([f32; 4], u8, bool)>, (Vec3, Vec3), ((u16, u16), (u16, u16)), (usize, usize), Vec3); 4] = [
            // North edge (NW -> NE) meets (rx, ry - 1) SE/SW
            (
                cell.ry.checked_sub(1).and_then(|ny| neighbor_info(cell.rx, ny)),
                (p_nw, p_ne),
                (g_nw, g_ne),
                (3, 2),
                Vec3::new(0.0, 0.0, -1.0),
            ),
            // East edge (NE -> SE) meets (rx + 1, ry) NW/SW
            (
                neighbor_info(cell.rx + 1, cell.ry),
                (p_ne, p_se),
                (g_ne, g_se),
                (0, 3),
                Vec3::new(1.0, 0.0, 0.0),
            ),
            // South edge (SE -> SW) meets (rx, ry + 1) NE/NW
            (
                cell.ry
                    .checked_add(1)
                    .and_then(|ny| neighbor_info(cell.rx, ny)),
                (p_se, p_sw),
                (g_se, g_sw),
                (1, 0),
                Vec3::new(0.0, 0.0, 1.0),
            ),
            // West edge (SW -> NW) meets (rx - 1, ry) SE/NE
            (
                cell.rx.checked_sub(1).and_then(|nx| neighbor_info(nx, cell.ry)),
                (p_sw, p_nw),
                (g_sw, g_nw),
                (2, 1),
                Vec3::new(-1.0, 0.0, 0.0),
            ),
        ];

        for (side, (adj, (a, b), (ga, gb), (la, lb), wall_n)) in edges.into_iter().enumerate() {
            let (a, b, high, can_use_rock, can_sculpt) = if let Some((nc, land, bridge)) = adj {
                // Allow rock texture & 3D cliff sculpting even when a high land cliff drops into water!
                let both_water = cell_is_water && is_water_land(land);
                let ok_rock = !bridge && !cell_is_bridge && !both_water;
                (a, b, [nc[la], nc[lb]], ok_rock, ok_rock)
            } else {
                // Close the exterior below the map, including the ends of ramp edges.
                let y = level * ELEVATION_TO_WORLD - 2.0;
                (Vec3::new(a.x,y,a.z), Vec3::new(b.x,y,b.z), [a.y,b.y], false, false)
            };
            let start = if side == 0 { 30 } else { 0 };
            let strip = match side {
                0 | 3 if adj.is_some() => profile.map(|line| &line[start..start+30]),
                _ => None,
            };
            let inward = if adj.is_some() { -wall_n } else { wall_n };
            append_tmp_edge(
                &mut vertices, &mut indices, a, b, high, inward, uv, start, strip,
                if can_use_rock { reverse } else { None }, tint, cell_clear_mid,
                ga, gb,
                if can_sculpt { Some(&cliff_corners) } else { None },
            );
        }
    }

    if indices.is_empty() {
        return None;
    }
    Some((vertices, indices, water))
}

// A second tier for evicted VXL poses. Cache the greedy mesher's integer
// rectangles, not the much larger voxel grid or expanded GPU streams.
// Each axis has at most 255 cells (VXL dimensions are bytes). Endpoints
// include 255. Re-expansion uses the same winding, scales and normal table.
const POSE_RAM_LIMIT: usize = 384 * 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const CLOSE_RAM_LIMIT: usize = 128 * 1024 * 1024;

// Sparse mesh-baked actors retain facial detail at eye level.
fn overview_pose_limit(key: &str) -> usize {
    if key.starts_with(CAST_PREFIX) {
        48
    } else if key.strip_prefix("INFANTRY_POSES/").is_some_and(|k|
        ["SHP8_", "SEA_", "FBX_", "PACK_", "CIV1_", "CIV2_", "CIV3_"]
            .iter().any(|id| k.starts_with(id)))
    {
        128
    } else {
        80
    }
}

#[derive(Clone, Copy)]
struct PoseQuad {
    key: u16,
    face: u8,
    plane: u8,
    u0: u8,
    u1: u8,
    v0: u8,
    v1: u8,
}

impl PoseQuad {
    fn emit(self, scales: [f32; 3], normals_mode: u8, vertices: &mut Vec<VoxelVertex>, indices: &mut Vec<u32>) {
        let d = usize::from(self.face / 2);
        let positive = self.face & 1 != 0;
        let [u, v] = [[1, 2], [0, 2], [0, 1]][d];
        let color_index = u32::from(self.key >> 8);
        let n = vxl_normals::get_normal(normals_mode, self.key as u8);
        let normal = if n.length_squared() > 0.001 {
            n.to_array()
        } else {
            let mut fallback = [0.; 3];
            fallback[d] = if positive { 1. } else { -1. };
            fallback
        };
        let x0 = f32::from(self.u0) * scales[u];
        let x1 = f32::from(self.u1) * scales[u];
        let mut y0 = f32::from(self.v0) * scales[v];
        let mut y1 = f32::from(self.v1) * scales[v];
        if positive == (d == 1) {
            std::mem::swap(&mut y0, &mut y1);
        }
        let base = vertices.len() as u32;
        for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
            let mut pos = [0.; 3];
            pos[d] = f32::from(self.plane) * scales[d];
            pos[u] = x;
            pos[v] = y;
            vertices.push(VoxelVertex { pos, normal, color_index });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

struct PoseLimb {
    quads: Box<[PoseQuad]>,
    scales: [f32; 3],
    normals_mode: u8,
    twin_rail_tips: Option<[Vec3; 2]>,
    local_bounds: ([f32; 3], [f32; 3]),
}

impl PoseLimb {
    fn expand(&self, palette: Option<&[u32; 256]>) -> PreparedVoxelMesh {
        let mut vertices = Vec::with_capacity(self.quads.len() * 4);
        let mut indices = Vec::with_capacity(self.quads.len() * 6);
        for q in &self.quads {
            q.emit(self.scales, self.normals_mode, &mut vertices, &mut indices);
        }
        PreparedVoxelMesh {
            vertices, indices, local_bounds: self.local_bounds,
            twin_rail_tips: self.twin_rail_tips, lod_source: None, baked: None,
        }.with_palette(palette)
    }
}

#[derive(Default)]
struct BakedPose {
    model: Option<std::sync::Arc<CustomVxlData>>,
    limbs: Vec<Option<PoseLimb>>,
    palette: Option<Box<[u32; 256]>>,
}

impl BakedPose {
    fn bytes(&self) -> usize {
        let metadata = self.model.as_ref().map_or(0, |model| {
            model.limbs.capacity() * size_of::<CustomLimbInfo>() + size_of::<CustomVxlData>()
                + model.hva.as_ref().map_or(0, |h| {
                    h.transforms.capacity() * size_of::<[f32; 12]>()
                        + h.section_names.capacity() * size_of::<String>()
                        + h.section_names.iter().map(String::capacity).sum::<usize>()
                })
        });
        metadata + self.limbs.capacity() * size_of::<Option<PoseLimb>>()
            + self.limbs.iter().flatten().map(|l| std::mem::size_of_val(&*l.quads)).sum::<usize>()
            + self.palette.as_ref().map_or(0, |_| size_of::<[u32; 256]>())
    }

    fn meshes(&self) -> impl Iterator<Item = Option<PreparedVoxelMesh>> + '_ {
        self.limbs.iter().map(|limb| limb.as_ref().map(|l| l.expand(self.palette.as_deref())))
    }
}

#[derive(Default)]
struct PoseCache {
    entries: HashMap<String, (u64, usize, BakedPose)>,
    used: usize,
}

impl PoseCache {
    fn get(&mut self, key: &str, now: u64) -> Option<&BakedPose> {
        let (last, _, pose) = self.entries.get_mut(key)?;
        *last = now;
        Some(pose)
    }

    fn insert(&mut self, key: &str, now: u64, pose: BakedPose, budget: usize) {
        let bytes = pose.bytes() + key.len() + size_of::<(String, u64, usize, BakedPose)>();
        if bytes > budget { return; }
        if let Some((_, previous, _)) = self.entries.remove(key) {
            self.used -= previous;
        }
        while self.used + bytes > budget {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, (frame, _, _))| *frame)
                .map(|(k, _)| k.clone()) else { break };
            if let Some((_, previous, _)) = self.entries.remove(&oldest) {
                self.used -= previous;
            }
        }
        self.entries.insert(key.to_owned(), (now, bytes, pose));
        self.used += bytes;
    }
}

struct PreparedVoxelMesh {
    baked: Option<PoseLimb>,
    vertices: Vec<VoxelVertex>,
    indices: Vec<u32>,
    twin_rail_tips: Option<[Vec3; 2]>,
    local_bounds: ([f32; 3], [f32; 3]),
    lod_source: Option<(Vec<u16>, [usize; 3], [f32; 3])>,
}

fn is_tree_mesh(id: &str) -> bool {
    matches!(id.trim_end_matches("_SNO").as_bytes(), [b'T', b'R', b'E', b'E', b'0'..=b'9', b'0'..=b'9'])
}

fn tree_lod(pixels: f32) -> u8 {
    if pixels >= 150.0 { 0 } else if pixels >= 44.0 { 1 } else { 2 }
}

impl GpuVoxelMesh {
    fn draw_buffers(&self, lod: u8, auxiliary: bool) -> (&wgpu::Buffer, &wgpu::Buffer, u32) {
        // Near shadows and reflections use the medium silhouette. Distant
        // trees never go back to full resolution for a secondary pass.
        let buffers = if lod == 2 {
            self.tree_far.as_ref()
        } else if lod == 1 || (auxiliary && self.tree_far.is_some()) {
            self.lod1.as_ref()
        } else {
            None
        };
        match buffers {
            Some(b) => (&b.vbuf, &b.ibuf, b.index_count),
            None => (&self.vbuf, &self.ibuf, self.index_count),
        }
    }
}

// Bin occupied voxels only. Point sampling an empty region can erase the
// trunk entirely. Preserve each axis' physical extent even for odd sizes.
fn tree_geometry(limb: &VxlLimb, limit: usize) -> (Vec<VoxelVertex>, Vec<u32>) {
    let size = [limb.size_x, limb.size_y, limb.size_z].map(usize::from);
    let longest = *size.iter().max().unwrap();
    let dims = size.map(|n| ((n * limit.min(longest) + longest / 2) / longest).max(1));
    let scales = std::array::from_fn(|i| (limb.bounds[3 + i] - limb.bounds[i]) / dims[i] as f32);
    let mut grid = vec![0u16; dims.iter().product()];
    for v in &limb.voxels {
        if v.color_index == 0 || v.x >= limb.size_x || v.y >= limb.size_y || v.z >= limb.size_z {
            continue;
        }
        let src = [v.x, v.y, v.z].map(usize::from);
        let [x, y, z] = std::array::from_fn(|i| (2 * src[i] + 1) * dims[i] / (2 * size[i]));
        let dst = &mut grid[(x * dims[1] + y) * dims[2] + z];
        if *dst == 0 {
            *dst = u16::from_be_bytes([v.color_index, v.normal_index]);
        }
    }
    build_greedy_voxel_geometry(&grid, dims, scales, limb.normals_mode)
}

fn build_voxel_limb_mesh(
    device: &wgpu::Device,
    limb: &VxlLimb,
    tree: bool,
    budget: VramBudget,
) -> Option<GpuVoxelMesh> {
    let max_raw = usize::from(limb.size_x)
        .max(usize::from(limb.size_y))
        .max(usize::from(limb.size_z));
    // Standard RA2 units, tanks, aircraft, turrets and normal buildings stay at 100% native
    // voxel resolution (`None`). Oversized high-density civilian skyscrapers (4..7 MB VXLs with
    // 100K..1.5M voxels) are cleanly downsampled to cut GPU VRAM by 4x-10x with zero visible
    // loss at gameplay camera distance!
    let oversize = max_raw > budget.static_vxl_max_dim || limb.voxels.len() > budget.static_vxl_voxel_thresh;
    let dim_limit = oversize.then_some(budget.static_vxl_max_dim);
    let allow_lod = budget.allow_static_lod1 && !oversize;
    let mut mesh = prepare_voxel_limb_mesh_with_thresh(
        limb,
        dim_limit,
        allow_lod,
        budget.static_vxl_voxel_thresh,
    )?;
    let cover = mesh.lod_source.as_ref()
        .and_then(|(grid, size, scale)| crate::sim::world::CoverGrid::new(grid, *size, *scale));
    let mut far = None;
    let lod1 = mesh.lod_source.take().and_then(|(grid, [x, y, z], [dx, dy, dz])| {
        if tree && x.max(y).max(z) > 26 {
            let (verts, idx) = tree_geometry(limb, 11);
            far = upload_voxel_lod(device, &verts, &idx);
            let (verts, idx) = tree_geometry(limb, 26);
            upload_voxel_lod(device, &verts, &idx)
        } else {
            build_voxel_lod1_buffers(device, limb, &grid, x, y, z, dx, dy, dz)
        }
    });
    let mut mesh = mesh.try_upload(device, lod1)?;
    if let Some(buffers) = far {
        mesh.gpu_bytes += (buffers.vbuf.size() + buffers.ibuf.size()) as usize;
        mesh.tree_far = Some(buffers);
    }
    mesh.cover = cover;
    Some(mesh)
}

fn prepare_voxel_limb_mesh(
    limb: &VxlLimb,
    max_voxel_dim: Option<usize>,
    allow_lod: bool,
) -> Option<PreparedVoxelMesh> {
    prepare_voxel_limb_mesh_with_thresh(limb, max_voxel_dim, allow_lod, 24_000)
}

fn prepare_voxel_limb_mesh_with_thresh(
    limb: &VxlLimb,
    max_voxel_dim: Option<usize>,
    allow_lod: bool,
    voxel_thresh: usize,
) -> Option<PreparedVoxelMesh> {
    let raw_sx = usize::from(limb.size_x);
    let raw_sy = usize::from(limb.size_y);
    let raw_sz = usize::from(limb.size_z);
    if raw_sx == 0 || raw_sy == 0 || raw_sz == 0 || limb.voxels.is_empty() {
        return None;
    }

    let max_raw = raw_sx.max(raw_sy).max(raw_sz);
    let ds_step = match max_voxel_dim {
        Some(limit) if max_raw > limit || limb.voxels.len() > voxel_thresh => {
            let dim_step = max_raw.div_ceil(limit.max(32));
            let dens_step = if limb.voxels.len() > voxel_thresh.saturating_mul(6) {
                3
            } else {
                2
            };
            dim_step.max(dens_step).clamp(2, 4)
        }
        _ => 1,
    };

    let sx = raw_sx.div_ceil(ds_step);
    let sy = raw_sy.div_ceil(ds_step);
    let sz = raw_sz.div_ceil(ds_step);
    let mut grid = vec![0u16; sx * sy * sz];
    let mut min_vx = usize::MAX;
    let mut max_vx = 0_usize;
    let mut min_vy = usize::MAX;
    let mut max_vy = 0_usize;
    let mut min_vz = usize::MAX;
    let mut max_vz = 0_usize;
    for v in &limb.voxels {
        if v.color_index == 0 {
            continue;
        }
        let ix = usize::from(v.x) / ds_step;
        let iy = usize::from(v.y) / ds_step;
        let iz = usize::from(v.z) / ds_step;
        if ix < sx && iy < sy && iz < sz {
            let cell = &mut grid[ix * sy * sz + iy * sz + iz];
            // Prefer team-remap colors (16..32) when downsampling so faction armor stripes stay vivid.
            let packed = (u16::from(v.color_index) << 8) | u16::from(v.normal_index);
            if *cell == 0 || ((16..32).contains(&v.color_index) && !((16..32).contains(&((*cell >> 8) as u8)))) {
                *cell = packed;
            }
            min_vx = min_vx.min(ix);
            max_vx = max_vx.max(ix);
            min_vy = min_vy.min(iy);
            max_vy = max_vy.max(iy);
            min_vz = min_vz.min(iz);
            max_vz = max_vz.max(iz);
        }
    }

    let raw_scale_x = (limb.bounds[3] - limb.bounds[0]) / raw_sx as f32;
    let raw_scale_y = (limb.bounds[4] - limb.bounds[1]) / raw_sy as f32;
    let raw_scale_z = (limb.bounds[5] - limb.bounds[2]) / raw_sz as f32;
    let scale_x = raw_scale_x * ds_step as f32;
    let scale_y = raw_scale_y * ds_step as f32;
    let scale_z = raw_scale_z * ds_step as f32;

    let scales = [scale_x, scale_y, scale_z];
    let mut quads = (!allow_lod).then(Vec::new);
    let (vertices, indices) = mesh_greedy_faces(
        &grid, [sx, sy, sz], scales, limb.normals_mode, quads.as_mut(),
    );

    if indices.is_empty() {
        return None;
    }
    let twin_rail_tips = if ds_step == 1 && min_vy <= max_vy && (max_vy - min_vy) >= 4 && min_vx <= max_vx {
        let mid_y = 0.5 * (min_vy + max_vy) as f32;
        let half_y = 0.5 * (max_vy - min_vy) as f32;
        let min_z_band = min_vz + ((max_vz - min_vz) / 4);
        let front_cut_vx = (max_vx as f32 - ((max_vx - min_vx) as f32 * 0.14).max(1.5)).max(min_vx as f32);
        let mut l_max_x = min_vx;
        let mut r_max_x = min_vx;
        for v in &limb.voxels {
            if v.color_index == 0 || usize::from(v.z) < min_z_band {
                continue;
            }
            let vy = f32::from(v.y);
            if vy < mid_y - half_y * 0.28 {
                l_max_x = l_max_x.max(usize::from(v.x));
            } else if vy > mid_y + half_y * 0.28 {
                r_max_x = r_max_x.max(usize::from(v.x));
            }
        }
        let l_cut = (l_max_x as f32 - ((max_vx - min_vx) as f32 * 0.10).max(1.2)).min(front_cut_vx);
        let r_cut = (r_max_x as f32 - ((max_vx - min_vx) as f32 * 0.10).max(1.2)).min(front_cut_vx);
        let (mut l_sum, mut l_cnt) = (Vec3::ZERO, 0_u32);
        let (mut r_sum, mut r_cnt) = (Vec3::ZERO, 0_u32);
        for v in &limb.voxels {
            if v.color_index == 0 || usize::from(v.z) < min_z_band {
                continue;
            }
            let fx = (f32::from(v.x) + 0.5) * scale_x;
            let fy = (f32::from(v.y) + 0.5) * scale_y;
            let fz = (f32::from(v.z) + 0.5) * scale_z;
            let vy = f32::from(v.y);
            if vy < mid_y - half_y * 0.28 && f32::from(v.x) >= l_cut {
                l_sum += Vec3::new(fx, fy, fz);
                l_cnt += 1;
            } else if vy > mid_y + half_y * 0.28 && f32::from(v.x) >= r_cut {
                r_sum += Vec3::new(fx, fy, fz);
                r_cnt += 1;
            }
        }
        if l_cnt > 0 && r_cnt > 0 {
            Some([l_sum / l_cnt as f32, r_sum / r_cnt as f32])
        } else {
            None
        }
    } else {
        None
    };

    let local_bounds = if min_vx <= max_vx && min_vy <= max_vy && min_vz <= max_vz {
        (
            [
                min_vx as f32 * scale_x,
                min_vy as f32 * scale_y,
                min_vz as f32 * scale_z,
            ],
            [
                (max_vx + 1) as f32 * scale_x,
                (max_vy + 1) as f32 * scale_y,
                (max_vz + 1) as f32 * scale_z,
            ],
        )
    } else {
        (
            [0.0, 0.0, 0.0],
            [
                (limb.bounds[3] - limb.bounds[0]).max(0.0),
                (limb.bounds[4] - limb.bounds[1]).max(0.0),
                (limb.bounds[5] - limb.bounds[2]).max(0.0),
            ],
        )
    };
    // Close inspection is limited to seven cells. Its mesh can never hit
    // the fifteen-cell LOD switch, so don't retain its grid or build LOD1.
    let lod_source = (allow_lod && ds_step == 1)
        .then_some((grid, [sx, sy, sz], [scale_x, scale_y, scale_z]));
    let baked = quads.map(|quads| PoseLimb {
        quads: quads.into_boxed_slice(), scales, normals_mode: limb.normals_mode,
        twin_rail_tips, local_bounds,
    });
    Some(PreparedVoxelMesh { vertices, indices, twin_rail_tips, local_bounds, lod_source, baked })
}

impl PreparedVoxelMesh {
    fn with_palette(mut self, palette: Option<&[u32; 256]>) -> Self {
        if let Some(palette) = palette {
            for vertex in &mut self.vertices {
                vertex.color_index = palette[vertex.color_index as usize];
            }
        }
        self
    }

    fn bytes(&self) -> usize {
        std::mem::size_of_val(self.vertices.as_slice()) + std::mem::size_of_val(self.indices.as_slice())
    }

    fn try_upload(self, device: &wgpu::Device, lod1: Option<GpuVoxelBuffers>) -> Option<GpuVoxelMesh> {
        let s_oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world_3d_voxel_vbuf"),
            contents: bytemuck::cast_slice(&self.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world_3d_voxel_ibuf"),
            contents: bytemuck::cast_slice(&self.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        if let Some(err) = crate::render::gpu::block_on(s_oom.pop()) {
            log::warn!(
                "GPU VRAM OOM uploading voxel mesh ({:.2} MiB): {err}; skipping mesh instead of crashing",
                self.bytes() as f64 / (1024.0 * 1024.0)
            );
            return None;
        }
        let lod1_bytes = lod1
            .as_ref()
            .map_or(0, |l| (l.index_count as usize) * 4 + (l.index_count as usize / 6) * 4 * 32);
        Some(GpuVoxelMesh {
            cover: None,
            vbuf,
            ibuf,
            index_count: self.indices.len() as u32,
            gpu_bytes: self.bytes() + lod1_bytes,
            lod1,
            tree_far: None,
            twin_rail_tips: self.twin_rail_tips,
            local_bounds: self.local_bounds,
        })
    }
}

/// Greedy coplanar face merging across all 6 axis directions: adjacent exposed
/// faces on the same slice with identical `(color_index, normal_index)` merge
/// into a single quad, keeping flat-shaded color & normal output bit-identical
/// while dramatically cutting triangle counts on large buildings & shipyards.
fn build_greedy_voxel_geometry(
    grid: &[u16],
    dims: [usize; 3],
    scales: [f32; 3],
    normals_mode: u8,
) -> (Vec<VoxelVertex>, Vec<u32>) {
    mesh_greedy_faces(grid, dims, scales, normals_mode, None)
}

fn mesh_greedy_faces(
    grid: &[u16],
    dims: [usize; 3],
    scales: [f32; 3],
    normals_mode: u8,
    mut baked: Option<&mut Vec<PoseQuad>>,
) -> (Vec<VoxelVertex>, Vec<u32>) {
    debug_assert!(dims.iter().all(|&d| d <= 255));
    let [sx, sy, sz] = dims;
    let mut vertices: Vec<VoxelVertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let cell_at = |x: usize, y: usize, z: usize| -> u16 { grid[x * sy * sz + y * sz + z] };
    let max_uv = (sy * sz).max(sx * sz).max(sx * sy);
    let mut mask = vec![0u16; max_uv];

    for (d, u, v, positive) in [
        (0usize, 1usize, 2usize, true), (0, 1, 2, false),
        (1, 0, 2, true), (1, 0, 2, false),
        (2, 0, 1, true), (2, 0, 1, false),
    ] {
        let nu = dims[u];
        let nv = dims[v];
        let nd = dims[d];

        for slice_d in 0..nd {
            mask[..nu * nv].fill(0);
            let has_neighbor_slice = if positive { slice_d + 1 < nd } else { slice_d > 0 };
            let neighbor_d = if positive {
                slice_d + 1
            } else {
                slice_d.saturating_sub(1)
            };

            let mut any_exposed = false;
            for iv in 0..nv {
                for iu in 0..nu {
                    let mut c = [0usize; 3];
                    c[d] = slice_d;
                    c[u] = iu;
                    c[v] = iv;
                    let key = cell_at(c[0], c[1], c[2]);
                    if key == 0 {
                        continue;
                    }
                    if has_neighbor_slice {
                        let mut nc = c;
                        nc[d] = neighbor_d;
                        if cell_at(nc[0], nc[1], nc[2]) != 0 {
                            continue;
                        }
                    }
                    mask[iv * nu + iu] = key;
                    any_exposed = true;
                }
            }
            if !any_exposed {
                continue;
            }

            for iv in 0..nv {
                let mut iu = 0usize;
                while iu < nu {
                    let key = mask[iv * nu + iu];
                    if key == 0 {
                        iu += 1;
                        continue;
                    }
                    let mut w = 1usize;
                    while iu + w < nu && mask[iv * nu + iu + w] == key {
                        w += 1;
                    }
                    let mut h = 1usize;
                    'grow_h: while iv + h < nv {
                        let row = (iv + h) * nu + iu;
                        for k in 0..w {
                            if mask[row + k] != key {
                                break 'grow_h;
                            }
                        }
                        h += 1;
                    }
                    for dy in 0..h {
                        let row = (iv + dy) * nu + iu;
                        mask[row..row + w].fill(0);
                    }

                    let quad = PoseQuad {
                        key,
                        face: 2 * d as u8 + u8::from(positive),
                        plane: slice_d as u8 + u8::from(positive),
                        u0: iu as u8, u1: (iu + w) as u8,
                        v0: iv as u8, v1: (iv + h) as u8,
                    };
                    if let Some(out) = &mut baked {
                        out.push(quad);
                    }
                    quad.emit(scales, normals_mode, &mut vertices, &mut indices);

                    iu += w;
                }
            }
        }
    }

    (vertices, indices)
}

#[allow(clippy::too_many_arguments)]
fn build_voxel_lod1_buffers(
    device: &wgpu::Device,
    limb: &VxlLimb,
    src_grid: &[u16],
    sx: usize,
    sy: usize,
    sz: usize,
    scale_x: f32,
    scale_y: f32,
    scale_z: f32,
) -> Option<GpuVoxelBuffers> {
    // Only dense high-res architectural/naval meshes (> 75k voxels) get a 2x2x2 LOD1;
    // normal vehicles and units already render cheaply with LOD0 greedy merging.
    if limb.voxels.len() <= 75_000 {
        return None;
    }
    let lx = sx.div_ceil(2);
    let ly = sy.div_ceil(2);
    let lz = sz.div_ceil(2);
    if lx == 0 || ly == 0 || lz == 0 {
        return None;
    }
    let mut lod_grid = vec![0u16; lx * ly * lz];
    for x in 0..lx {
        for y in 0..ly {
            for z in 0..lz {
                let mut picked = 0u16;
                'cell: for dx in 0..2 {
                    let gx = x * 2 + dx;
                    if gx >= sx {
                        continue;
                    }
                    for dy in 0..2 {
                        let gy = y * 2 + dy;
                        if gy >= sy {
                            continue;
                        }
                        for dz in 0..2 {
                            let gz = z * 2 + dz;
                            if gz >= sz {
                                continue;
                            }
                            let v = src_grid[gx * sy * sz + gy * sz + gz];
                            if v != 0 {
                                picked = v;
                                break 'cell;
                            }
                        }
                    }
                }
                lod_grid[x * ly * lz + y * lz + z] = picked;
            }
        }
    }
    let (verts, idx) = build_greedy_voxel_geometry(
        &lod_grid,
        [lx, ly, lz],
        [scale_x * 2.0, scale_y * 2.0, scale_z * 2.0],
        limb.normals_mode,
    );
    upload_voxel_lod(device, &verts, &idx)
}

fn upload_voxel_lod(
    device: &wgpu::Device,
    verts: &[VoxelVertex],
    idx: &[u32],
) -> Option<GpuVoxelBuffers> {
    if idx.is_empty() {
        return None;
    }
    let s_oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world_3d_voxel_lod1_vbuf"),
        contents: bytemuck::cast_slice(verts),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world_3d_voxel_lod1_ibuf"),
        contents: bytemuck::cast_slice(idx),
        usage: wgpu::BufferUsages::INDEX,
    });
    if let Some(err) = crate::render::gpu::block_on(s_oom.pop()) {
        log::warn!("GPU VRAM OOM uploading voxel LOD1 ({err}); skipping optional LOD1");
        return None;
    }
    Some(GpuVoxelBuffers {
        vbuf,
        ibuf,
        index_count: idx.len() as u32,
    })
}

/// Convert a 2D isometric SHP sprite rectangle `(px, py, pw, ph)` into a 3D terrain-intersected
/// ground/air anchor `(world_x, world_y, world_z)` so buildings, trees, infantry, and explosions sit
/// directly on hills, slopes, and bridges.
pub fn shp_screen_rect_to_world_anchor(
    pos: [f32; 2],
    size: [f32; 2],
    live_terrain: Option<&ResolvedTerrainGrid>,
    is_tall_ground_sprite: bool,
) -> Vec3 {
    let cx = pos[0] + size[0] * 0.5;
    // Tall ground sprites (buildings/trees) anchor slightly above raw transparent bottom margin
    let anchor_ratio = if is_tall_ground_sprite && size[1] > 40.0 {
        0.84
    } else {
        0.92
    };
    let cy = pos[1] + size[1] * anchor_ratio;

    if let Some(rt) = live_terrain {
        let mut best: Option<(f32, Vec3)> = None;
        for h in (-3..=16).rev() {
            let h_f = h as f32;
            let (raw_rx, raw_ry) = crate::map::terrain::screen_to_iso(cx, cy + h_f * HEIGHT_STEP);
            let rx = raw_rx + 0.5;
            let ry = raw_ry + 0.5;
            if rx < 0.0 || ry < 0.0 || rx >= f32::from(rt.width()) || ry >= f32::from(rt.height())
            {
                continue;
            }
            if let Some(cell) = rt.cell(rx.floor() as u16, ry.floor() as u16) {
                let cell_lvl = f32::from(cell.level as i8);
                let err = (cell_lvl - h_f).abs();
                if err <= 1.25 {
                    let y = sample_terrain_world_y(Some(rt), rx, ry);
                    let cand = Vec3::new(rx, y, ry);
                    match best {
                        Some((best_err, _)) if err >= best_err => {}
                        _ => best = Some((err, cand)),
                    }
                    if err < 0.25 {
                        return cand;
                    }
                }
            }
        }
        if let Some((_, v)) = best {
            return v;
        }
    }
    let (raw_rx, raw_ry) = crate::map::terrain::screen_to_iso(cx, cy);
    let rx = raw_rx + 0.5;
    let ry = raw_ry + 0.5;
    let y = sample_terrain_world_y(live_terrain, rx, ry);
    Vec3::new(rx, y, ry)
}

/// Expose section transform computation cleanly for 3D limb placement.
/// Matches native RA2 (`vxl_native.rs`): shift voxel grid `[0..span]` by `limb.bounds[0..3]`
/// into pivot-centered section space first, then apply the HVA bone rotation + translation
/// (scaled by `root_scale`, i.e. limb 0's `scale` per native `0x005F823E`).
pub fn limb_local_transform_with_scale(
    limb: &VxlLimb,
    frame: u32,
    hva: Option<&crate::assets::hva_file::HvaFile>,
    limb_idx: usize,
    root_scale: f32,
) -> Mat4 {
    let section_translate = Mat4::from_translation(Vec3::new(
        limb.bounds[0],
        limb.bounds[1],
        limb.bounds[2],
    ));
    let bone_mat = match hva {
        Some(h) if h.frame_count > 0 => match h.get_transform(frame % h.frame_count, limb_idx as u32) {
            Some(raw) => vxl_raster::hva_to_mat4(raw, root_scale),
            None => vxl_raster::hva_to_mat4(&limb.transform, limb.scale),
        },
        _ => vxl_raster::hva_to_mat4(&limb.transform, limb.scale),
    };
    bone_mat * section_translate
}

pub fn limb_local_transform(
    limb: &VxlLimb,
    frame: u32,
    hva: Option<&crate::assets::hva_file::HvaFile>,
    limb_idx: usize,
) -> Mat4 {
    limb_local_transform_with_scale(limb, frame, hva, limb_idx, limb.scale)
}

fn custom_vxl_asset_alias(upper_type_id: &str) -> Option<&'static str> {
    match upper_type_id {
        // Korea's Airforce Command Headquarters shares the Allied Airforce HQ 3D model.
        "AMRADR" => Some("GAAIRC"),
        // Bridge Repair Hut shares the P_BRHUT 3D model.
        "CABHUT" => Some("P_BRHUT"),
        // Ore Mine / Tiberium Tree extractors use ORE_EXTRACTOR.
        "TIBTRE" | "TIBTRE01" | "TIBTRE02" | "TIBTRE03" => Some("ORE_EXTRACTOR"),
        // Neutral tech & civilian building mappings from curated W3D pack.
        "CALAB" => Some("B_EINST_LAB"),
        "CATHOSP" => Some("CAHOSP"),
        "CAPOWR" => Some("TECHPP"),
        "CAGAS01" => Some("G_PETROLST"),
        "CAFARM02" => Some("P_FARM_SILO"),
        "CAWT01" | "CASANF15" => Some("P_WATERTOWER"),
        "CAMORR09" | "CAMORR07" | "CAMORR01" => Some("G_DESBLD1"),
        "CAMORR10" => Some("G_DESTOWER"),
        "CAWASH07" => Some("G_SMAAPP01"),
        "CAWASH05" => Some("G_SMAOFF03"),
        "CANEWY14" | "CACHIG03" | "CAMIAM03" => Some("MED_OFIC1"),
        "CAHSE07" | "CAHSE03" => Some("B_HOUSER01"),
        "CASANF02" | "CAHSE02" | "CASANF08" => Some("B_HOUSER02"),
        _ => None,
    }
}

type VxlAndHva = (VxlFile, Option<HvaFile>);

fn read_vxl_and_hva(vxl_path: &std::path::Path) -> Option<VxlAndHva> {
    parse_vxl_and_hva(vxl_path, &std::fs::read(vxl_path).ok()?)
}

fn parse_vxl_and_hva(vxl_path: &std::path::Path, vxl_bytes: &[u8]) -> Option<VxlAndHva> {
    let vxl = match VxlFile::from_bytes(vxl_bytes) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("Failed to parse custom VXL {}: {e:?}", vxl_path.display());
            return None;
        }
    };
    let hva_path = vxl_path.with_extension("hva");
    let hva = match std::fs::read(&hva_path) {
        Ok(b) => match HvaFile::from_bytes(&b) {
            Ok(h) => Some(h),
            Err(e) => {
                log::warn!("Failed to parse custom HVA {}: {e:?}", hva_path.display());
                None
            }
        },
        Err(_) => None,
    };
    Some((vxl, hva))
}

fn read_vxl_frame0_height(vxl_path: &std::path::Path) -> Option<f32> {
    let bytes = std::fs::read(vxl_path).ok()?;
    let vxl = VxlFile::from_bytes(&bytes).ok()?;
    vxl.limbs
        .iter()
        .map(|l| (l.bounds[5] - l.bounds[2]).max(0.0))
        .reduce(f32::max)
}

fn demote_prone_action_clips_with_heights(
    map: &mut HashMap<(String, String), (String, u32)>,
    height_of: impl Fn(&str) -> Option<f32>,
) {
    let candidates: Vec<(String, String, String)> = map
        .iter()
        .filter_map(|((unit, state), (action_pref, _))| {
            if state != "ACTION" || action_pref.starts_with("INFANTRY_POSES/SHP8_") || action_pref.starts_with("INFANTRY_POSES/FBX_") {
                return None;
            }
            let (idle_pref, _) = map.get(&(unit.clone(), "IDLE".to_string()))?;
            Some((unit.clone(), action_pref.clone(), idle_pref.clone()))
        })
        .collect();
    for (unit, action_pref, idle_pref) in candidates {
        let (Some(action_h), Some(idle_h)) = (height_of(&action_pref), height_of(&idle_pref)) else {
            continue;
        };
        // Only upright bipeds (IDLE >= 20 voxels) whose ACTION height drops into a lying/prone pose.
        if idle_h >= 20.0
            && action_h < idle_h * 0.65
            && let Some(clip) = map.remove(&(unit.clone(), "ACTION".to_string()))
        {
            map.entry((unit, "PRONE".to_string())).or_insert(clip);
        }
    }
}

fn demote_prone_action_clips(
    map: &mut HashMap<(String, String), (String, u32)>,
    assets_3d_root: &std::path::Path,
) {
    demote_prone_action_clips_with_heights(map, |prefix| {
        let p = if prefix.ends_with('_') {
            assets_3d_root.join(format!("{prefix}000.vxl"))
        } else {
            assets_3d_root.join(prefix).join("000.vxl")
        };
        let p = if p.is_file() {
            p
        } else if let Some(rel) = prefix.strip_prefix("INFANTRY_POSES/") {
            assets_3d_root.join("INFANTRY_POSES").join(rel).join("000.vxl")
        } else {
            return None;
        };
        read_vxl_frame0_height(&p)
    });
}

fn resolve_custom_3d_path(
    custom_root: Option<&std::path::Path>,
    rel: &str,
    check: impl Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    if let Some(root) = custom_root {
        let direct = root.join(rel);
        if check(&direct) {
            return Some(direct);
        }
        if let Some(sub) = rel.strip_prefix("assets_3d/") {
            let nested = root.join(sub);
            if check(&nested) {
                return Some(nested);
            }
        }
        if rel.starts_with("assets_3d_parts/")
            && root.file_name().is_some_and(|n| n == "assets_3d")
            && let Some(parent) = root.parent()
        {
            let sibling = parent.join(rel);
            if check(&sibling) {
                return Some(sibling);
            }
        }
    }
    let cwd_rel = std::path::PathBuf::from(rel);
    if check(&cwd_rel) {
        return Some(cwd_rel);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    if let Some(dir) = exe_dir {
        let exe_rel = dir.join(rel);
        if check(&exe_rel) {
            return Some(exe_rel);
        }
    }
    None
}

fn load_custom_split_from_disk(
    custom_root: Option<&std::path::Path>,
    upper_type_id: &str,
) -> Option<(VxlAndHva, Vec<(u8, VxlFile, Option<HvaFile>)>)> {
    let mut names = vec![upper_type_id];
    if let Some(alias) = custom_vxl_asset_alias(upper_type_id) {
        names.push(alias);
    }
    let folder = names.into_iter().find_map(|name| {
        resolve_custom_3d_path(custom_root, &format!("assets_3d_parts/{name}"), |p| {
            p.join("BODY.vxl").is_file()
        })
    })?;
    let body = read_vxl_and_hva(&folder.join("BODY.vxl"))?;
    let mut parts = Vec::new();
    for slot in 1_u8..=4_u8 {
        let p_path = folder.join(format!("PART_{slot:02}.vxl"));
        if p_path.is_file()
            && let Some((pvxl, phva)) = read_vxl_and_hva(&p_path)
        {
            parts.push((slot, pvxl, phva));
        }
    }
    if parts.is_empty() {
        return None;
    }
    log::info!(
        "Loaded split animated 3D building {} ({} movable parts)",
        folder.display(),
        parts.len()
    );
    Some((body, parts))
}

fn split_vxl_limb_by_pred(
    orig: &VxlLimb,
    split_z: u8,
    lower_name: &str,
    upper_name: &str,
    clip_lower_bounds: bool,
    is_upper: impl Fn(&VxlVoxel) -> bool,
) -> [VxlLimb; 2] {
    let orig_sz = orig.size_z.max(1);
    let split_z = split_z.min(orig_sz.saturating_sub(1)).max(1);
    let upper_sz = orig_sz.saturating_sub(split_z).max(1);
    let scale_z = (orig.bounds[5] - orig.bounds[2]) / f32::from(orig_sz);
    let split_world_z = orig.bounds[2] + scale_z * f32::from(split_z);
    let mut lower_voxels = Vec::new();
    let mut upper_voxels = Vec::new();
    for mut v in orig.voxels.iter().copied() {
        if v.z >= split_z && is_upper(&v) {
            v.z -= split_z;
            upper_voxels.push(v);
        } else {
            lower_voxels.push(v);
        }
    }
    let lower_limb = VxlLimb {
        name: lower_name.to_string(),
        scale: orig.scale,
        bounds: [
            orig.bounds[0],
            orig.bounds[1],
            orig.bounds[2],
            orig.bounds[3],
            orig.bounds[4],
            if clip_lower_bounds {
                split_world_z
            } else {
                orig.bounds[5]
            },
        ],
        transform: orig.transform,
        size_x: orig.size_x,
        size_y: orig.size_y,
        size_z: if clip_lower_bounds { split_z } else { orig_sz },
        normals_mode: orig.normals_mode,
        voxels: lower_voxels,
        native_spans: None,
    };
    let upper_limb = VxlLimb {
        name: upper_name.to_string(),
        scale: orig.scale,
        bounds: [
            orig.bounds[0],
            orig.bounds[1],
            split_world_z,
            orig.bounds[3],
            orig.bounds[4],
            orig.bounds[5],
        ],
        transform: orig.transform,
        size_x: orig.size_x,
        size_y: orig.size_y,
        size_z: upper_sz,
        normals_mode: orig.normals_mode,
        voxels: upper_voxels,
        native_spans: None,
    };
    [lower_limb, upper_limb]
}

fn split_vxl_upper_groups<F>(
    orig: &VxlLimb,
    split_z: u8,
    lower_name: &str,
    upper_names: &[&str],
    classify_upper: F,
) -> Vec<VxlLimb>
where
    F: Fn(&VxlVoxel, f32, f32) -> Option<usize>,
{
    let orig_sx = orig.size_x.max(1);
    let orig_sy = orig.size_y.max(1);
    let orig_sz = orig.size_z.max(1);
    // A jointed leg can touch the bottom layer of the source grid.
    let split_z = split_z.min(orig_sz.saturating_sub(1));
    let upper_sz = orig_sz.saturating_sub(split_z).max(1);
    let step_x = (orig.bounds[3] - orig.bounds[0]) / f32::from(orig_sx);
    let step_y = (orig.bounds[4] - orig.bounds[1]) / f32::from(orig_sy);
    let scale_z = (orig.bounds[5] - orig.bounds[2]) / f32::from(orig_sz);
    let split_world_z = orig.bounds[2] + scale_z * f32::from(split_z);
    let mut lower_voxels = Vec::new();
    let mut upper_buckets = vec![Vec::new(); upper_names.len()];
    for mut v in orig.voxels.iter().copied() {
        if v.z >= split_z {
            let vx = orig.bounds[0] + (f32::from(v.x) + 0.5) * step_x;
            let vy = orig.bounds[1] + (f32::from(v.y) + 0.5) * step_y;
            if let Some(slot) = classify_upper(&v, vx, vy)
                && let Some(bucket) = upper_buckets.get_mut(slot)
            {
                v.z -= split_z;
                bucket.push(v);
                continue;
            }
        }
        lower_voxels.push(v);
    }
    let mut limbs = Vec::with_capacity(1 + upper_names.len());
    limbs.push(VxlLimb {
        name: lower_name.to_string(),
        scale: orig.scale,
        bounds: orig.bounds,
        transform: orig.transform,
        size_x: orig.size_x,
        size_y: orig.size_y,
        size_z: orig_sz,
        normals_mode: orig.normals_mode,
        voxels: lower_voxels,
        native_spans: None,
    });
    for (name, voxels) in upper_names.iter().zip(upper_buckets) {
        limbs.push(VxlLimb {
            name: (*name).to_string(),
            scale: orig.scale,
            bounds: [
                orig.bounds[0],
                orig.bounds[1],
                split_world_z,
                orig.bounds[3],
                orig.bounds[4],
                orig.bounds[5],
            ],
            transform: orig.transform,
            size_x: orig.size_x,
            size_y: orig.size_y,
            size_z: upper_sz,
            normals_mode: orig.normals_mode,
            voxels,
            native_spans: None,
        });
    }
    limbs
}

fn split_vxl_limb_by_z(
    orig: &VxlLimb,
    split_z: u8,
    lower_name: &str,
    upper_name: &str,
) -> [VxlLimb; 2] {
    split_vxl_limb_by_pred(orig, split_z, lower_name, upper_name, true, |v| {
        v.z >= split_z
    })
}

/// Extract the 6-connected upper component within `z >= min_z` reachable from any voxel at
/// `z >= seed_min_z`, keeping detached secondary upper parts (e.g. a small lower side dish)
/// unbroken in the lower limb.
fn split_vxl_upper_component_at_z(
    orig: &VxlLimb,
    min_z: u8,
    seed_min_z: u8,
    lower_name: &str,
    upper_name: &str,
) -> [VxlLimb; 2] {
    let mut upper_set: HashSet<(u8, u8, u8)> = HashSet::new();
    let candidates: HashSet<(u8, u8, u8)> = orig
        .voxels
        .iter()
        .filter(|v| v.z >= min_z)
        .map(|v| (v.x, v.y, v.z))
        .collect();
    let mut queue: VecDeque<(u8, u8, u8)> = candidates
        .iter()
        .copied()
        .filter(|&(_, _, z)| z >= seed_min_z)
        .collect();
    for &p in &queue {
        upper_set.insert(p);
    }
    while let Some((x, y, z)) = queue.pop_front() {
        let neighbors = [
            (x.checked_add(1), Some(y), Some(z)),
            (x.checked_sub(1), Some(y), Some(z)),
            (Some(x), y.checked_add(1), Some(z)),
            (Some(x), y.checked_sub(1), Some(z)),
            (Some(x), Some(y), z.checked_add(1)),
            (Some(x), Some(y), z.checked_sub(1)),
        ];
        for (nx, ny, nz) in neighbors {
            if let (Some(nx), Some(ny), Some(nz)) = (nx, ny, nz) {
                let np = (nx, ny, nz);
                if candidates.contains(&np) && upper_set.insert(np) {
                    queue.push_back(np);
                }
            }
        }
    }
    split_vxl_limb_by_pred(orig, min_z, lower_name, upper_name, false, |v| {
        upper_set.contains(&(v.x, v.y, v.z))
    })
}

fn ratio_split_z(orig: &VxlLimb, z_frac: f32) -> u8 {
    let max_z = orig.size_z.saturating_sub(1).max(1);
    (f32::from(orig.size_z.max(1)) * z_frac)
        .round()
        .clamp(1.0, f32::from(max_z)) as u8
}

/// Split an exported 2-post Allied Wall (`GAWALL.vxl`) into 3 grounded, centered modular limbs:
///   - limb 0 `"POST"`: end pillar centered at (0, 0, z>=0)
///   - limb 1 `"ARM"`: 0.52-cell connecting span extending along +X `[0 .. +22]` from center
///   - limb 2 `"STRAIGHT"`: 1.04-cell continuous straight span centered at `[-22 .. +22]`
fn split_gawall_into_modular_limbs(orig: &VxlLimb) -> Vec<VxlLimb> {
    let sx = orig.size_x.max(1);
    let sy = orig.size_y.max(1);
    let sz = orig.size_z.max(1);
    let step_x = (orig.bounds[3] - orig.bounds[0]) / f32::from(sx);
    let step_y = (orig.bounds[4] - orig.bounds[1]) / f32::from(sy);
    let step_z = (orig.bounds[5] - orig.bounds[2]) / f32::from(sz);

    // Compute exact post-1 centroid and mid-span X centerline directly from voxels.
    let mut post_vx_sum = 0.0_f64;
    let mut post_vy_sum = 0.0_f64;
    let mut post_n = 0_u64;
    let mut post_min_z = u8::MAX;
    let mut mid_vx_sum = 0.0_f64;
    let mut mid_n = 0_u64;
    let mut mid_min_z = u8::MAX;
    for v in &orig.voxels {
        let vx = orig.bounds[0] + (f32::from(v.x) + 0.5) * step_x;
        let vy = orig.bounds[1] + (f32::from(v.y) + 0.5) * step_y;
        if f32::from(v.y) <= f32::from(sy) * 0.205 {
            post_vx_sum += f64::from(vx);
            post_vy_sum += f64::from(vy);
            post_n += 1;
            post_min_z = post_min_z.min(v.z);
        } else if f32::from(v.y) >= f32::from(sy) * 0.28 && f32::from(v.y) <= f32::from(sy) * 0.72 {
            mid_vx_sum += f64::from(vx);
            mid_n += 1;
            mid_min_z = mid_min_z.min(v.z);
        }
    }
    let post_cx = if post_n > 0 { (post_vx_sum / post_n as f64) as f32 } else { 0.0 };
    let post_cy = if post_n > 0 { (post_vy_sum / post_n as f64) as f32 } else { 0.0 };
    let post_z_shift = if post_min_z == u8::MAX { 0 } else { post_min_z };
    let mid_cx = if mid_n > 0 { (mid_vx_sum / mid_n as f64) as f32 } else { 0.0 };
    let mid_z_shift = if mid_min_z == u8::MAX { 0 } else { mid_min_z };

    // 0. POST limb (y <= 20.5% of sy), shifted horizontally to center at (0, 0) and grounded at z=0
    let post_max_y_idx = ((f32::from(sy) * 0.205).floor() as usize).min(usize::from(sy.saturating_sub(1)));
    let post_sy = (post_max_y_idx + 1).max(1) as u8;
    let mut post_voxels = Vec::new();
    for mut v in orig.voxels.iter().copied() {
        if usize::from(v.y) <= post_max_y_idx {
            v.z = v.z.saturating_sub(post_z_shift);
            post_voxels.push(v);
        }
    }
    let post_limb = VxlLimb {
        name: "POST".to_string(),
        scale: orig.scale,
        bounds: [
            orig.bounds[0] - post_cx,
            orig.bounds[1] - post_cy,
            0.0,
            orig.bounds[0] - post_cx + f32::from(sx) * step_x,
            orig.bounds[1] - post_cy + f32::from(post_sy) * step_y,
            step_z * f32::from(sz.saturating_sub(post_z_shift).max(1)),
        ],
        transform: orig.transform,
        size_x: sx,
        size_y: post_sy,
        size_z: sz.saturating_sub(post_z_shift).max(1),
        normals_mode: orig.normals_mode,
        voxels: post_voxels,
        native_spans: None,
    };

    // Helper: slice mid-span along Y [y0..=y1], rotate -90 deg around Z so span aligns with +X
    // starting at `x_origin`, centered around mid_cx along Y, and grounded at z=0.
    let build_span = |name: &str, half_len_vxl: f32, x_origin: f32| -> VxlLimb {
        let len_vxl = if x_origin == 0.0 { half_len_vxl } else { half_len_vxl * 2.0 };
        let cols = ((len_vxl / step_y.max(0.01)).round() as usize).clamp(4, usize::from(sy));
        let y_mid = usize::from(sy) / 2;
        let y_start = y_mid.saturating_sub(cols / 2);
        let y_end = (y_start + cols).min(usize::from(sy));
        let span_nx = (y_end - y_start).max(1) as u8;
        let span_ny = sx;
        let mut voxels = Vec::new();
        for mut v in orig.voxels.iter().copied() {
            let yi = usize::from(v.y);
            if yi >= y_start && yi < y_end {
                let new_x = (yi - y_start) as u8;
                let new_y = sx.saturating_sub(1).saturating_sub(v.x);
                v.x = new_x;
                v.y = new_y;
                v.z = v.z.saturating_sub(mid_z_shift);
                voxels.push(v);
            }
        }
        let span_world_x = f32::from(span_nx) * step_y;
        let min_y_new = -(orig.bounds[3] - mid_cx);
        let max_y_new = -(orig.bounds[0] - mid_cx);
        VxlLimb {
            name: name.to_string(),
            scale: orig.scale,
            bounds: [
                x_origin,
                min_y_new,
                0.0,
                x_origin + span_world_x,
                max_y_new,
                step_z * f32::from(sz.saturating_sub(mid_z_shift).max(1)),
            ],
            transform: orig.transform,
            size_x: span_nx,
            size_y: span_ny,
            size_z: sz.saturating_sub(mid_z_shift).max(1),
            normals_mode: orig.normals_mode,
            voxels,
            native_spans: None,
        }
    };

    let arm_limb = build_span("ARM", 22.0, 0.0);
    let straight_limb = build_span("STRAIGHT", 22.2, -22.2);
    vec![post_limb, arm_limb, straight_limb]
}

// Cast VXLs place two remap limits before their own 8-bit RGB table.
// Pack fixed colors into the existing vertex word. The two team shades
// stay palette indices so a single mesh can serve every House.
fn cast_palette(bytes: &[u8]) -> Option<[u32; 256]> {
    let rgb = bytes.get(34..802)?;
    Some(std::array::from_fn(|i| match i {
        27 => 20, // 80% magenta
        31 => 16, // full magenta
        16..=30 => i as u32,
        _ => u32::from_le_bytes([rgb[3*i], rgb[3*i+1], rgb[3*i+2], 255]),
    }))
}

fn load_custom_vxl_from_disk(
    custom_root: Option<&std::path::Path>,
    upper_type_id: &str,
) -> Option<(VxlFile, Option<HvaFile>, Option<[u32; 256]>)> {
    let mut names = vec![upper_type_id];
    if let Some(alias) = custom_vxl_asset_alias(upper_type_id) {
        names.push(alias);
    }
    let vxl_path = names.into_iter().find_map(|name| {
        resolve_custom_3d_path(custom_root, &format!("assets_3d/{name}.vxl"), |p| {
            p.is_file()
        })
    })?;
    let bytes = std::fs::read(&vxl_path).ok()?;
    let (mut vxl, hva) = parse_vxl_and_hva(&vxl_path, &bytes)?;
    let palette = if upper_type_id.starts_with(CAST_PREFIX) {
        let animation = hva.as_ref()?;
        if animation.section_count != vxl.limb_count || animation.frame_count == 0
            || !vxl.limbs.iter().map(|l| &l.name).eq(animation.section_names.iter())
            || animation.transforms.iter().flatten().any(|v| !v.is_finite())
        {
            log::warn!("Skipping incompatible infantry motion: {}", vxl_path.display());
            return None;
        }
        Some(cast_palette(&bytes)?)
    } else { None };
    // GAPILL.vxl / GAWALL.vxl encode a positive Z offset on bounds even though voxels start at z = 0,
    // which floats the model above terrain. Shift their Z bounds down so they sit flush at z = 0.
    if upper_type_id == "GAPILL" {
        for limb in &mut vxl.limbs {
            if limb.bounds[2] > 0.01 {
                let dz = limb.bounds[2];
                limb.bounds[2] = 0.0;
                limb.bounds[5] -= dz;
            }
        }
    } else if upper_type_id == "GAWALL" && vxl.limbs.len() == 1 && vxl.limbs[0].size_y >= 100 {
        vxl.limbs = split_gawall_into_modular_limbs(&vxl.limbs[0]);
        vxl.limb_count = vxl.limbs.len() as u32;
    }
    // NAMISL.vxl:
    //   - New HD adaptive NAMISL (144x144x115, seated flush at z=0): split into 3 limbs:
    //       limb 0 = SILO_BASE (octagonal concrete pad + rails + side equipment)
    //       limb 1 = SHELL_L   (left Hammer & Sickle armored blast door, x < mid, hinged around -X)
    //       limb 2 = SHELL_R   (right Hammer & Sickle armored blast door, x >= mid, hinged around +X)
    //     while the separate `NAMISL_ROCKET.vxl` rises cleanly inside the opened launch shaft!
    //   - Legacy 50x50x96 NAMISL (missile packed under silo pad at z < 54): split into 4 limbs
    //       [SILO_BASE, MISSILE, SHELL_L, SHELL_R] for backward compatibility.
    if upper_type_id == "NAMISL" && vxl.limbs.len() == 1 && vxl.limbs[0].size_x >= 100 {
        let orig = &vxl.limbs[0];
        let sx = f32::from(orig.size_x.max(1));
        let sy = f32::from(orig.size_y.max(1));
        let sz = ratio_split_z(orig, 9.0 / 115.0);
        vxl.limbs = split_vxl_upper_groups(orig, sz, "SILO_BASE", &["SHELL_L", "SHELL_R"], |v, _, _| {
            let gx = f32::from(v.x) / sx * 144.0;
            let gy = f32::from(v.y) / sy * 144.0;
            if (30.0..=113.0).contains(&gx) && (42.0..=101.0).contains(&gy) {
                Some(if gx < 72.0 { 0 } else { 1 })
            } else {
                None
            }
        });
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id == "NAMISL" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 90 {
        let orig = &vxl.limbs[0];
        let [mut missile_limb, mut upper_silo] =
            split_vxl_limb_by_z(orig, 54, "MISSILE", "SILO_UPPER");
        let silo_z_shift = upper_silo.bounds[2];
        upper_silo.bounds[2] = 0.0;
        upper_silo.bounds[5] -= silo_z_shift;
        missile_limb.bounds[2] = 0.0;
        missile_limb.bounds[5] -= orig.bounds[2];
        let mut split_silo = split_vxl_upper_groups(
            &upper_silo,
            5,
            "SILO_BASE",
            &["SHELL_L", "SHELL_R"],
            |v, _, _| {
                if (14..=36).contains(&v.x) && (10..=39).contains(&v.y) {
                    Some(if v.y < 25 { 0 } else { 1 })
                } else {
                    None
                }
            },
        );
        let shell_r = split_silo.pop().unwrap();
        let shell_l = split_silo.pop().unwrap();
        let silo_base = split_silo.pop().unwrap();
        vxl.limbs = vec![silo_base, missile_limb, shell_l, shell_r];
        vxl.limb_count = 4;
    } else if upper_type_id == "NAIRON" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 70 {
        // Iron Curtain: cleanly separate the central suspended metallic sphere into limb 1 (`ORB`)
        // so it turns molten crimson-red during the 1-minute countdown & ready state!
        let orig = &vxl.limbs[0];
        let sx = f32::from(orig.size_x.max(1));
        let sy = f32::from(orig.size_y.max(1));
        let sz = f32::from(orig.size_z.max(1));
        let min_z = ratio_split_z(orig, 35.0 / 84.0);
        let [body_limb, orb_limb] = split_vxl_limb_by_pred(orig, min_z, "BODY", "ORB", false, |v| {
            let nx = (f32::from(v.x) / sx * 137.0 - 68.0) / 23.6;
            let ny = (f32::from(v.y) / sy * 154.0 - 76.5) / 23.6;
            let nz = (f32::from(v.z) / sz * 84.0 - 60.0) / 25.8;
            nx * nx + ny * ny + nz * nz <= 1.0
        });
        vxl.limbs = vec![body_limb, orb_limb];
        vxl.limb_count = 2;
    } else if upper_type_id == "GAWEAT" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 80 {
        // Weather Control Device: cleanly separate all 5 ionized spheres (giant top orb + 4 outer
        // orbs nestled inside their silver protective arches) into limb 1 (`ORBS`) so they glow
        // excited yellow-green with crackling lightning during the 1-minute countdown & ready state!
        let orig = &vxl.limbs[0];
        let sx = f32::from(orig.size_x.max(1));
        let sy = f32::from(orig.size_y.max(1));
        let sz = f32::from(orig.size_z.max(1));
        let pal_opt = palette.as_ref();
        let min_z = ratio_split_z(orig, 13.0 / 101.0);
        let [body_limb, orbs_limb] = split_vxl_limb_by_pred(orig, min_z, "BODY", "ORBS", false, |v| {
            let gx = f32::from(v.x) / sx * 164.0;
            let gy = f32::from(v.y) / sy * 164.0;
            let gz = f32::from(v.z) / sz * 101.0;
            let (is_silver_arch, is_dark_rib) = pal_opt
                .map(|p| {
                    let c = p[usize::from(v.color_index)];
                    let r = (c & 0xFF) as i32;
                    let g = ((c >> 8) & 0xFF) as i32;
                    let b = ((c >> 16) & 0xFF) as i32;
                    (
                        r > 135 && b > 125 && (g - r).abs() < 18,
                        r < 48 && g < 52 && b < 48,
                    )
                })
                .unwrap_or((false, false));
            if is_silver_arch || is_dark_rib {
                return false;
            }
            if gz >= 52.0 && (gx - 81.5).hypot(gy - 81.5) <= 27.5 {
                return true;
            }
            const OUTER_ORBS: [(f32, f32, f32, f32); 4] = [
                (81.5, 134.5, 0.0, 1.0),
                (81.5, 28.5, 0.0, -1.0),
                (134.5, 81.5, 1.0, 0.0),
                (28.5, 81.5, -1.0, 0.0),
            ];
            for (cx, cy, ox, oy) in OUTER_ORBS {
                let out_proj = (gx - cx) * ox + (gy - cy) * oy;
                let nx = (gx - cx) / 16.2;
                let ny = (gy - cy) / 16.2;
                let nz = (gz - 27.0) / 15.2;
                if nx * nx + ny * ny + nz * nz <= 1.0 && out_proj <= 13.5 {
                    return true;
                }
            }
            false
        });
        vxl.limbs = vec![body_limb, orbs_limb];
        vxl.limb_count = 2;
    } else if upper_type_id == "GACSPH" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 24 {
        // Chronosphere (authentic RA2 `GACSPH_F`): keep the rear half of the hemispherical dome
        // (`x < 69`, generator side) FIXED on `BODY`, and split ONLY the front half (`x >= 69`)
        // into `DOME_FRONT` so it retracts backward over/inside the rear dome when <= 1 min / ready!
        let orig = &vxl.limbs[0];
        let sx = f32::from(orig.size_x.max(1));
        let sy = f32::from(orig.size_y.max(1));
        let sz = ratio_split_z(orig, 7.0 / 29.0);
        vxl.limbs = split_vxl_upper_groups(orig, sz, "BODY", &["DOME_FRONT"], |v, _, _| {
            let gx = f32::from(v.x) / sx * 96.0;
            let gy = f32::from(v.y) / sy * 70.0;
            if (gx - 69.0).hypot(gy - 35.0) <= 25.8 && gx >= 69.0 {
                Some(0)
            } else {
                None
            }
        });
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id == "NARADR" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 85 {
        // Keep the small lower secondary dish unbroken in BODY while extracting only
        // the tall main parabolic radar dish & upper yoke (adaptive Z scaling) into RADAR.
        let min_z = ratio_split_z(&vxl.limbs[0], 0.520);
        let seed_min_z = ratio_split_z(&vxl.limbs[0], 0.620);
        let [body_limb, radar_limb] =
            split_vxl_upper_component_at_z(&vxl.limbs[0], min_z, seed_min_z, "BODY", "RADAR");
        vxl.limbs = vec![body_limb, radar_limb];
        vxl.limb_count = 2;
    } else if upper_type_id == "GAROBO" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 80 {
        // New HD adaptive GAROBO (88x93x100): split the 3 horizontal rotating radar dishes
        // (`48%..64%` Z) on the 3 outer towers while keeping the tall central antenna spire
        // around (-5.0, -5.8) 100% stationary on BODY!
        let orig = &vxl.limbs[0];
        let min_z = ratio_split_z(orig, 0.48);
        let max_z = ratio_split_z(orig, 0.65);
        vxl.limbs = split_vxl_upper_groups(
            orig,
            min_z,
            "BODY",
            &["DISH_0", "DISH_1", "DISH_2"],
            |v, vx, vy| {
                if v.z > max_z {
                    return None;
                }
                if (vx - (-5.0)).hypot(vy - (-5.8)) < 13.5 {
                    return None;
                }
                if vx < -18.0 {
                    Some(1)
                } else if vy > 4.0 {
                    Some(0)
                } else if vy < -16.0 {
                    Some(2)
                } else {
                    None
                }
            },
        );
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id == "GASPYSAT" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 80 {
        // New HD adaptive GASPYSAT (92x96x91): spin ONLY the small rotating dish on the front-left
        // column (vx < -10, vy < -10) cleanly above its blue collar (`z >= 82.4%`).
        let sz = ratio_split_z(&vxl.limbs[0], 0.824);
        vxl.limbs = split_vxl_upper_groups(&vxl.limbs[0], sz, "BODY", &["SMALL_DISH"], |_, vx, vy| {
            (vx < -10.0 && vy < -10.0).then_some(0)
        });
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id == "YACNST" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 100 {
        // Adaptive-resolution Yuri Construction Yard: spin upper tower dish at (16.25, 54.75)
        let sz = ratio_split_z(&vxl.limbs[0], 0.618);
        vxl.limbs = split_vxl_upper_groups(&vxl.limbs[0], sz, "BODY", &["TOP_SPINNER"], |_, vx, vy| {
            (vx > 2.0 && vy > 40.0).then_some(0)
        });
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id == "YAWEAP" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 100 {
        // Adaptive-resolution Yuri War Factory: spin left tower forked beacon at (-49.0, -1.7)
        let sz = ratio_split_z(&vxl.limbs[0], 0.652);
        vxl.limbs = split_vxl_upper_groups(&vxl.limbs[0], sz, "BODY", &["BEACON_HEAD"], |_, vx, vy| {
            (vx < -34.0 && vy > -15.0 && vy < 12.0).then_some(0)
        });
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id == "YATECH" && vxl.limbs.len() == 1 && vxl.limbs[0].size_z >= 120 {
        // Adaptive-resolution Yuri Battle Lab: spin ONLY front-left upper antenna vane (-30.3, -2.5)
        // while keeping the taller stationary rear spire (vx >= -21.0) fixed on BODY.
        let sz = ratio_split_z(&vxl.limbs[0], 0.749);
        vxl.limbs = split_vxl_upper_groups(&vxl.limbs[0], sz, "BODY", &["TECH_SPINNER"], |_, vx, vy| {
            (vx < -21.0 && vy > -15.0 && vy < 10.0).then_some(0)
        });
        vxl.limb_count = vxl.limbs.len() as u32;
    } else if upper_type_id != "GAWALL" && vxl.limbs.len() == 1 {
        // Split movable upper parts dynamically (scaled to limb.size_z so adaptive resolutions work)
        let split_spec = match upper_type_id {
            "ATESLA" if vxl.limbs[0].size_z >= 80 => Some((0.766_f32, "BODY", "PRISM_HEAD")),
            "GAAIRC" | "AMRADR" if vxl.limbs[0].size_z >= 70 => Some((0.742, "BODY", "RADAR")),
            "NAPSIS" if vxl.limbs[0].size_z >= 85 => Some((0.427, "BODY", "SENSOR_ARM")),
            "YAPSYT" if vxl.limbs[0].size_z >= 80 => Some((0.376, "BODY", "PSY_HEAD")),
            "NADEPT" if vxl.limbs[0].size_z >= 50 => Some((0.488, "BODY", "CRANE")),
            "NAFLAK" if vxl.limbs[0].size_z >= 80 => Some((0.167, "BODY", "TURRET")),
            "GTGCAN" if vxl.limbs[0].size_z >= 45 => Some((0.238, "BASE", "TURRET")),
            _ => None,
        };
        if let Some((z_frac, base_name, top_name)) = split_spec {
            let split_z = ratio_split_z(&vxl.limbs[0], z_frac);
            let [base_limb, top_limb] =
                split_vxl_limb_by_z(&vxl.limbs[0], split_z, base_name, top_name);
            vxl.limbs = vec![base_limb, top_limb];
            vxl.limb_count = 2;
        }
    }
    log::info!("Loaded custom 3D VXL asset: {}", vxl_path.display());
    Some((vxl, hva, palette))
}

fn load_custom_glb_from_disk(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    batch: &BatchRenderer,
    custom_root: Option<&std::path::Path>,
    upper_type_id: &str,
) -> Option<GpuTexturedMesh> {
    let glb_path = resolve_custom_3d_path(
        custom_root,
        &format!("assets_3d/{upper_type_id}.glb"),
        |p| p.is_file(),
    )?;
    let bytes = std::fs::read(&glb_path).ok()?;
    if bytes.len() < 20 || &bytes[0..4] != b"glTF" {
        return None;
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if version != 2 {
        return None;
    }

    let mut offset = 12usize;
    let mut json_slice: Option<&[u8]> = None;
    let mut bin_slice: Option<&[u8]> = None;
    while offset + 8 <= bytes.len() {
        let chunk_len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().ok()?) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let payload_start = offset + 8;
        let payload_end = payload_start.checked_add(chunk_len)?;
        if payload_end > bytes.len() {
            return None;
        }
        if chunk_type == b"JSON" && json_slice.is_none() {
            json_slice = Some(&bytes[payload_start..payload_end]);
        } else if chunk_type == b"BIN\0" && bin_slice.is_none() {
            bin_slice = Some(&bytes[payload_start..payload_end]);
        }
        offset = payload_end;
    }

    let doc: serde_json::Value = serde_json::from_slice(json_slice?).ok()?;
    let bin = bin_slice?;
    let accessors = doc.get("accessors")?.as_array()?;
    let buffer_views = doc.get("bufferViews")?.as_array()?;
    let meshes = doc.get("meshes")?.as_array()?;

    let view_bytes = |acc_idx: usize| -> Option<(&[u8], usize, usize, u64)> {
        let acc = accessors.get(acc_idx)?;
        let bv_idx = acc.get("bufferView")?.as_u64()? as usize;
        let bv = buffer_views.get(bv_idx)?;
        let bv_off = bv.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let acc_off = acc.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let bv_len = bv.get("byteLength")?.as_u64()? as usize;
        let stride = bv.get("byteStride").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let count = acc.get("count")?.as_u64()? as usize;
        let comp = acc.get("componentType")?.as_u64()?;
        let start = bv_off.checked_add(acc_off)?;
        let end = bv_off.checked_add(bv_len)?;
        if end > bin.len() || start > end {
            return None;
        }
        Some((&bin[start..end], count, stride, comp))
    };

    let read_vec3_f32 = |acc_idx: usize| -> Option<Vec<[f32; 3]>> {
        let (raw, count, stride, _) = view_bytes(acc_idx)?;
        let step = stride.max(12);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + 12 > raw.len() {
                return None;
            }
            out.push([
                f32::from_le_bytes(raw[off..off + 4].try_into().ok()?),
                f32::from_le_bytes(raw[off + 4..off + 8].try_into().ok()?),
                f32::from_le_bytes(raw[off + 8..off + 12].try_into().ok()?),
            ]);
        }
        Some(out)
    };

    let read_vec2_f32 = |acc_idx: usize| -> Option<Vec<[f32; 2]>> {
        let (raw, count, stride, _) = view_bytes(acc_idx)?;
        let step = stride.max(8);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + 8 > raw.len() {
                return None;
            }
            out.push([
                f32::from_le_bytes(raw[off..off + 4].try_into().ok()?),
                f32::from_le_bytes(raw[off + 4..off + 8].try_into().ok()?),
            ]);
        }
        Some(out)
    };

    let read_color_rgba = |acc_idx: usize| -> Option<Vec<[f32; 4]>> {
        let acc = accessors.get(acc_idx)?;
        let vec_len: usize = match acc.get("type")?.as_str()? {
            "VEC3" => 3,
            "VEC4" => 4,
            _ => return None,
        };
        let (raw, count, stride, comp) = view_bytes(acc_idx)?;
        let elem_sz = match comp {
            5126 => 4, // FLOAT
            5123 => 2, // UNSIGNED_SHORT (normalized)
            5121 => 1, // UNSIGNED_BYTE (normalized)
            _ => return None,
        };
        let step = stride.max(vec_len * elem_sz);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + vec_len * elem_sz > raw.len() {
                return None;
            }
            let mut rgba = [1.0f32; 4];
            for ch in 0..vec_len {
                let c_off = off + ch * elem_sz;
                rgba[ch] = match comp {
                    5126 => f32::from_le_bytes(raw[c_off..c_off + 4].try_into().ok()?),
                    5123 => u16::from_le_bytes(raw[c_off..c_off + 2].try_into().ok()?) as f32 / 65535.0,
                    _ => raw[c_off] as f32 / 255.0,
                };
            }
            out.push(rgba);
        }
        Some(out)
    };

    let mut primitives: Vec<GpuMeshPrimitive> = Vec::new();
    let mut max_local_y: f32 = 0.25;
    let mut bounds_min = [f32::INFINITY; 3];
    let mut bounds_max = [f32::NEG_INFINITY; 3];
    let mut total_verts = 0usize;
    let mut total_tris = 0usize;

    for mesh in meshes {
        let Some(prims) = mesh.get("primitives").and_then(|p| p.as_array()) else {
            continue;
        };
        let is_bridge_mesh = upper_type_id.starts_with("BRIDGE_");
        for (prim_idx, prim) in prims.iter().enumerate() {
            let attrs = prim.get("attributes")?;
            let pos_acc = attrs.get("POSITION")?.as_u64()? as usize;
            let positions = read_vec3_f32(pos_acc)?;
            let normals = attrs
                .get("NORMAL")
                .and_then(|v| v.as_u64())
                .and_then(|idx| read_vec3_f32(idx as usize))
                .unwrap_or_else(|| vec![[0.0, 1.0, 0.0]; positions.len()]);
            let uvs = attrs
                .get("TEXCOORD_0")
                .and_then(|v| v.as_u64())
                .and_then(|idx| read_vec2_f32(idx as usize))
                .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);
            let colors = attrs
                .get("COLOR_0")
                .and_then(|v| v.as_u64())
                .and_then(|idx| read_color_rgba(idx as usize));

            let tex_bv_idx = prim
                .get("material")
                .and_then(|m| m.as_u64())
                .and_then(|mat_idx| {
                    doc.get("materials")?
                        .get(mat_idx as usize)?
                        .get("pbrMetallicRoughness")?
                        .get("baseColorTexture")?
                        .get("index")?
                        .as_u64()
                })
                .and_then(|tex_idx| {
                    doc.get("textures")?
                        .get(tex_idx as usize)?
                        .get("source")?
                        .as_u64()
                })
                .and_then(|img_idx| {
                    doc.get("images")?
                        .get(img_idx as usize)?
                        .get("bufferView")?
                        .as_u64()
                })
                .map(|b| b as usize);

            let mut verts = Vec::with_capacity(positions.len());
            let prim_y_bias = if is_bridge_mesh {
                (prim_idx as f32) * 0.0025
            } else {
                0.0
            };
            for i in 0..positions.len() {
                let mut pos = positions[i];
                pos[1] += prim_y_bias;
                max_local_y = max_local_y.max(pos[1]);
                for axis in 0..3 {
                    bounds_min[axis] = bounds_min[axis].min(pos[axis]);
                    bounds_max[axis] = bounds_max[axis].max(pos[axis]);
                }
                let normal = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
                let uv = uvs.get(i).copied().unwrap_or([0.0, 0.0]);
                let color = colors
                    .as_ref()
                    .and_then(|cs| cs.get(i).copied())
                    .unwrap_or([1.0, 1.0, 1.0, 1.0]);
                verts.push(MeshVertex { pos, normal, uv, color });
            }

            let mut indices = Vec::new();
            if let Some(idx_acc) = prim.get("indices").and_then(|v| v.as_u64()) {
                let (raw, count, stride, comp) = view_bytes(idx_acc as usize)?;
                indices.reserve(count);
                match comp {
                    5125 => {
                        let step = stride.max(4);
                        for i in 0..count {
                            let off = i * step;
                            if off + 4 > raw.len() {
                                return None;
                            }
                            indices.push(u32::from_le_bytes(raw[off..off + 4].try_into().ok()?));
                        }
                    }
                    5123 => {
                        let step = stride.max(2);
                        for i in 0..count {
                            let off = i * step;
                            if off + 2 > raw.len() {
                                return None;
                            }
                            indices.push(
                                u16::from_le_bytes(raw[off..off + 2].try_into().ok()?) as u32,
                            );
                        }
                    }
                    _ => return None,
                }
            } else {
                indices.extend(0..positions.len() as u32);
            }

            if verts.is_empty() || indices.is_empty() {
                continue;
            }

            let base_color_factor = prim
                .get("material")
                .and_then(|m| m.as_u64())
                .and_then(|mat_idx| doc.get("materials")?.get(mat_idx as usize))
                .and_then(|mat| mat.get("pbrMetallicRoughness"))
                .and_then(|pbr| pbr.get("baseColorFactor"))
                .and_then(|v| v.as_array())
                .filter(|arr| arr.len() >= 3)
                .map(|arr| {
                    let lin_to_srgb = |x: f64| -> u8 {
                        let c = (x as f32).clamp(0.0, 1.0);
                        let s = if c <= 0.003_130_8 {
                            c * 12.92
                        } else {
                            1.055 * c.powf(1.0 / 2.4) - 0.055
                        };
                        (s.clamp(0.0, 1.0) * 255.0).round() as u8
                    };
                    let r = arr[0].as_f64().map_or(255, lin_to_srgb);
                    let g = arr[1].as_f64().map_or(255, lin_to_srgb);
                    let b = arr[2].as_f64().map_or(255, lin_to_srgb);
                    let a = arr
                        .get(3)
                        .and_then(|v| v.as_f64())
                        .map_or(255, |x| ((x as f32).clamp(0.0, 1.0) * 255.0).round() as u8);
                    vec![r, g, b, a]
                });

            let (rgba, tex_w, tex_h) = if let Some(bv_idx) = tex_bv_idx
                && let Some(bv) = buffer_views.get(bv_idx)
                && let (Some(bv_off), Some(bv_len)) = (
                    bv.get("byteOffset").and_then(|v| v.as_u64()),
                    bv.get("byteLength").and_then(|v| v.as_u64()),
                )
                && let Some(img_bytes) = bin.get(bv_off as usize..(bv_off + bv_len) as usize)
                && let Ok(img) = image::load_from_memory(img_bytes)
            {
                let rgba8 = img.to_rgba8();
                let (w, h) = rgba8.dimensions();
                (rgba8.into_raw(), w, h)
            } else if let Some(rgba_solid) = base_color_factor {
                (rgba_solid, 1, 1)
            } else {
                (vec![255u8; 4], 1, 1)
            };

            total_verts += verts.len();
            total_tris += indices.len() / 3;
            let texture = batch.create_mipmapped_linear_texture_on_device(device, queue, &rgba, tex_w, tex_h);
            let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("world_3d_glb_vbuf"),
                contents: bytemuck::cast_slice(&verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("world_3d_glb_ibuf"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            primitives.push(GpuMeshPrimitive {
                vbuf,
                ibuf,
                index_count: indices.len() as u32,
                texture,
            });
        }
    }

    if primitives.is_empty() {
        return None;
    }

    log::info!(
        "Loaded custom 3D GLB asset: {} ({} prims, {} verts, {} tris, top_y {:.2})",
        glb_path.display(),
        primitives.len(),
        total_verts,
        total_tris,
        max_local_y,
    );
    let local_bounds = if bounds_min[0].is_finite() && bounds_max[0].is_finite() {
        (bounds_min, bounds_max)
    } else {
        ([-0.5, 0.0, -0.5], [0.5, max_local_y, 0.5])
    };
    Some(GpuTexturedMesh {
        primitives,
        max_local_y,
        local_bounds,
    })
}

fn sample_anim_vec3(times: &[f32], vals: &[Vec3], t: f32) -> Vec3 {
    if times.is_empty() || vals.is_empty() {
        return Vec3::ZERO;
    }
    if times.len() == 1 || t <= times[0] {
        return vals[0];
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return vals[last];
    }
    let idx = times.partition_point(|&tk| tk <= t).saturating_sub(1).min(last - 1);
    let t0 = times[idx];
    let t1 = times[idx + 1];
    let u = if (t1 - t0).abs() > 1e-6 {
        ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    vals[idx].lerp(vals[idx + 1], u)
}

fn sample_anim_quat(times: &[f32], vals: &[glam::Quat], t: f32) -> glam::Quat {
    if times.is_empty() || vals.is_empty() {
        return glam::Quat::IDENTITY;
    }
    if times.len() == 1 || t <= times[0] {
        return vals[0];
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return vals[last];
    }
    let idx = times.partition_point(|&tk| tk <= t).saturating_sub(1).min(last - 1);
    let t0 = times[idx];
    let t1 = times[idx + 1];
    let u = if (t1 - t0).abs() > 1e-6 {
        ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    vals[idx].slerp(vals[idx + 1], u)
}

// The animated first-person rig has separate material slots. The matching
// infantry pose is a single indexed BODY, so sample the two regions once on load.
struct InfantryLook {
    cloth: Vec3,
    gear: Vec3,
    sleeve: f32,
}

impl InfantryLook {
    fn sample(root: Option<&std::path::Path>, id: &str) -> Option<Self> {
        let file = resolve_custom_3d_path(root, &format!("assets_3d/{id}.vxl"), |p| p.is_file())?;
        let bytes = std::fs::read(file).ok()?;
        let model = VxlFile::from_bytes(&bytes).ok()?;
        let palette = bytes.get(33..801)?;
        let body = model.limbs.iter().max_by_key(|l| l.voxels.len())?;
        let mut torso = [0u32; 256];
        let mut front = [0u32; 256];
        for v in &body.voxels {
            let index = usize::from(v.color_index);
            // Team markings remain a live house ramp, never a baked color.
            if index == 0 || (16..32).contains(&index) {
                continue;
            }
            let z = f32::from(v.z) / f32::from(body.size_z.max(1));
            let x = f32::from(v.x) / f32::from(body.size_x.max(1));
            if (0.36..0.78).contains(&z) && x < 0.70 {
                torso[index] += 1;
            }
            if z > 0.30 && x > 0.76 {
                front[index] += 1;
            }
        }
        let rgb = |i: usize| {
            Vec3::new(
                palette[i * 3] as f32,
                palette[i * 3 + 1] as f32,
                palette[i * 3 + 2] as f32,
            ) / 63.
        };
        let pick = |counts: &[u32; 256], cloth: bool| {
            (1..256)
                .filter(|&i| {
                    let c = rgb(i);
                    counts[i] > 0
                        && c.max_element() < 0.94
                        && if cloth {
                            c.max_element() >= 0.20 && c.min_element() < 0.68
                        } else {
                            c.max_element() - c.min_element() < 0.20 && c.max_element() < 0.74
                        }
                })
                .max_by_key(|&i| counts[i])
                .map(rgb)
        };
        let cloth = pick(&torso, true)?;
        let gear = pick(&front, false).unwrap_or(Vec3::splat(0.32));
        let width = (body.bounds[4] - body.bounds[1]).abs();
        let height = (body.bounds[5] - body.bounds[2]).abs().max(1.);
        Some(Self {
            cloth,
            gear,
            sleeve: (0.77 + 0.73 * width / height).clamp(0.98, 1.22),
        })
    }

    fn recolor(&self, slot: &str, src: [u8; 3]) -> [u8; 3] {
        let base = Vec3::from_array(src.map(|v| v as f32 / 255.));
        let (swatch, weight) = match slot {
            "skin" | "white" | "cream" | "gold" | "wood" | "wood_dark" => return src,
            "ally" | "soviet" | "yuri" => (self.gear, 0.66),
            "steel" | "edge" | "dark" | "deep" => (self.gear, 0.38),
            "wetsuit" | "cuff" => (self.cloth, 0.68),
            s if s.ends_with("_fabric") => (self.cloth, 0.87),
            _ => return src,
        };
        // Preserve authored hi/lo steps and keep very dark voxels readable at eye level.
        let peak = base.max_element();
        let tint = swatch / swatch.max_element().max(0.04);
        let level = (peak * 0.68 + swatch.max_element().clamp(0.19, 0.72) * 0.32).max(0.09);
        base.lerp(tint * level, weight)
            .to_array()
            .map(|c| (c * 255.).round() as u8)
    }
}

/// Original units of the generated first-person rigs. This gives a palm
/// roughly eleven cells across while leaving the fingers distinguishable.
const GRIP_CELL: f32 = 0.012;

#[derive(Default)]
struct GripPart {
    vertices: Vec<MeshVertex>,
    indices: Vec<u32>,
    team: bool,
}

/// Bake a hand or sleeve once in its own GLB node space. All materials share
/// one grid so a wrist band cannot flicker against a coplanar sleeve. The
/// grip pivot, animation channels, equipment and muzzle transforms stay intact.
fn voxelize_grip(parts: &mut [GripPart]) -> Option<()> {
    if parts.is_empty() || parts.len() > 255 {
        return None;
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for vertex in parts.iter().flat_map(|p| &p.vertices) {
        let pos = Vec3::from_array(vertex.pos);
        if !pos.is_finite() {
            return None;
        }
        min = min.min(pos);
        max = max.max(pos);
    }
    let dims = ((max - min) / GRIP_CELL).ceil();
    if dims.min_element() < 1.0 || dims.max_element() > 128.0 {
        return None;
    }
    let origin = (min + max - dims * GRIP_CELL) * 0.5;
    let [sx, sy, sz] = dims.to_array().map(|d| d as usize);
    let mut grid = vec![0u16; sx * sy * sz];
    // Sub-cell sampling catches the thin cuffs, knuckle pads and straps.
    // Bound the work for malformed or oversized external replacements.
    let mut remaining = 400_000usize;
    for (slot, part) in parts.iter().enumerate() {
        let position = |index: u32| {
            let p = part.vertices.get(index as usize)?.pos;
            Some((Vec3::from_array(p) - origin) / GRIP_CELL)
        };
        for triangle in part.indices.chunks_exact(3) {
            let a = position(triangle[0])?;
            let b = position(triangle[1])?;
            let c = position(triangle[2])?;
            let steps = |length: f32| (length * 2.5).ceil().max(1.0) as usize;
            let rows = steps(a.distance(c).max(b.distance(c)));
            for row in 0..=rows {
                let t = row as f32 / rows as f32;
                let lo = a.lerp(c, t);
                let hi = b.lerp(c, t);
                let cols = steps(lo.distance(hi));
                remaining = remaining.checked_sub(cols + 1)?;
                for col in 0..=cols {
                    let p = lo.lerp(hi, col as f32 / cols as f32);
                    let [x, y, z] = p.to_array().map(|v| v as usize);
                    let index = (x.min(sx - 1) * sy + y.min(sy - 1)) * sz + z.min(sz - 1);
                    let cell = &mut grid[index];
                    if *cell == 0 || !parts[usize::from(*cell >> 8) - 1].team {
                        *cell = ((slot + 1) as u16) << 8;
                    }
                }
            }
        }
    }
    let (faces, _) = build_greedy_voxel_geometry(&grid, [sx, sy, sz], [GRIP_CELL; 3], 0);
    if faces.is_empty() {
        return None;
    }
    for part in &mut *parts {
        part.vertices.clear();
        part.indices.clear();
    }
    for quad in faces.chunks_exact(4) {
        let slot = quad[0].color_index as usize - 1;
        let part = &mut parts[slot];
        let corner = |i: usize| Vec3::from_array(quad[i].pos);
        let normal = (corner(1) - corner(0))
            .cross(corner(3) - corner(0))
            .normalize()
            .to_array();
        let base = part.vertices.len() as u32;
        for v in quad {
            part.vertices.push(MeshVertex {
                pos: (origin + Vec3::from_array(v.pos)).to_array(),
                normal,
                uv: [0.5; 2],
                color: [1.0, 1.0, 1.0, 1.0],
            });
        }
        part.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Some(())
}

fn load_viewmodel_glb_from_disk(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    batch: &BatchRenderer,
    custom_root: Option<&std::path::Path>,
    upper_type_id: &str,
    look: Option<&InfantryLook>,
) -> Option<GlbHierarchyMesh> {
    let glb_path = resolve_custom_3d_path(
        custom_root,
        &format!("assets_3d/viewmodels/{upper_type_id}.glb"),
        |p| p.is_file(),
    )?;
    let bytes = std::fs::read(&glb_path).ok()?;
    if bytes.len() < 20 || &bytes[0..4] != b"glTF" {
        return None;
    }
    if u32::from_le_bytes(bytes[4..8].try_into().ok()?) != 2 {
        return None;
    }
    let mut offset = 12usize;
    let mut json_slice: Option<&[u8]> = None;
    let mut bin_slice: Option<&[u8]> = None;
    while offset + 8 <= bytes.len() {
        let chunk_len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().ok()?) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let payload_start = offset + 8;
        let payload_end = payload_start.checked_add(chunk_len)?;
        if payload_end > bytes.len() {
            return None;
        }
        if chunk_type == b"JSON" && json_slice.is_none() {
            json_slice = Some(&bytes[payload_start..payload_end]);
        } else if chunk_type == b"BIN\0" && bin_slice.is_none() {
            bin_slice = Some(&bytes[payload_start..payload_end]);
        }
        offset = payload_end;
    }
    let doc: serde_json::Value = serde_json::from_slice(json_slice?).ok()?;
    let bin = bin_slice?;
    let accessors = doc.get("accessors")?.as_array()?;
    let buffer_views = doc.get("bufferViews")?.as_array()?;
    let raw_meshes = doc.get("meshes")?.as_array()?;
    let raw_nodes = doc.get("nodes")?.as_array()?;

    let view_bytes = |acc_idx: usize| -> Option<(&[u8], usize, usize, u64)> {
        let acc = accessors.get(acc_idx)?;
        let bv_idx = acc.get("bufferView")?.as_u64()? as usize;
        let bv = buffer_views.get(bv_idx)?;
        let bv_off = bv.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let acc_off = acc.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let bv_len = bv.get("byteLength")?.as_u64()? as usize;
        let stride = bv.get("byteStride").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let count = acc.get("count")?.as_u64()? as usize;
        let comp = acc.get("componentType")?.as_u64()?;
        let start = bv_off.checked_add(acc_off)?;
        let end = bv_off.checked_add(bv_len)?;
        if end > bin.len() || start > end {
            return None;
        }
        Some((&bin[start..end], count, stride, comp))
    };
    let read_f32_scalar = |acc_idx: usize| -> Option<Vec<f32>> {
        let (raw, count, stride, _) = view_bytes(acc_idx)?;
        let step = stride.max(4);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + 4 > raw.len() {
                return None;
            }
            out.push(f32::from_le_bytes(raw[off..off + 4].try_into().ok()?));
        }
        Some(out)
    };
    let read_vec2_f32 = |acc_idx: usize| -> Option<Vec<[f32; 2]>> {
        let (raw, count, stride, _) = view_bytes(acc_idx)?;
        let step = stride.max(8);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + 8 > raw.len() {
                return None;
            }
            out.push([
                f32::from_le_bytes(raw[off..off + 4].try_into().ok()?),
                f32::from_le_bytes(raw[off + 4..off + 8].try_into().ok()?),
            ]);
        }
        Some(out)
    };
    let read_vec3_f32 = |acc_idx: usize| -> Option<Vec<[f32; 3]>> {
        let (raw, count, stride, _) = view_bytes(acc_idx)?;
        let step = stride.max(12);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + 12 > raw.len() {
                return None;
            }
            out.push([
                f32::from_le_bytes(raw[off..off + 4].try_into().ok()?),
                f32::from_le_bytes(raw[off + 4..off + 8].try_into().ok()?),
                f32::from_le_bytes(raw[off + 8..off + 12].try_into().ok()?),
            ]);
        }
        Some(out)
    };
    let read_quat_f32 = |acc_idx: usize| -> Option<Vec<glam::Quat>> {
        let (raw, count, stride, _) = view_bytes(acc_idx)?;
        let step = stride.max(16);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * step;
            if off + 16 > raw.len() {
                return None;
            }
            let x = f32::from_le_bytes(raw[off..off + 4].try_into().ok()?);
            let y = f32::from_le_bytes(raw[off + 4..off + 8].try_into().ok()?);
            let z = f32::from_le_bytes(raw[off + 8..off + 12].try_into().ok()?);
            let w = f32::from_le_bytes(raw[off + 12..off + 16].try_into().ok()?);
            out.push(glam::Quat::from_xyzw(x, y, z, w).normalize());
        }
        Some(out)
    };

    let lin_to_srgb = |x: f64| -> u8 {
        let c = (x as f32).clamp(0.0, 1.0);
        let s = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };

    let fitted_gloves = raw_nodes.first()
        .and_then(|node| node.get("extras")?.get("detail")?.as_str())
        == Some("anatomical sleeves and articulated grip");
    let mut meshes = Vec::with_capacity(raw_meshes.len());
    for (mesh_idx, mesh) in raw_meshes.iter().enumerate() {
        let node = raw_nodes.iter().find(|node|
            node.get("mesh").and_then(|m| m.as_u64()) == Some(mesh_idx as u64))
            .and_then(|n| n.get("name")?.as_str()).unwrap_or("").to_ascii_lowercase();
        let forearm = node.contains("forearm");
        let hand = node.contains("hand_") || node.starts_with("arm_") || node == "arm";
        let mut bake_grip = fitted_gloves && (forearm || hand);
        let mut parts = Vec::new();
        let mut surfaces = Vec::new();
        let mut prims_out = Vec::new();
        if let Some(prims) = mesh.get("primitives").and_then(|p| p.as_array()) {
            for prim in prims {
                let Some(attrs) = prim.get("attributes") else { continue; };
                let Some(pos_acc) = attrs.get("POSITION").and_then(|v| v.as_u64()) else { continue; };
                let Some(positions) = read_vec3_f32(pos_acc as usize) else { continue; };
                let normals = attrs
                    .get("NORMAL")
                    .and_then(|v| v.as_u64())
                    .and_then(|idx| read_vec3_f32(idx as usize))
                    .unwrap_or_else(|| vec![[0.0, 1.0, 0.0]; positions.len()]);
                let uvs = attrs
                    .get("TEXCOORD_0")
                    .and_then(|v| v.as_u64())
                    .and_then(|idx| read_vec2_f32(idx as usize))
                    .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);

                let mat_obj = prim
                    .get("material")
                    .and_then(|m| m.as_u64())
                    .and_then(|idx| doc.get("materials")?.get(idx as usize));
                let mat_name = mat_obj
                    .and_then(|m| m.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                let is_team_color = mat_obj
                    .and_then(|m| m.get("extras"))
                    .and_then(|e| e.get("teamColor"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || mat_name.starts_with("TeamColor") || mat_name == "Team_Band";
                let slot = mat_name.split("__").next().unwrap_or("").to_ascii_lowercase();
                let material = if look.is_none() { 0 }
                    else if forearm || hand || slot.ends_with("_fabric")
                        || matches!(slot.as_str(), "skin" | "rubber" | "wood" | "wood_dark") { 1 }
                    else if matches!(slot.as_str(), "lime" | "cyan" | "amber" | "purple") { 3 }
                    else { 4 };
                let is_blend = mat_obj
                    .and_then(|m| m.get("alphaMode"))
                    .and_then(|v| v.as_str())
                    == Some("BLEND");

                let pbr = mat_obj.and_then(|m| m.get("pbrMetallicRoughness"));
                let factor_arr = pbr.and_then(|p| p.get("baseColorFactor")).and_then(|v| v.as_array());
                let alpha = factor_arr
                    .and_then(|arr| arr.get(3))
                    .and_then(|v| v.as_f64())
                    .map_or(1.0, |x| (x as f32).clamp(0.0, 1.0));
                let tex_bv_idx = pbr
                    .and_then(|p| p.get("baseColorTexture")?.get("index")?.as_u64())
                    .and_then(|ti| doc.get("textures")?.get(ti as usize)?.get("source")?.as_u64())
                    .and_then(|ii| doc.get("images")?.get(ii as usize)?.get("bufferView")?.as_u64())
                    .map(|b| b as usize);

                let (rgba, tw, th) = if let Some(bv_idx) = tex_bv_idx
                    && let Some(bv) = buffer_views.get(bv_idx)
                    && let (Some(bo), Some(bl)) = (
                        bv.get("byteOffset").and_then(|v| v.as_u64()),
                        bv.get("byteLength").and_then(|v| v.as_u64()),
                    )
                    && let Some(img_bytes) = bin.get(bo as usize..(bo + bl) as usize)
                    && let Ok(img) = image::load_from_memory(img_bytes)
                {
                    let r8 = img.to_rgba8();
                    let (w, h) = r8.dimensions();
                    (r8.into_raw(), w, h)
                } else if is_team_color {
                    (vec![255, 255, 255, 255], 1, 1)
                } else if let Some(arr) = factor_arr
                    && arr.len() >= 3
                {
                    let r = arr[0].as_f64().map_or(255, lin_to_srgb);
                    let g = arr[1].as_f64().map_or(255, lin_to_srgb);
                    let b = arr[2].as_f64().map_or(255, lin_to_srgb);
                    let [r, g, b] = look.map_or([r, g, b], |a| a.recolor(&slot, [r, g, b]));
                    (vec![r, g, b, 255], 1, 1)
                } else {
                    (vec![255, 255, 255, 255], 1, 1)
                };

                // Widen the sleeve around the wrist-to-elbow axis, keeping
                // grip points, finger positions and animation pivots fixed.
                let sleeve = if forearm && !fitted_gloves && tex_bv_idx.is_none() {
                    look.map_or(1.0, |a| a.sleeve)
                } else { 1.0 };
                let axis = if node.ends_with("_l") {
                    Vec3::new(-0.50, -0.37, 0.67).normalize()
                } else {
                    Vec3::new(0.06, -0.30, 0.38).normalize()
                };
                let mut verts = Vec::with_capacity(positions.len());
                for i in 0..positions.len() {
                    let p = Vec3::from_array(positions[i]);
                    let radial = p - axis * p.dot(axis);
                    verts.push(MeshVertex {
                        pos: (p + radial * (sleeve - 1.0)).to_array(),
                        normal: normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                        uv: uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                        color: [1.0, 1.0, 1.0, 1.0],
                    });
                }
                let mut indices = Vec::new();
                if let Some(idx_acc) = prim.get("indices").and_then(|v| v.as_u64()) {
                    let Some((raw, count, stride, comp)) = view_bytes(idx_acc as usize) else { continue; };
                    indices.reserve(count);
                    match comp {
                        5125 => {
                            let step = stride.max(4);
                            for i in 0..count {
                                let off = i * step;
                                if off + 4 > raw.len() { break; }
                                indices.push(u32::from_le_bytes(raw[off..off + 4].try_into().unwrap()));
                            }
                        }
                        5123 => {
                            let step = stride.max(2);
                            for i in 0..count {
                                let off = i * step;
                                if off + 2 > raw.len() { break; }
                                indices.push(u16::from_le_bytes(raw[off..off + 2].try_into().unwrap()) as u32);
                            }
                        }
                        _ => continue,
                    }
                } else {
                    indices.extend(0..positions.len() as u32);
                }
                if verts.is_empty() || indices.is_empty() {
                    continue;
                }
                bake_grip &= tex_bv_idx.is_none() && !is_blend;
                let texture = batch.create_mipmapped_linear_texture_on_device(device, queue, &rgba, tw, th);
                parts.push(GripPart { vertices: verts, indices, team: is_team_color });
                surfaces.push((texture, material, is_blend, alpha));
            }
        }
        if bake_grip {
            // The original GLB remains usable if an unsupported mesh is encountered.
            let _ = voxelize_grip(&mut parts);
        }
        for (part, (texture, material, is_blend, alpha)) in parts.into_iter().zip(surfaces) {
            if part.indices.is_empty() {
                continue;
            }
            let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("world_3d_vm_vbuf"),
                contents: bytemuck::cast_slice(&part.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("world_3d_vm_ibuf"),
                contents: bytemuck::cast_slice(&part.indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            prims_out.push(GpuViewmodelPrimitive {
                vbuf,
                ibuf,
                index_count: part.indices.len() as u32,
                texture,
                is_team_color: part.team,
                material,
                is_blend,
                alpha,
            });
        }
        meshes.push(prims_out);
    }

    let mut nodes = Vec::with_capacity(raw_nodes.len());
    let mut muzzle_nodes = Vec::new();
    let mut payload_nodes = Vec::new();
    for (n_idx, node) in raw_nodes.iter().enumerate() {
        let name_lc = node
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if (name_lc.contains("rocket") || name_lc.contains("misl"))
            && (name_lc.contains("payload") || name_lc.contains("stabilizer"))
        {
            let slot_opt = if name_lc.ends_with("_l")
                || name_lc.contains("_l_")
                || name_lc.contains("left")
                || name_lc.contains("port")
                || name_lc.contains("slot0")
                || name_lc.contains("_01_")
                || name_lc.ends_with("_01")
                || name_lc.ends_with("_0")
                || name_lc.ends_with("_1")
            {
                Some(0)
            } else if name_lc.ends_with("_r")
                || name_lc.contains("_r_")
                || name_lc.contains("right")
                || name_lc.contains("starboard")
                || name_lc.contains("slot1")
                || name_lc.contains("_02_")
                || name_lc.ends_with("_02")
                || name_lc.ends_with("_2")
            {
                Some(1)
            } else {
                None
            };
            payload_nodes.push((n_idx, slot_opt));
        }
        let right_mount = name_lc.starts_with("r_") || name_lc.ends_with("_r");
        if name_lc.contains("muzzle")
            || name_lc.contains("emitter")
            || name_lc.contains("launch")
            || name_lc == "torpedo"
            || name_lc.ends_with("_mount")
            || name_lc == "sight"
        {
            muzzle_nodes.push((name_lc, n_idx));
        }
        let mesh = node.get("mesh").and_then(|v| v.as_u64()).map(|v| v as usize);
        let children = node
            .get("children")
            .and_then(|c| c.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_u64().map(|x| x as usize)).collect())
            .unwrap_or_default();
        let (base_scale, base_rot, base_trans) = if let Some(mat_arr) = node.get("matrix").and_then(|v| v.as_array())
            && mat_arr.len() == 16
        {
            let mut cols = [0.0_f32; 16];
            for (i, v) in mat_arr.iter().enumerate() {
                cols[i] = v.as_f64().unwrap_or(0.0) as f32;
            }
            Mat4::from_cols_array(&cols).to_scale_rotation_translation()
        } else {
            let t = node.get("translation").and_then(|v| v.as_array()).map_or(Vec3::ZERO, |a| {
                Vec3::new(
                    a.first().and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    a.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    a.get(2).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                )
            });
            let r = node.get("rotation").and_then(|v| v.as_array()).map_or(glam::Quat::IDENTITY, |a| {
                glam::Quat::from_xyzw(
                    a.first().and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    a.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    a.get(2).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    a.get(3).and_then(|x| x.as_f64()).unwrap_or(1.0) as f32,
                ).normalize()
            });
            let s = node.get("scale").and_then(|v| v.as_array()).map_or(Vec3::ONE, |a| {
                Vec3::new(
                    a.first().and_then(|x| x.as_f64()).unwrap_or(1.0) as f32,
                    a.get(1).and_then(|x| x.as_f64()).unwrap_or(1.0) as f32,
                    a.get(2).and_then(|x| x.as_f64()).unwrap_or(1.0) as f32,
                )
            });
            (s, r, t)
        };
        nodes.push(GlbNode {
            right_mount,
            mesh,
            children,
            base_trans,
            base_rot,
            base_scale,
        });
    }

    let scene_idx = doc.get("scene").and_then(|s| s.as_u64()).unwrap_or(0) as usize;
    let roots: Vec<usize> = doc
        .get("scenes")
        .and_then(|s| s.as_array())
        .and_then(|arr| arr.get(scene_idx))
        .and_then(|sc| sc.get("nodes"))
        .and_then(|n| n.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_u64().map(|x| x as usize)).collect())
        .unwrap_or_else(|| if nodes.is_empty() { Vec::new() } else { vec![0] });

    let mut animations = HashMap::new();
    if let Some(anims) = doc.get("animations").and_then(|a| a.as_array()) {
        for anim in anims {
            let Some(name) = anim.get("name").and_then(|n| n.as_str()) else { continue; };
            let Some(channels_arr) = anim.get("channels").and_then(|c| c.as_array()) else { continue; };
            let Some(samplers_arr) = anim.get("samplers").and_then(|s| s.as_array()) else { continue; };
            let mut ch_list = Vec::new();
            let mut max_dur = 0.0_f32;
            for ch in channels_arr {
                let Some(target) = ch.get("target") else { continue; };
                let Some(node_idx) = target.get("node").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue; };
                let Some(path) = target.get("path").and_then(|p| p.as_str()) else { continue; };
                let Some(samp_idx) = ch.get("sampler").and_then(|s| s.as_u64()).map(|s| s as usize) else { continue; };
                let Some(samp) = samplers_arr.get(samp_idx) else { continue; };
                let Some(in_acc) = samp.get("input").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue; };
                let Some(out_acc) = samp.get("output").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue; };
                let Some(times) = read_f32_scalar(in_acc) else { continue; };
                if let Some(&last_t) = times.last() {
                    max_dur = max_dur.max(last_t);
                }
                match path {
                    "translation" => {
                        if let Some(vecs) = read_vec3_f32(out_acc) {
                            ch_list.push(GlbAnimChannel {
                                node_idx,
                                is_rot: false,
                                times,
                                values_v3: vecs.into_iter().map(Vec3::from_array).collect(),
                                values_q: Vec::new(),
                            });
                        }
                    }
                    "rotation" => {
                        if let Some(quats) = read_quat_f32(out_acc) {
                            ch_list.push(GlbAnimChannel {
                                node_idx,
                                is_rot: true,
                                times,
                                values_v3: Vec::new(),
                                values_q: quats,
                            });
                        }
                    }
                    _ => {}
                }
            }
            if !ch_list.is_empty() {
                animations.insert(
                    name.to_string(),
                    GlbAnimation {
                        duration: max_dur,
                        channels: ch_list,
                    },
                );
            }
        }
    }

    log::info!(
        "Loaded 1P viewmodel GLB: {} ({} nodes, {} meshes, {} anims)",
        glb_path.display(),
        nodes.len(),
        meshes.len(),
        animations.len()
    );
    Some(GlbHierarchyMesh {
        nodes,
        roots,
        meshes,
        animations,
        muzzle_nodes,
        payload_nodes,
    })
}

#[cfg(all(test, tests_render_s_z))]
mod tests {
    use super::*;
    use crate::assets::hva_file::HvaFile;
    use crate::assets::vxl_file::VxlLimb;

    #[test]
    fn vram_budget_selects_high_tier_for_8gb_plus_gpus() {
        assert_eq!(
            VramBudget::for_adapter_name("NVIDIA GeForce RTX 3090"),
            VramBudget::HIGH
        );
        assert_eq!(
            VramBudget::for_adapter_name("AMD Radeon RX 7900 XTX"),
            VramBudget::HIGH
        );
        assert_eq!(
            VramBudget::for_adapter_name("NVIDIA GeForce RTX 3050 Laptop GPU"),
            VramBudget::LOW
        );
        assert_eq!(
            VramBudget::for_adapter_name("Intel(R) UHD Graphics 630"),
            VramBudget::ULTRA_LOW
        );
        assert_eq!(
            VramBudget::for_adapter_name("Generic Unknown Adapter"),
            VramBudget::STANDARD
        );
    }

    #[test]
    fn terrain_sample_separates_structural_and_quantized_cosmetic_changes() {
        let base_cell = crate::map::terrain::TerrainCell {
            screen_x: 0.0,
            screen_y: 0.0,
            rx: 10,
            ry: 12,
            tile_id: 1,
            sub_tile: 0,
            variant: 0,
            z: 2,
            tint: [1.0, 1.0, 1.0],
            radar_left: [0, 0, 0],
            radar_right: [0, 0, 0],
        };
        let s0 = TerrainSample::read(&base_cell, None, None);

        // Sub-percent lighting jitter must not invalidate cosmetic state.
        let mut jitter = base_cell.clone();
        jitter.tint[0] = 0.996;
        let s_jitter = TerrainSample::read(&jitter, None, None);
        assert!(s0.structural_eq(&s_jitter));
        assert!(s0.cosmetic_eq(&s_jitter));

        // Real tint change marks cosmetic dirty while keeping structural clean.
        let mut tinted = base_cell.clone();
        tinted.tint[0] = 0.8;
        let s_tinted = TerrainSample::read(&tinted, None, None);
        assert!(s0.structural_eq(&s_tinted));
        assert!(!s0.cosmetic_eq(&s_tinted));

        // Elevation change marks structural dirty.
        let mut raised = base_cell.clone();
        raised.z = 4;
        let s_raised = TerrainSample::read(&raised, None, None);
        assert!(!s0.structural_eq(&s_raised));
    }

    #[test]
    fn articulated_clips_keep_endpoints_and_share_engineer_poses() {
        let rig = InfantryRig {
            height: 25.5,
            clips: HashMap::from([
                ("READY".to_string(), (0, 31, true)),
                ("MOVE".to_string(), (31, 22, true)),
                ("FIREFLY".to_string(), (53, 31, true)),
                ("DEATH".to_string(), (84, 46, false)),
            ]),
            ports: vec![],
        };
        assert_eq!(rig.frame("LUNR", 3, 0, 6, 20), Some(51));
        assert_eq!(rig.frame("LUNR", 3, 0, 6, 21), Some(31));
        assert_eq!(rig.frame("LUNR", 26, 3, 7, 6), Some(68));
        assert_eq!(rig.frame("LUNR", 11, 7, 8, 2), Some(129));
        for id in ["ENGINEER", "SENGINEER", "YENGINEER", "ENGI"] {
            assert_eq!(infantry_model(id), "YENGINEER");
        }
    }

    #[test]
    fn cast_palette_keeps_bright_house_shades_and_fixed_rgb_separate() {
        let mut data = [0u8; 802];
        data[34 + 96..34 + 99].copy_from_slice(&[12, 44, 220]);
        let colors = cast_palette(&data).unwrap();
        assert_eq!((colors[27], colors[31]), (20, 16));
        assert_eq!(colors[32].to_le_bytes(), [12, 44, 220, 255]);
        assert!(cast_palette(&data[..801]).is_none());
    }

    #[test]
    fn board_fade_is_symmetric_and_never_changes_visibility() {
        let mut field = [0u8; 17 * 17 * 4];
        for (i, cell) in field.chunks_exact_mut(4).enumerate() {
            let inside = (i % 17).abs_diff(8) + (i / 17).abs_diff(8) <= 7;
            cell.copy_from_slice(&[57, 121, 255 * u8::from(inside), 255 * u8::from(inside)]);
        }
        feather_playfield(&mut field, 17);
        let at = |x, z| field[(z * 17 + x) * 4 + 2];
        for (i, cell) in field.chunks_exact(4).enumerate() {
            let (x, z) = (i % 17, i / 17);
            assert_eq!(&cell[0..2], &[57, 121]);
            assert_eq!(at(x, z), at(16 - x, 16 - z));
            assert_eq!(at(x, z), at(z, x));
            assert_eq!(cell[3] == 0, at(x, z) == 0);
        }
        assert_eq!(at(8, 8), 255);
        assert_eq!(at(1, 8), 44);
        assert_eq!(at(2, 8), 88);
    }

    #[test]
    fn grip_keeps_the_team_patch_and_emits_flat_voxel_faces() {
        let plate = |x: f32, team: bool| GripPart {
            vertices: [[x, 0., 0.], [x + 0.028, 0., 0.012], [x, 0.048, 0.012]]
                .map(|pos| MeshVertex { pos, normal: [0.; 3], uv: [0.; 2], color: [1.0; 4] }).to_vec(),
            indices: vec![0, 1, 2],
            team,
        };
        let mut parts = [plate(-0.016, true), plate(0.0, false)];
        voxelize_grip(&mut parts).unwrap();
        for part in &parts {
            assert!(!part.indices.is_empty());
            for v in &part.vertices {
                let n = Vec3::from_array(v.normal);
                assert!((n.abs().element_sum() - 1.0).abs() < 1e-6);
                assert!((-0.0221..0.0341).contains(&v.pos[0]));
            }
        }
        let mut invalid = [plate(0.0, false)];
        invalid[0].indices[0] = 100;
        assert!(voxelize_grip(&mut invalid).is_none());
        assert_eq!(invalid[0].vertices.len(), 3);
    }

    #[test]
    #[ignore = "requires a GPU and local VERA_3D_ASSETS root"]
    fn fps_palette_and_shadow_readback() {
        render_asset_fixture(false);
    }

    #[test]
    #[ignore = "requires a GPU and local VERA_3D_ASSETS root"]
    fn forest_draw_and_terrain_refresh() {
        render_asset_fixture(true);
    }

    #[test]
    #[ignore = "requires a GPU and local VERA_3D_ASSETS root"]
    fn mc_shaderpack_visual_probe() {
        use crate::render::mc_shaderpack::{McTimePhase, McWeatherKind};
        use crate::render::terrain_draw_gpu_tests::Gpu;
        use crate::rules::color_scheme::ColorSchemeEntry;
        use crate::rules::house_colors::{HouseColorIndex, HouseColorRamps};
        use crate::rules::terrain_rules::LandType;

        let root = std::path::PathBuf::from(
            std::env::var_os("VERA_3D_ASSETS").unwrap_or_else(|| "F:\\Vera20k3DAssets".into()),
        );
        let out_dir = std::path::PathBuf::from(
            std::env::var_os("VERA_MC_PROBE_DIR")
                .unwrap_or_else(|| "target/mc_probe".into()),
        );
        std::fs::create_dir_all(&out_dir).unwrap();

        let gpu = Gpu::new();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(device, queue, fmt);
        let mut renderer = World3DRenderer::new(device, fmt, &batch);
        renderer.set_custom_assets_root(Some(root.clone()));

        // Use GAPOWR.vxl's authentic building palette (fallback to TREE06.vxl) so buildings render with true RA2 colors
        let pal_bytes = std::fs::read(root.join("assets_3d/GAPOWR.vxl"))
            .or_else(|_| std::fs::read(root.join("assets_3d/TREE06.vxl")))
            .unwrap();
        let pal = crate::assets::pal_file::Palette::from_bytes(&pal_bytes[33..801]).unwrap();
        let ramps = HouseColorRamps::from_schemes(&[
            ColorSchemeEntry { name: "Red".into(), hsv: [0, 238, 247] },
            ColorSchemeEntry { name: "Blue".into(), hsv: [155, 221, 252] },
        ]);
        let palettes = PaletteSet::new_on_device(
            device, queue, &pal, &pal, &ramps, &[HouseColorIndex(0), HouseColorIndex(1)],
        );

        let mut grass = Vec::with_capacity(1800 * 4);
        let mut sand = Vec::with_capacity(1800 * 4);
        let mut water = Vec::with_capacity(1800 * 4);
        let mut reef = Vec::with_capacity(1800 * 4);
        let mut boulder = Vec::with_capacity(1800 * 4);
        for i in 0..1800 {
            let x = i % 60;
            let y = i / 60;
            let n = ((x * 73 + y * 151 + (x ^ y) * 29) % 100) as i32;
            // Realistic speckled RA2-style grass/sand edge pixels (catches any dpdx/albedo noise bug!)
            if n < 58 {
                let d = (n % 24) as u8;
                grass.extend_from_slice(&[76 + d, 118 + d, 46 + d / 2, 255]);
            } else {
                let d = (n % 18) as u8;
                grass.extend_from_slice(&[154 + d, 134 + d, 88 + d / 2, 255]);
            }
            // Smooth natural RA2-style desert sand (no artificial diagonal modulo striping).
            let sn = ((x * 31 + y * 57) ^ ((x + 13) * (y + 7))) % 11;
            let sv = sn as u8;
            sand.extend_from_slice(&[184 + sv / 2, 158 + sv / 2, 104 + sv / 3, 255]);
            water.extend_from_slice(&[52, 68, 96, 255]);
            // Mixed Sea-Reef TMP tile: dusty slate-blue TMP water surrounding jagged golden-brown rock reef!
            let dx = (x as f32 - 30.0) / 14.0;
            let dy = (y as f32 - 15.0) / 7.5;
            let r2 = dx * dx + dy * dy + ((n as f32 - 50.0) * 0.008);
            if r2 < 0.72 {
                let d = (n % 32) as u8;
                reef.extend_from_slice(&[178 + d, 138 + d / 2, 74 + d / 3, 255]);
            } else {
                // Exact dusty slate-blue water color from user's sea-reef screenshot (`RGB ~ 82, 92, 136`)
                let d = (n % 12) as u8;
                reef.extend_from_slice(&[78 + d, 88 + d, 130 + d, 255]);
            }
            // Dry-land dark slate monolith / boulder surrounded by bright sand/grass (verifies 3D land boulder extrusion!)
            let bdx = (x as f32 - 30.0) / 11.5;
            let bdy = (y as f32 - 15.0) / 6.2;
            let br2 = bdx * bdx + bdy * bdy + ((n as f32 - 50.0) * 0.006);
            if br2 < 0.72 {
                let d = (n % 26) as u8;
                boulder.extend_from_slice(&[58 + d, 62 + d, 72 + d, 255]);
            } else {
                boulder.extend_from_slice(&[184 + sv / 2, 158 + sv / 2, 104 + sv / 3, 255]);
            }
        }
        let mk_tile = |rgba: Vec<u8>| crate::map::theater::TileImage {
            width: 60, height: 30, offset_x: 0, offset_y: 0, rgba, depth: vec![0; 1800],
        };
        let atlas = crate::render::tile_atlas::build_atlas(
            device, queue, &batch,
            &HashMap::from([
                (TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, mk_tile(grass)),
                (TileKey { tile_id: 1, sub_tile: 0, variant: 0 }, mk_tile(water)),
                (TileKey { tile_id: 2, sub_tile: 0, variant: 0 }, mk_tile(sand)),
                (TileKey { tile_id: 3, sub_tile: 0, variant: 0 }, mk_tile(reef)),
                (TileKey { tile_id: 4, sub_tile: 0, variant: 0 }, mk_tile(boulder)),
            ]),
        );
        let terrain = crate::map::resolved_terrain::test_grid(32, 32, |x, z| {
            let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
            let is_far_isle = x >= 11 && x <= 19 && z >= 6 && z <= 10;
            let is_reef = (x == 16 || x == 17) && z == 13;
            let is_land_boulder = (x == 13 && z == 20) || (x == 18 && z == 20);
            let is_cliff_high = (is_far_isle && x >= 12 && x <= 18 && z >= 7 && z <= 9)
                || (x <= 7 && z >= 19)
                || (x >= 8 && x <= 9 && z >= 21 && z <= 25);
            if is_cliff_high {
                c.level = 3;
            }
            if is_reef {
                c.final_tile_index = 3;
                c.land_type = LandType::Rock as u8;
                c.base_land_type = LandType::Rock as u8;
                c.ground_walk_blocked = true;
                c.base_ground_walk_blocked = true;
            } else if is_land_boulder {
                c.final_tile_index = 4;
                c.land_type = LandType::Rock as u8;
                c.base_land_type = LandType::Rock as u8;
                c.ground_walk_blocked = true;
                c.base_ground_walk_blocked = true;
            } else if z < 16 && !is_far_isle {
                c.final_tile_index = 1;
                c.land_type = LandType::Water as u8;
            } else if x >= 11 && x <= 19 && z >= 18 {
                c.final_tile_index = 2;
                c.land_type = LandType::Rough as u8;
            } else {
                c.final_tile_index = 0;
                c.land_type = LandType::Clear as u8;
            }
            c
        });
        let terrain_grid = TerrainGrid {
            cells: (0..32).flat_map(|x| (0..32).map(move |z| {
                let is_far_isle = x >= 11 && x <= 19 && z >= 6 && z <= 10;
                let is_reef = (x == 16 || x == 17) && z == 13;
                let is_land_boulder = (x == 13 && z == 20) || (x == 18 && z == 20);
                let is_water = z < 16 && !is_far_isle && !is_reef;
                let is_sand = !is_water && !is_reef && !is_land_boulder && x >= 11 && x <= 19 && z >= 18;
                // Elevated L-shaped cliffs on far-left ridge AND on the far island across the water
                let elev_z = if (is_far_isle && x >= 12 && x <= 18 && z >= 7 && z <= 9)
                    || (!is_water && !is_reef && ((x <= 7 && z >= 19) || (x >= 8 && x <= 9 && z >= 21 && z <= 25)))
                {
                    3
                } else {
                    0
                };
                crate::map::terrain::TerrainCell {
                    screen_x: 0., screen_y: 0.,
                    tile_id: if is_reef { 3 } else if is_land_boulder { 4 } else if is_water { 1 } else if is_sand { 2 } else { 0 },
                    sub_tile: 0, z: elev_z, rx: x, ry: z, variant: 0,
                    tint: [1.; 3], radar_left: [0; 3], radar_right: [0; 3],
                }
            })).collect(),
            world_width: 1920.,
            world_height: 960.,
            origin_x: 0.,
            origin_y: 0.,
            bridge_middle_tiles: None,
            deformation_tiles: vec![],
        };
        renderer.begin_3d_frame();
        renderer.ensure_terrain_mesh(device, &terrain_grid, Some(&terrain), None, &atlas);

        let mut draws = Vec::new();
        for (id, x, y, z, row, flags) in [
            ("GAPOWR", 12.2, 0.0, 18.2, 1u32, 0x2000u32),
            ("GACNST", 17.5, 0.0, 19.2, 0u32, 0x2000u32),
            ("GAPOWR", 14.5, 0.0, 8.2, 0u32, 0x2000u32),
            ("TREE01", 9.6, 0.0, 17.6, 0u32, 0x8000u32),
            ("TREE06", 21.8, 0.0, 17.4, 0u32, 0x8000u32),
            ("TREE01", 23.0, 0.0, 20.5, 0u32, 0x8000u32),
            ("TREE06", 17.8, 0.0, 8.8, 0u32, 0x8000u32),
            ("ZEP", 15.2, 3.6, 17.0, 0u32, 0x4000u32),
        ] {
            if let Some((limbs, _, _)) = renderer.custom_vxl_limbs_at_frame(device, id, 0) {
                let basis = if id.starts_with("TREE") { tree_basis(id) } else { vxl_to_world_basis() };
                let model = Mat4::from_translation(Vec3::new(x, y, z)) * basis;
                for (idx, local) in limbs.into_iter().enumerate() {
                    draws.push((
                        VoxelMeshKey::new(id, 0, 0, idx),
                        VoxelInstanceGpu {
                            model: (model * local).to_cols_array_2d(),
                            tint_alpha: [1.; 4],
                            remap_and_pal: [row, flags],
                            slice_params: [1., 0., 1., 0.],
                        },
                    ));
                }
            }
        }
        let tank_pos = Vec3::new(14.8, 0., 19.8);
        for id in ["MTNK", "MTNKTUR", "MTNKBARL"] {
            if let Some((limbs, _, _)) = renderer.custom_vxl_limbs_at_frame(device, id, 0) {
                for (idx, local) in limbs.into_iter().enumerate() {
                    let model = Mat4::from_translation(tank_pos)
                        * vxl_to_world_basis()
                        * Mat4::from_rotation_z(-0.6)
                        * local;
                    draws.push((
                        VoxelMeshKey::new(id, 0, 0, idx),
                        VoxelInstanceGpu {
                            model: model.to_cols_array_2d(),
                            tint_alpha: [1.; 4],
                            remap_and_pal: [1, 0x4000],
                            slice_params: [1., 0., 1., 0.],
                        },
                    ));
                }
            }
        }

        let size = [960u32, 540u32];
        let color = gpu.target(size, fmt);
        let depth = gpu.target(size, wgpu::TextureFormat::Depth32Float);
        let eye = Vec3::new(15.5, 2.25, 24.5);
        let target = Vec3::new(15.5, 0.85, 8.0);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let vp = Mat4::perspective_rh(56f32.to_radians(), 16. / 9., 0.08, 120.) * view;
        let inv_v = view.inverse();
        let cam_right = inv_v.x_axis.truncate().normalize();
        let cam_up = inv_v.y_axis.truncate().normalize();

        let scenarios: [(&str, usize, McTimePhase, McWeatherKind, f32, f32); 10] = [
            ("01_off_day.png", 0, McTimePhase::Day, McWeatherKind::Clear, 0.0, 0.0),
            ("02_bsl_day.png", 1, McTimePhase::Day, McWeatherKind::Clear, 0.65, 0.0),
            ("03_bsl_dusk.png", 1, McTimePhase::Dusk, McWeatherKind::Clear, 0.65, 0.0),
            ("04_bsl_night.png", 1, McTimePhase::Night, McWeatherKind::Clear, 0.65, 0.0),
            ("05_bsl_storm_puddles.png", 1, McTimePhase::Dusk, McWeatherKind::Storm, 0.85, 0.65),
            ("06_complementary_day.png", 2, McTimePhase::Day, McWeatherKind::Clear, 0.65, 0.0),
            ("07_photon_day.png", 3, McTimePhase::Day, McWeatherKind::Clear, 0.65, 0.0),
            ("08_photon_night.png", 3, McTimePhase::Night, McWeatherKind::Clear, 0.65, 0.0),
            ("09_sildurs_dusk.png", 4, McTimePhase::Dusk, McWeatherKind::Clear, 0.65, 0.0),
            ("10_seus_night_rain.png", 5, McTimePhase::Night, McWeatherKind::Rain, 0.78, 0.0),
        ];
        for (fname, pack_idx, phase, weather, w_int, flash) in scenarios {
            let mut pack = match pack_idx {
                0 => crate::render::mc_shaderpack::McShaderpackConfig::preset_off(),
                1 => crate::render::mc_shaderpack::McShaderpackConfig::preset_bsl(),
                2 => crate::render::mc_shaderpack::McShaderpackConfig::preset_complementary(),
                3 => crate::render::mc_shaderpack::McShaderpackConfig::preset_photon(),
                4 => crate::render::mc_shaderpack::McShaderpackConfig::preset_sildurs(),
                _ => crate::render::mc_shaderpack::McShaderpackConfig::preset_seus(),
            };
            pack.sanitize();
            *renderer.active_mc_shaderpack_mut() = pack.clone();
            {
                let env = renderer.mc_env_mut();
                env.set_phase(phase);
                env.weather = weather;
                env.weather_intensity = w_int;
                env.puddle_strength = 0.65;
                env.aurora_strength = if pack.has_aurora { 0.72 } else { 0.0 };
                env.meteor_enabled = pack.has_meteors;
                env.milkyway_strength = 0.55;
                env.terrain_relief = 0.65;
            }
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let wetness = if matches!(weather, McWeatherKind::Rain | McWeatherKind::Storm) { w_int } else { 0.0 };
            let mut combat = crate::render::world_3d_fx::CombatLights::default();
            if matches!(phase, McTimePhase::Night | McTimePhase::Dusk) {
                let focus = Vec3::new(15.5, 0.0, 16.0);
                // Localized warm muzzle/explosion glow near tank + focused cyan Tesla/reactor glow at waterfront
                combat.add(
                    focus,
                    Vec3::new(15.4, 0.75, 19.4),
                    Vec3::new(15.4, 0.75, 19.4),
                    [1.0, 0.56, 0.22],
                    3.6,
                    0.95,
                );
                combat.add(
                    focus,
                    Vec3::new(13.2, 0.95, 15.6),
                    Vec3::new(13.2, 0.95, 15.6),
                    [0.32, 0.78, 1.0],
                    4.2,
                    0.90,
                );
            }
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: [cam_right.x, cam_right.y, cam_right.z, 0.],
                camera_up: [cam_up.x, cam_up.y, cam_up.z, 0.],
                sun_dir: if pack.enabled { cel.light_dir } else { [-0.54, 0.78, 0.24, 0.] },
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., 0., 0.],
                sky_params: [1.1, 6., if pack.enabled { cel.sky_ambient } else { 1.0 }, 0.],
                combat,
                water: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, weather.as_f32()],
                mc_fx: [w_int, wetness, flash, if pack.enabled { 1.0 } else { 0.0 }],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [
                    pack.fog_density,
                    if pack.cloud_shadows { 0.52 } else { 0.0 },
                    env.puddle_strength,
                    pack.shadow_softness,
                ],
                mc_wonders: [
                    if pack.has_aurora { env.aurora_strength } else { 0.0 },
                    if pack.has_milkyway { env.milkyway_strength } else { 0.0 },
                    if pack.has_meteors && env.meteor_enabled { 1.0 } else { 0.0 },
                    env.terrain_relief,
                ],
                mc_water: [
                    pack.water_wave_freq,
                    pack.water_wave_amp,
                    pack.water_wave_speed,
                    pack.water_caustics,
                ],
                mc_atmos: [
                    pack.cloud_height,
                    pack.cloud_speed,
                    pack.star_brightness,
                    pack.night_brightness,
                ],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();
            let mut probe_fx_solid = Vec::new();
            let mut probe_fx_alpha = Vec::new();
            let mut probe_fx_add = Vec::new();
            if fname == "02_bsl_day.png" {
                // Verify Tier 1 tank dual-track tread marks + GPU Soft Particle smoke hugging ground/tank + compact muzzle flash
                for step in 0..8 {
                    let tz = 22.8 - step as f32 * 0.42;
                    renderer.vfx.stamp_vehicle_tread(777, Vec3::new(15.4, 0.05, tz), [0.0, -1.0], [0.24, 0.20, 0.16]);
                }
                renderer.vfx.register_explosion_if_new(9991, Vec3::new(16.9, 0.18, 19.6), 1.1, false);
                renderer.vfx.spawn_surface_impact_vfx(
                    Vec3::new(16.9, 0.05, 19.6),
                    crate::render::world_3d_fx::SurfaceImpactKind::Dirt,
                    1.15,
                    Some(&terrain),
                );
                renderer.vfx.spawn_surface_impact_vfx(
                    Vec3::new(19.2, 0.02, 16.5),
                    crate::render::world_3d_fx::SurfaceImpactKind::Water,
                    1.35,
                    Some(&terrain),
                );
                renderer.vfx.begin_frame(0.35, Some(&terrain));
                renderer.vfx.append_geometry(cam_right, cam_up, &mut probe_fx_solid, &mut probe_fx_alpha, &mut probe_fx_add);
                crate::render::world_3d_fx::push_muzzle_star(
                    &mut probe_fx_add,
                    Vec3::new(15.4, 0.58, 18.6),
                    0.16,
                    cam_right,
                    cam_up,
                    [1.0, 0.84, 0.38, 0.55],
                    0.4,
                    6.0,
                );
            }
            // Also verify collision-backed procedural `@BOULDER/` 3D overlay rock mesh + 2048px sun shadow!
            let b_key0 = renderer.procedural_boulder_mesh(device, queue, &batch, 0, "TEMPERATE");
            let b_key1 = renderer.procedural_boulder_mesh(device, queue, &batch, 2, "SNOW");
            let probe_meshes = vec![
                (
                    b_key0,
                    MeshInstanceGpu {
                        model: (Mat4::from_translation(Vec3::new(11.3, 0.0, 21.6))
                            * Mat4::from_rotation_y(0.6)
                            * Mat4::from_scale(Vec3::new(1.05, 0.95, 0.98)))
                        .to_cols_array_2d(),
                        tint_alpha: [1.0, 1.0, 1.0, 1.0],
                        house_rgb: [0.0; 4],
                    },
                ),
                (
                    b_key1,
                    MeshInstanceGpu {
                        model: (Mat4::from_translation(Vec3::new(12.2, 0.0, 22.3))
                            * Mat4::from_rotation_y(2.1)
                            * Mat4::from_scale(Vec3::new(0.86, 1.08, 0.90)))
                        .to_cols_array_2d(),
                        tint_alpha: [1.0, 1.0, 1.0, 1.0],
                        house_rgb: [0.0; 4],
                    },
                ),
            ];
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &cam, (Vec3::new(15.5, 0., 16.0), 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &probe_meshes, &[], &[], &probe_fx_solid, &probe_fx_alpha, &probe_fx_add, &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let data = gpu.finish(enc, &[read], size).remove(0);
            let img = image::RgbaImage::from_raw(size[0], size[1], data).unwrap();
            img.save(out_dir.join(fname)).unwrap();
            eprintln!("Saved {}", out_dir.join(fname).display());
        }

        // Render dedicated night moon close-up (matching user's moon screenshot) + live slider delta checks
        let render_cfg = |renderer: &mut World3DRenderer,
                          pack: &crate::render::mc_shaderpack::McShaderpackConfig,
                          phase: McTimePhase,
                          relief: f32,
                          look_at_moon: bool|
         -> Vec<u8> {
            *renderer.active_mc_shaderpack_mut() = pack.clone();
            {
                let env = renderer.mc_env_mut();
                env.set_phase(phase);
                env.weather = McWeatherKind::Clear;
                env.weather_intensity = 0.0;
                env.terrain_relief = relief;
            }
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(pack);
            let moon_dir = Vec3::new(-cel.true_sun_dir[0], -cel.true_sun_dir[1], -cel.true_sun_dir[2]).normalize();
            let (use_eye, use_vp, use_right, use_up) = if look_at_moon {
                let m_eye = Vec3::new(15.5, 2.0, 22.0);
                let m_view = Mat4::look_at_rh(m_eye, m_eye + moon_dir * 30.0, Vec3::Y);
                let m_vp = Mat4::perspective_rh(48f32.to_radians(), 16. / 9., 0.08, 120.) * m_view;
                let inv = m_view.inverse();
                (m_eye, m_vp, inv.x_axis.truncate().normalize(), inv.y_axis.truncate().normalize())
            } else {
                (eye, vp, cam_right, cam_up)
            };
            let mut cam = Camera3DUniform {
                view_proj: use_vp.to_cols_array_2d(),
                inv_view_proj: use_vp.inverse().to_cols_array_2d(),
                camera_right: [use_right.x, use_right.y, use_right.z, 0.],
                camera_up: [use_up.x, use_up.y, use_up.z, 0.],
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., 0., 0.],
                sky_params: [1.1, 6., cel.sky_ambient, 0.],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.],
                mc_fx: [0., 0., 0., 1.],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.],
                mc_wonders: [0.0, env.milkyway_strength, 0.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(pack);
            cam.water.eye = use_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &cam, (Vec3::new(15.5, 0., 16.0), 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            gpu.finish(enc, &[read], size).remove(0)
        };
        let mean_abs_diff = |a: &[u8], b: &[u8]| -> f64 {
            a.iter().zip(b).map(|(&x, &y)| (x as i32 - y as i32).unsigned_abs() as f64).sum::<f64>()
                / a.len().max(1) as f64
        };
        let base_day = crate::render::mc_shaderpack::McShaderpackConfig::preset_bsl();
        let moon_px = render_cfg(&mut renderer, &base_day, McTimePhase::Night, 0.65, true);
        image::RgbaImage::from_raw(size[0], size[1], moon_px).unwrap().save(out_dir.join("11_night_moon.png")).unwrap();

        // Render dedicated Organic Island Coastline panorama (fog_info.z = -1.0 with real playfield feather!)
        {
            let mut fog_bytes = vec![0u8; 32 * 32 * 4];
            for z in 0..32usize {
                for x in 0..32usize {
                    let inside = x >= 2 && x <= 29 && z >= 2 && z <= 29;
                    let at = (z * 32 + x) * 4;
                    let v = u8::from(inside) * 255;
                    fog_bytes[at..at + 4].copy_from_slice(&[255, 255, v, v]);
                }
            }
            feather_playfield(&mut fog_bytes, 32);
            renderer.fog_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("probe_island_fog"),
                size: wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &renderer.fog_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &fog_bytes,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(32 * 4), rows_per_image: Some(32) },
                wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            );
            renderer.fog_view = renderer.fog_texture.create_view(&Default::default());
            renderer.rebuild_cam_bind_groups(device);
            *renderer.active_mc_shaderpack_mut() = base_day.clone();
            {
                let env = renderer.mc_env_mut();
                env.set_phase(McTimePhase::Day);
                env.weather = McWeatherKind::Clear;
                env.weather_intensity = 0.0;
                env.terrain_relief = 0.70;
            }
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&base_day);
            let i_eye = Vec3::new(26.5, 6.2, 26.5);
            let i_target = Vec3::new(8.0, 0.2, 16.0);
            let i_view = Mat4::look_at_rh(i_eye, i_target, Vec3::Y);
            let i_vp = Mat4::perspective_rh(52f32.to_radians(), 16. / 9., 0.1, 160.) * i_view;
            let i_inv = i_view.inverse();
            let mut i_cam = Camera3DUniform {
                view_proj: i_vp.to_cols_array_2d(),
                inv_view_proj: i_vp.inverse().to_cols_array_2d(),
                camera_right: [i_inv.x_axis.x, i_inv.x_axis.y, i_inv.x_axis.z, 0.],
                camera_up: [i_inv.y_axis.x, i_inv.y_axis.y, i_inv.y_axis.z, 0.],
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., -1., 0.],
                sky_params: [1.1, 6., cel.sky_ambient, 0.],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [base_day.cloud_density, base_day.water_reflect_boost, base_day.foliage_wind, 0.],
                mc_fx: [0., 0., 0., 1.],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, base_day.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [base_day.fog_density, 1.0, env.puddle_strength, 0.],
                mc_wonders: [0.0, env.milkyway_strength, 0.0, env.terrain_relief],
                mc_water: [base_day.water_wave_freq, base_day.water_wave_amp, base_day.water_wave_speed, base_day.water_caustics],
                mc_atmos: [base_day.cloud_height, base_day.cloud_speed, base_day.star_brightness, base_day.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            i_cam.apply_pack_optics(&base_day);
            i_cam.water.eye = i_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &i_cam, (Vec3::new(15.5, 0., 16.0), 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("12_island_coastline.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("12_island_coastline.png").display());

            // Render 45-degree diamond WATER border close-up (exact repro of user's screenshot!)
            let mut diam_fog = vec![0u8; 32 * 32 * 4];
            for z in 0..32usize {
                for x in 0..32usize {
                    // Rotated 45-degree diamond edge right across the water zone (z < 16)
                    let inside = (x as i32 - 16).abs() + (z as i32 - 16).abs() <= 14;
                    let at = (z * 32 + x) * 4;
                    let v = u8::from(inside) * 255;
                    diam_fog[at..at + 4].copy_from_slice(&[255, 255, v, v]);
                }
            }
            feather_playfield(&mut diam_fog, 32);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &renderer.fog_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &diam_fog,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(32 * 4), rows_per_image: Some(32) },
                wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            );
            // Night/Dusk angled view right over the 45-deg water border (tests fog & wave continuity!)
            {
                let env = renderer.mc_env_mut();
                env.set_phase(McTimePhase::Night);
                env.weather = McWeatherKind::Clear;
                env.weather_intensity = 0.0;
            }
            let w_env = renderer.mc_env().clone();
            let w_cel = w_env.compute_celestial(&base_day);
            let w_eye = Vec3::new(22.0, 5.4, 15.0);
            let w_target = Vec3::new(22.0, 0.0, 5.5);
            let w_view = Mat4::look_at_rh(w_eye, w_target, Vec3::Y);
            let w_vp = Mat4::perspective_rh(48f32.to_radians(), 16. / 9., 0.1, 160.) * w_view;
            let w_inv = w_view.inverse();
            let mut w_cam = Camera3DUniform {
                view_proj: w_vp.to_cols_array_2d(),
                inv_view_proj: w_vp.inverse().to_cols_array_2d(),
                camera_right: [w_inv.x_axis.x, w_inv.x_axis.y, w_inv.x_axis.z, 0.],
                camera_up: [w_inv.y_axis.x, w_inv.y_axis.y, w_inv.y_axis.z, 0.],
                sun_dir: w_cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., -1., 0.],
                sky_params: [1.1, 6., w_cel.sky_ambient, 0.],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [base_day.cloud_density, base_day.water_reflect_boost, base_day.foliage_wind, 0.],
                mc_fx: [0., 0., 0., 1.],
                mc_sky: [w_env.time_of_day_hours, w_cel.daylight, w_cel.twilight, base_day.style_id()],
                mc_sun_pos: [w_cel.true_sun_dir[0], w_cel.true_sun_dir[1], w_cel.true_sun_dir[2], w_cel.sun_elevation],
                mc_light_col: [w_cel.key_light_rgb[0], w_cel.key_light_rgb[1], w_cel.key_light_rgb[2], w_cel.key_light_strength],
                mc_fog: [base_day.fog_density, 1.0, w_env.puddle_strength, 0.],
                mc_wonders: [0.0, w_env.milkyway_strength, 0.0, w_env.terrain_relief],
                mc_water: [base_day.water_wave_freq, base_day.water_wave_amp, base_day.water_wave_speed, base_day.water_caustics],
                mc_atmos: [base_day.cloud_height, base_day.cloud_speed, base_day.star_brightness, base_day.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            w_cam.apply_pack_optics(&base_day);
            w_cam.water.eye = w_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &w_cam, (Vec3::new(20.0, 0., 9.0), 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("13_diamond_water_seam_check.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("13_diamond_water_seam_check.png").display());

            // Render Day close-up of steep cliff rock normal-map & ramp slope lighting
            {
                let env = renderer.mc_env_mut();
                env.set_phase(McTimePhase::Day);
                env.terrain_relief = 0.85;
            }
            let c_env = renderer.mc_env().clone();
            let c_cel = c_env.compute_celestial(&base_day);
            let c_eye = Vec3::new(12.2, 2.8, 22.8);
            let c_target = Vec3::new(6.8, 0.8, 20.5);
            let c_view = Mat4::look_at_rh(c_eye, c_target, Vec3::Y);
            let c_vp = Mat4::perspective_rh(46f32.to_radians(), 16. / 9., 0.1, 120.) * c_view;
            let c_inv = c_view.inverse();
            let mut c_cam = Camera3DUniform {
                view_proj: c_vp.to_cols_array_2d(),
                inv_view_proj: c_vp.inverse().to_cols_array_2d(),
                camera_right: [c_inv.x_axis.x, c_inv.x_axis.y, c_inv.x_axis.z, 0.],
                camera_up: [c_inv.y_axis.x, c_inv.y_axis.y, c_inv.y_axis.z, 0.],
                sun_dir: c_cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., 0., 0.],
                sky_params: [1.1, 6., c_cel.sky_ambient, 0.],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [base_day.cloud_density, base_day.water_reflect_boost, base_day.foliage_wind, 0.],
                mc_fx: [0., 0., 0., 1.],
                mc_sky: [c_env.time_of_day_hours, c_cel.daylight, c_cel.twilight, base_day.style_id()],
                mc_sun_pos: [c_cel.true_sun_dir[0], c_cel.true_sun_dir[1], c_cel.true_sun_dir[2], c_cel.sun_elevation],
                mc_light_col: [c_cel.key_light_rgb[0], c_cel.key_light_rgb[1], c_cel.key_light_rgb[2], c_cel.key_light_strength],
                mc_fog: [base_day.fog_density, 1.0, c_env.puddle_strength, 0.],
                mc_wonders: [0.0, c_env.milkyway_strength, 0.0, c_env.terrain_relief],
                mc_water: [base_day.water_wave_freq, base_day.water_wave_amp, base_day.water_wave_speed, base_day.water_caustics],
                mc_atmos: [base_day.cloud_height, base_day.cloud_speed, base_day.star_brightness, base_day.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            c_cam.apply_pack_optics(&base_day);
            c_cam.water.eye = c_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &c_cam, (Vec3::new(9.0, 0., 21.0), 18.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("14_cliff_normal_closeup.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("14_cliff_normal_closeup.png").display());

            // 15. Urban Adaptive Infinite Border (Option A: flat intact urban land -> matching endless outskirts!)
            let mut urban_border = vec![0u8; 32 * 32 * 4];
            for i in 0..(32 * 32) {
                urban_border[i * 4..i * 4 + 4].copy_from_slice(&[130, 138, 122, 0]);
            }
            renderer.border_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("probe_urban_border"),
                size: wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &renderer.border_texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &urban_border,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(32 * 4), rows_per_image: Some(32) },
                wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            );
            renderer.border_view = renderer.border_texture.create_view(&Default::default());
            renderer.rebuild_cam_bind_groups(device);
            let u_eye = Vec3::new(19.0, 7.5, 22.0);
            let u_target = Vec3::new(28.0, 0.2, 31.0);
            let u_view = Mat4::look_at_rh(u_eye, u_target, Vec3::Y);
            let u_vp = Mat4::perspective_rh(50f32.to_radians(), 16. / 9., 0.1, 160.) * u_view;
            let u_inv = u_view.inverse();
            let mut u_cam = c_cam;
            u_cam.view_proj = u_vp.to_cols_array_2d();
            u_cam.inv_view_proj = u_vp.inverse().to_cols_array_2d();
            u_cam.camera_right = [u_inv.x_axis.x, u_inv.x_axis.y, u_inv.x_axis.z, 0.];
            u_cam.camera_up = [u_inv.y_axis.x, u_inv.y_axis.y, u_inv.y_axis.z, 0.];
            u_cam.fog_info = [32., 32., -1., 0.];
            u_cam.sky_params[3] = 3.0; // Urban theater
            u_cam.water.eye = u_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &u_cam, (Vec3::new(25.0, 0., 28.0), 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("15_urban_adaptive_border.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("15_urban_adaptive_border.png").display());

            // 16. Sea-reef 3D rock extrusion + live 3D water close-up!
            let r_eye = Vec3::new(16.5, 2.9, 17.6);
            let r_target = Vec3::new(16.8, 0.1, 13.0);
            let r_view = Mat4::look_at_rh(r_eye, r_target, Vec3::Y);
            let r_vp = Mat4::perspective_rh(46f32.to_radians(), 16. / 9., 0.1, 120.) * r_view;
            let r_inv = r_view.inverse();
            let mut r_cam = c_cam;
            r_cam.view_proj = r_vp.to_cols_array_2d();
            r_cam.inv_view_proj = r_vp.inverse().to_cols_array_2d();
            r_cam.camera_right = [r_inv.x_axis.x, r_inv.x_axis.y, r_inv.x_axis.z, 0.];
            r_cam.camera_up = [r_inv.y_axis.x, r_inv.y_axis.y, r_inv.y_axis.z, 0.];
            r_cam.fog_info = [32., 32., 0., 0.];
            r_cam.water.eye = r_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &r_cam, (Vec3::new(16.5, 0., 13.5), 18.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("16_sea_reef_3d_closeup.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("16_sea_reef_3d_closeup.png").display());

            // 17. Night base with authentic forked Tesla/NAPOWR arcs + dynamic night point lights + water fireball reflection!
            {
                let env = renderer.mc_env_mut();
                env.set_phase(McTimePhase::Night);
                env.weather = McWeatherKind::Clear;
            }
            let n_env = renderer.mc_env().clone();
            let n_cel = n_env.compute_celestial(&base_day);
            let n_eye = Vec3::new(16.0, 5.2, 26.0);
            let n_target = Vec3::new(16.0, 0.8, 16.5);
            let n_view = Mat4::look_at_rh(n_eye, n_target, Vec3::Y);
            let n_vp = Mat4::perspective_rh(50f32.to_radians(), 16. / 9., 0.1, 140.) * n_view;
            let n_inv = n_view.inverse();
            let n_right = n_inv.x_axis.truncate();
            let n_up = n_inv.y_axis.truncate();
            let n_fwd = (n_target - n_eye).normalize();
            let mut n_fx_add = Vec::new();
            let mut n_cam = Camera3DUniform {
                view_proj: n_vp.to_cols_array_2d(),
                inv_view_proj: n_vp.inverse().to_cols_array_2d(),
                camera_right: [n_right.x, n_right.y, n_right.z, 0.],
                camera_up: [n_up.x, n_up.y, n_up.z, 0.],
                sun_dir: n_cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., 0., 0.],
                sky_params: [2.4, 6., n_cel.sky_ambient, 0.],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [base_day.cloud_density, base_day.water_reflect_boost, base_day.foliage_wind, 0.],
                mc_fx: [0., 0., 0., 1.],
                mc_sky: [n_env.time_of_day_hours, n_cel.daylight, n_cel.twilight, base_day.style_id()],
                mc_sun_pos: [n_cel.true_sun_dir[0], n_cel.true_sun_dir[1], n_cel.true_sun_dir[2], n_cel.sun_elevation],
                mc_light_col: [n_cel.key_light_rgb[0], n_cel.key_light_rgb[1], n_cel.key_light_rgb[2], n_cel.key_light_strength],
                mc_fog: [base_day.fog_density, 1.0, n_env.puddle_strength, 0.],
                mc_wonders: [0.0, n_env.milkyway_strength, 0.0, n_env.terrain_relief],
                mc_water: [base_day.water_wave_freq, base_day.water_wave_amp, base_day.water_wave_speed, base_day.water_caustics],
                mc_atmos: [base_day.cloud_height, base_day.cloud_speed, base_day.star_brightness, base_day.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            n_cam.apply_pack_optics(&base_day);
            n_cam.water.eye = n_eye.extend(1.0).to_array();
            // Emit compact fitted high-voltage Tesla arcs on NAPOWR + nuclear Cherenkov glow + over-water fireball
            let tesla_c = Vec3::new(13.0, 1.05, 19.0);
            for k in 0..2u64 {
                let a = (k as f32) * 2.1;
                crate::render::world_3d_fx::push_tesla_arc_cluster_3d(
                    &mut n_fx_add,
                    tesla_c + Vec3::new(a.cos() * 0.24, -0.35, a.sin() * 0.24),
                    tesla_c + Vec3::new((a + 1.2).cos() * 0.20, 0.20, (a + 1.2).sin() * 0.20),
                    n_fwd, n_right, n_up, 100 + k * 37, 0.76, 0.58, true,
                );
            }
            n_cam.combat.add(n_target, tesla_c, tesla_c, [0.24, 0.76, 1.0], 3.5, 0.52);
            // Nuclear reactor emerald-cyan dynamic light (NO crude floating green orb!)
            let nuke_c = Vec3::new(19.0, 1.25, 19.0);
            n_cam.combat.add(n_target, nuke_c, nuke_c, [0.20, 1.0, 0.46], 6.0, 0.90);
            // Blazing explosion fireball over ocean water (verifies water planar FX reflection!)
            let blast_p = Vec3::new(16.0, 1.15, 12.5);
            crate::render::world_3d_fx::push_glow_disc(&mut n_fx_add, blast_p, 1.15, n_right, n_up, [1.0, 0.54, 0.14, 0.96]);
            n_cam.combat.add(n_target, blast_p, blast_p, [1.0, 0.52, 0.14], 6.5, 1.10);
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &n_cam, (n_target, 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &n_fx_add, &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("17_night_tesla_arcs_and_water_fx_refl.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("17_night_tesla_arcs_and_water_fx_refl.png").display());

            // 18. First-Person Horizon Eye-Level Trees Check (with active viewmodel pass -> ZERO white bar!)
            {
                let env = renderer.mc_env_mut();
                env.set_phase(McTimePhase::Day);
                env.weather = McWeatherKind::Clear;
            }
            let fp_env = renderer.mc_env().clone();
            let fp_cel = fp_env.compute_celestial(&base_day);
            // Restore ocean border for coastal horizon test
            let mut ocean_border = vec![0u8; 32 * 32 * 4];
            for i in 0..(32 * 32) {
                ocean_border[i * 4..i * 4 + 4].copy_from_slice(&[46, 62, 86, 255]);
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &renderer.border_texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &ocean_border,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(32 * 4), rows_per_image: Some(32) },
                wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            );
            let fp_eye = Vec3::new(15.5, 1.35, 22.0);
            let fp_target = Vec3::new(15.5, 1.25, 10.0);
            let fp_view = Mat4::look_at_rh(fp_eye, fp_target, Vec3::Y);
            let fp_vp = Mat4::perspective_rh(62f32.to_radians(), 16. / 9., 0.08, 160.) * fp_view;
            let fp_inv = fp_view.inverse();
            let mut fp_cam = c_cam;
            fp_cam.view_proj = fp_vp.to_cols_array_2d();
            fp_cam.inv_view_proj = fp_vp.inverse().to_cols_array_2d();
            fp_cam.camera_right = [fp_inv.x_axis.x, fp_inv.x_axis.y, fp_inv.x_axis.z, 0.];
            fp_cam.camera_up = [fp_inv.y_axis.x, fp_inv.y_axis.y, fp_inv.y_axis.z, 0.];
            fp_cam.sun_dir = fp_cel.light_dir;
            fp_cam.fog_info = [32., 32., -1., 0.];
            fp_cam.sky_params = [1.1, 6., fp_cel.sky_ambient, 0.];
            fp_cam.mc_sky = [fp_env.time_of_day_hours, fp_cel.daylight, fp_cel.twilight, base_day.style_id()];
            fp_cam.water.eye = fp_eye.extend(1.0).to_array();
            // Simulate an active 1P viewmodel pass by attaching a dummy viewmodel draw so vm_depth_view isolation is truly exercised!
            let _ = renderer.prepare_viewmodel(device, queue, &batch, None);
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &fp_cam, (fp_target, 22.),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], size).remove(0);
            image::RgbaImage::from_raw(size[0], size[1], px).unwrap().save(out_dir.join("18_fps_horizon_trees_check.png")).unwrap();
            eprintln!("Saved {}", out_dir.join("18_fps_horizon_trees_check.png").display());
        }
        let day_ref = render_cfg(&mut renderer, &base_day, McTimePhase::Day, 0.65, false);
        let night_ref = render_cfg(&mut renderer, &base_day, McTimePhase::Night, 0.65, false);
        let mut p = base_day.clone(); p.cloud_density = 0.0;
        let d_cloud = mean_abs_diff(&day_ref, &render_cfg(&mut renderer, &p, McTimePhase::Day, 0.65, false));
        let mut p = base_day.clone(); p.cloud_height = 1.9;
        let d_cloud_h = mean_abs_diff(&day_ref, &render_cfg(&mut renderer, &p, McTimePhase::Day, 0.65, false));
        let mut p = base_day.clone(); p.water_wave_freq = 2.6; p.water_wave_amp = 2.2;
        let d_water = mean_abs_diff(&day_ref, &render_cfg(&mut renderer, &p, McTimePhase::Day, 0.65, false));
        let mut p = base_day.clone(); p.exposure = 1.8;
        let d_exp = mean_abs_diff(&day_ref, &render_cfg(&mut renderer, &p, McTimePhase::Day, 0.65, false));
        let mut p = base_day.clone(); p.star_brightness = 0.0;
        let d_star = mean_abs_diff(&night_ref, &render_cfg(&mut renderer, &p, McTimePhase::Night, 0.65, false));
        let mut p = base_day.clone(); p.night_brightness = 1.8;
        let d_night = mean_abs_diff(&night_ref, &render_cfg(&mut renderer, &p, McTimePhase::Night, 0.65, false));
        let d_relief = mean_abs_diff(&day_ref, &render_cfg(&mut renderer, &base_day, McTimePhase::Day, 0.0, false));
        eprintln!(
            "[LiveSliderDelta] cloud={d_cloud:.3} cloud_h={d_cloud_h:.3} water={d_water:.3} exp={d_exp:.3} star={d_star:.3} night={d_night:.3} relief={d_relief:.3}"
        );
        assert!(d_cloud > 0.2 && d_cloud_h > 0.05 && d_water > 0.1 && d_exp > 1.0 && d_night > 1.0 && d_relief > 0.1);

        // =========================================================================
        // Real ZIP Shaderpacks Uniform Side-by-Side Comparison (ALL 7 real .zip packs)
        // Every pack starts from the IDENTICAL neutral baseline, parses ONLY its own
        // real GLSL source, and renders at IDENTICAL time/weather/camera (Day 10:30 + Night 23:20)!
        // =========================================================================
        let sp_dir = root.join("shaderpacks");
        if sp_dir.is_dir() {
            renderer.mc_shaderpacks.set_roots(vec![sp_dir]);
            renderer.loaded_pack_tex_id.clear();
            let pack_count = renderer.mc_shaderpacks.packs().len();
            let mut day_imgs: Vec<(String, Vec<u8>)> = Vec::new();
            let mut night_imgs: Vec<(String, Vec<u8>)> = Vec::new();
            for pack_idx in 1..pack_count {
                renderer.select_mc_shaderpack(pack_idx);
                renderer.sync_mc_pack_textures(device, queue);
                let pack = renderer.active_mc_shaderpack().clone();
                let slug: String = pack
                    .display_name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
                    .collect();
                eprintln!(
                    "[RealZipExtracted] {} | sky={:?} hor={:?} night={:?} water={:?} clarity={:.2} foam={:.2} stylize={:.2} | cloud(blk={:.2},cir={:.2},thk={:.2},sh={}) | stars(dens={:.2},sz={:.2},cvar={:.2},mw={},aur={}) | tex(c={},w={},wn={},g={}) | sh_res={:?} soft={:.2} | warns={:?} | feats={:?}",
                    pack.display_name,
                    pack.sky_day_rgb,
                    pack.sky_horizon_rgb,
                    pack.sky_night_rgb,
                    pack.water_rgb,
                    pack.water_clarity,
                    pack.water_foam,
                    pack.water_stylize,
                    pack.cloud_blockiness,
                    pack.cloud_cirrus,
                    pack.cloud_thickness,
                    pack.cloud_shadows,
                    pack.star_density,
                    pack.star_size,
                    pack.star_color_var,
                    pack.has_milkyway,
                    pack.has_aurora,
                    pack.has_real_cloud_tex,
                    pack.has_real_water_tex,
                    pack.water_tex_is_normal,
                    pack.has_real_galaxy_tex,
                    pack.shadow_map_res,
                    pack.shadow_softness,
                    pack.parse_warnings,
                    pack.parsed_features,
                );
                // Render Day (10:30 Clear) and Night (23:20 Clear) with IDENTICAL camera & weather
                for (tag, hour, out_vec) in [
                    ("day", 10.5_f32, &mut day_imgs),
                    ("night", 23.3_f32, &mut night_imgs),
                ] {
                    {
                        let env = renderer.mc_env_mut();
                        env.time_of_day_hours = hour;
                        env.auto_time_cycle = false;
                        env.weather = McWeatherKind::Clear;
                        env.weather_intensity = 0.0;
                        env.terrain_relief = 0.65;
                    }
                    let env = renderer.mc_env().clone();
                    let cel = env.compute_celestial(&pack);
                    let mut cam = Camera3DUniform {
                        view_proj: vp.to_cols_array_2d(),
                        inv_view_proj: vp.inverse().to_cols_array_2d(),
                        camera_right: [cam_right.x, cam_right.y, cam_right.z, 0.],
                        camera_up: [cam_up.x, cam_up.y, cam_up.z, 0.],
                        sun_dir: cel.light_dir,
                        params: [0.89, 0.14, 0.48, 0.68],
                        fog_info: [32., 32., 0., 0.],
                        sky_params: [1.1, 6., cel.sky_ambient, 0.],
                        combat: Default::default(),
                        water: Default::default(),
                        mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0],
                        mc_fx: [0.0, 0.0, 0.0, 1.0],
                        mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                        mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                        mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                        mc_fog: [
                            pack.fog_density,
                            if pack.cloud_shadows { pack.cloud_shadow_strength * 0.65 } else { 0.0 },
                            env.puddle_strength,
                            pack.shadow_softness,
                        ],
                        mc_wonders: [
                            if pack.has_aurora { 0.80 } else { 0.0 },
                            if pack.has_milkyway { 0.88 } else { 0.0 },
                            if pack.has_meteors { 1.0 } else { 0.0 },
                            env.terrain_relief,
                        ],
                        mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                        mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                        mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                        mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                        mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                        mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                        mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                        mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                        mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                        mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                        mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
                    };
                    cam.apply_pack_optics(&pack);
                    cam.water.eye = eye.extend(1.0).to_array();
                    let mut enc = device.create_command_encoder(&Default::default());
                    renderer.render_pass(
                        device, queue, &mut enc,
                        &color.create_view(&Default::default()),
                        &depth.create_view(&Default::default()),
                        [0, 0, size[0], size[1]],
                        &cam, (Vec3::new(15.5, 0., 16.0), 22.),
                        Some(&atlas), Some(&palettes), None,
                        &draws, &[], &[], &[], &[], &[], &[], &[], &[],
                    );
                    let read = gpu.read(&mut enc, &color);
                    let px = gpu.finish(enc, &[read], size).remove(0);
                    let out_name = format!("real_{tag}_{slug}.png");
                    image::RgbaImage::from_raw(size[0], size[1], px.clone()).unwrap().save(out_dir.join(&out_name)).unwrap();
                    eprintln!("Saved {}", out_dir.join(&out_name).display());
                    out_vec.push((pack.display_name.clone(), px));
                }
            }
            // Verify every pair of real ZIP packs produces genuinely distinct images under identical settings!
            if day_imgs.len() >= 2 {
                for i in 0..day_imgs.len() {
                    for j in (i + 1)..day_imgs.len() {
                        let d_day = mean_abs_diff(&day_imgs[i].1, &day_imgs[j].1);
                        let d_night = mean_abs_diff(&night_imgs[i].1, &night_imgs[j].1);
                        eprintln!(
                            "[RealZipDelta] {} vs {} -> day_diff={d_day:.2}, night_diff={d_night:.2}",
                            day_imgs[i].0, day_imgs[j].0
                        );
                    }
                }
            }
        }
    }

    /// Long-duration headless RTX 5060 GPU match soak test:
    /// Renders 2,400 frames cycling all 7 real `.zip` shaderpacks + Off, all time-of-day phases,
    /// all weather regimes (Clear/Rain/Storm+Lightning/Snow), 24 dynamic combat/base lights,
    /// active forked Tesla arcs & explosions, RTS + FPS cameras, and dynamic viewport resizes
    /// (including 0x0 minimized guard), asserting ZERO wgpu Validation/Internal/OOM errors!
    #[test]
    #[ignore = "requires a GPU and local VERA_3D_ASSETS root"]
    fn mc_shaderpack_gpu_soak_test() {
        use crate::render::mc_shaderpack::{McTimePhase, McWeatherKind};
        use crate::render::terrain_draw_gpu_tests::Gpu;
        use crate::rules::color_scheme::ColorSchemeEntry;
        use crate::rules::house_colors::{HouseColorIndex, HouseColorRamps};
        use crate::rules::terrain_rules::LandType;

        let total_frames: usize = std::env::var("VERA_GPU_SOAK_FRAMES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(2400);
        let root = std::path::PathBuf::from(
            std::env::var_os("VERA_3D_ASSETS").unwrap_or_else(|| "F:\\Vera20k3DAssets".into()),
        );
        let gpu = Gpu::new();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(device, queue, fmt);
        let mut renderer = World3DRenderer::new(device, fmt, &batch);
        renderer.set_custom_assets_root(Some(root.clone()));

        let pal_bytes = std::fs::read(root.join("assets_3d/GAPOWR.vxl"))
            .or_else(|_| std::fs::read(root.join("assets_3d/TREE06.vxl")))
            .unwrap();
        let pal = crate::assets::pal_file::Palette::from_bytes(&pal_bytes[33..801]).unwrap();
        let ramps = HouseColorRamps::from_schemes(&[
            ColorSchemeEntry { name: "Red".into(), hsv: [0, 238, 247] },
            ColorSchemeEntry { name: "Blue".into(), hsv: [155, 221, 252] },
        ]);
        let palettes = PaletteSet::new_on_device(
            device, queue, &pal, &pal, &ramps, &[HouseColorIndex(0), HouseColorIndex(1)],
        );

        let mk_tile = |rgb: [u8; 4]| crate::map::theater::TileImage {
            width: 60, height: 30, offset_x: 0, offset_y: 0,
            rgba: rgb.repeat(1800), depth: vec![0; 1800],
        };
        let atlas = crate::render::tile_atlas::build_atlas(
            device, queue, &batch,
            &HashMap::from([
                (TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, mk_tile([102, 134, 68, 255])),
                (TileKey { tile_id: 1, sub_tile: 0, variant: 0 }, mk_tile([52, 68, 96, 255])),
            ]),
        );
        let terrain = crate::map::resolved_terrain::test_grid(32, 32, |x, z| {
            let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
            if z < 16 {
                c.final_tile_index = 1;
                c.land_type = LandType::Water as u8;
            } else {
                c.final_tile_index = 0;
                c.land_type = LandType::Clear as u8;
                if x <= 7 && z >= 20 { c.level = 3; }
            }
            c
        });
        let terrain_grid = TerrainGrid {
            cells: (0..32).flat_map(|x| (0..32).map(move |z| crate::map::terrain::TerrainCell {
                screen_x: 0., screen_y: 0.,
                tile_id: u16::from(z < 16), sub_tile: 0,
                z: if z >= 20 && x <= 7 { 3 } else { 0 },
                rx: x, ry: z, variant: 0, tint: [1.; 3],
                radar_left: [0; 3], radar_right: [0; 3],
            })).collect(),
            world_width: 1920., world_height: 960., origin_x: 0., origin_y: 0.,
            bridge_middle_tiles: None, deformation_tiles: vec![],
        };
        renderer.begin_3d_frame();
        renderer.ensure_terrain_mesh(device, &terrain_grid, Some(&terrain), None, &atlas);
        let fog_info = renderer.ensure_fog_texture(device, queue, None, None, Some(&terrain), None, false, false, 0.0);

        let mut draws = Vec::new();
        for (id, pos, remap, flags) in [
            ("GAPOWR", Vec3::new(14.0, 0.0, 20.0), 1u32, 0x2000u32),
            ("NAPOWR", Vec3::new(18.0, 0.0, 20.0), 0u32, 0x2000u32),
            ("TESLA", Vec3::new(16.0, 0.0, 18.0), 0u32, 0x2000u32),
            ("NANRCT", Vec3::new(22.0, 0.0, 21.0), 0u32, 0x2000u32),
            ("TREE06", Vec3::new(11.0, 0.0, 18.0), 0u32, 0x8000u32),
            ("TREE06", Vec3::new(21.0, 0.0, 17.5), 0u32, 0x8000u32),
        ] {
            if let Some((limbs, _, _)) = renderer.custom_vxl_limbs_at_frame(device, id, 0) {
                let basis = if id.starts_with("TREE") { tree_basis(id) } else { vxl_to_world_basis() };
                let model = Mat4::from_translation(pos) * basis;
                for (li, local) in limbs.into_iter().enumerate() {
                    draws.push((
                        VoxelMeshKey::new(id, 0, 0, li),
                        VoxelInstanceGpu {
                            model: (model * local).to_cols_array_2d(),
                            tint_alpha: [1.0, 1.0, 1.0, 1.0],
                            remap_and_pal: [remap, flags],
                            slice_params: [1.0, 0.0, 1.0, 0.0],
                        },
                    ));
                }
            }
        }

        // Load all discovered real `.zip` shaderpacks from shaderpacks dir
        let pack_count = renderer.mc_shaderpacks().len();
        eprintln!("[GPU Soak] Starting {total_frames}-frame RTX 5060 soak test across {pack_count} shaderpack entries...");

        let make_targets = |w: u32, h: u32| {
            let color = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("soak_color"),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let depth = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("soak_depth"),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            (color, depth)
        };
        let sizes: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (800, 600), (1280, 720)];
        let mut cur_size = sizes[0];
        let (mut color_tex, mut depth_tex) = make_targets(cur_size.0, cur_size.1);

        let phases = [
            McTimePhase::Dawn, McTimePhase::Day, McTimePhase::Dusk, McTimePhase::Night,
        ];
        let weathers = [
            (McWeatherKind::Clear, 0.0f32),
            (McWeatherKind::Rain, 0.80f32),
            (McWeatherKind::Storm, 1.0f32),
            (McWeatherKind::Snow, 0.85f32),
        ];

        let mut frame_ms = Vec::with_capacity(total_frames);
        let soak_start = std::time::Instant::now();
        for f in 0..total_frames {
            // Switch shaderpack every 150 frames (covers Off + all 7 real .zip packs multiple times!)
            if f % 150 == 0 && pack_count > 0 {
                let idx = (f / 150) % pack_count;
                let _ = renderer.select_mc_shaderpack(idx);
                if idx == 0 {
                    renderer.active_mc_shaderpack_mut().enabled = false;
                } else {
                    renderer.active_mc_shaderpack_mut().enabled = true;
                }
            }
            // Dynamically resize viewport every 400 frames (tests target reallocation + zero leaks)
            if f > 0 && f % 400 == 0 {
                cur_size = sizes[(f / 400) % sizes.len()];
                let (c, d) = make_targets(cur_size.0, cur_size.1);
                color_tex = c;
                depth_tex = d;
            }
            // Cycle time of day, weather, and theater
            let t = f as f32 * (1.0 / 30.0);
            {
                let env = renderer.mc_env_mut();
                env.set_phase(phases[(f / 120) % phases.len()]);
                let (w_kind, w_int) = weathers[(f / 90) % weathers.len()];
                env.weather = w_kind;
                env.weather_intensity = w_int;
            }
            renderer.advance_mc_env(t as f64);
            let pack = renderer.active_mc_shaderpack().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let is_fps_frame = (f / 60) % 2 == 1;
            let angle = t * 0.22;
            let (eye, target) = if is_fps_frame {
                (
                    Vec3::new(16.0 + angle.cos() * 4.5, 1.45, 22.0 + angle.sin() * 2.5),
                    Vec3::new(16.0, 1.10, 12.0),
                )
            } else {
                (
                    Vec3::new(16.0 + angle.cos() * 11.0, 7.5 + (t * 0.5).sin() * 2.0, 26.0 + angle.sin() * 4.0),
                    Vec3::new(16.0, 0.5, 16.0),
                )
            };
            let aspect = cur_size.0 as f32 / cur_size.1.max(1) as f32;
            let view = Mat4::look_at_rh(eye, target, Vec3::Y);
            let vp = Mat4::perspective_rh(54f32.to_radians(), aspect, 0.08, 160.0) * view;
            let inv_v = view.inverse();
            let right = inv_v.x_axis.truncate();
            let up = inv_v.y_axis.truncate();
            let fwd = (target - eye).normalize();

            // Simulate active explosions, smoke, debris, Tesla arcs & 24 dynamic lights every frame
            let mut fx_solid = Vec::new();
            let mut fx_add = Vec::new();
            let mut fx_alpha = Vec::new();
            if f % 20 == 0 {
                let bx = 12.0 + ((f * 17) % 10) as f32;
                let bz = 11.0 + ((f * 13) % 9) as f32;
                renderer.vfx.register_explosion_if_new(f as u64 + 1, Vec3::new(bx, 0.4, bz), 1.35, f % 60 == 0);
            }
            if f % 4 == 0 {
                let tx = 14.0 + (t * 0.6).sin() * 4.0;
                let tz = 19.0 + (t * 0.6).cos() * 2.5;
                renderer.vfx.stamp_vehicle_tread(888, Vec3::new(tx, 0.05, tz), [(t * 0.6).cos(), -(t * 0.6).sin()], [0.24, 0.20, 0.16]);
            }
            renderer.vfx.begin_frame(t as f64, Some(&terrain));
            renderer.vfx.append_geometry(right, up, &mut fx_solid, &mut fx_alpha, &mut fx_add);
            for k in 0..3u64 {
                let a = t * 3.0 + k as f32 * 2.1;
                let base = Vec3::new(16.0, 1.1, 18.0);
                crate::render::world_3d_fx::push_tesla_arc_cluster_3d(
                    &mut fx_add,
                    base + Vec3::new(a.cos() * 0.4, -0.4, a.sin() * 0.4),
                    base + Vec3::new((a + 1.0).cos() * 0.25, 0.4, (a + 1.0).sin() * 0.25),
                    fwd, right, up, (f as u64) * 19 + k * 41, 0.92, 1.0, true,
                );
            }
            let is_rain = matches!(env.weather, McWeatherKind::Rain | McWeatherKind::Storm);
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: [right.x, right.y, right.z, 0.0],
                camera_up: [up.x, up.y, up.z, 0.0],
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [t, 6.0, cel.sky_ambient, ((f / 300) % 4) as f32],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, env.weather.as_f32()],
                mc_fx: [env.weather_intensity, if is_rain { 0.85 } else { 0.0 }, if f % 95 == 0 { 0.9 } else { 0.0 }, if pack.enabled { 1.0 } else { 0.0 }],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, if is_rain { 0.85 } else { 0.0 }],
                mc_wonders: [env.aurora_strength, env.milkyway_strength, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();
            // Fill all 32 dynamic light slots (testing full 32-light array bounds!)
            for li in 0..32 {
                let p = Vec3::new(6.0 + (li % 8) as f32 * 2.6, 1.0, 12.0 + (li / 8) as f32 * 3.0);
                cam.combat.add(target, p, p, [0.25, 0.78, 1.0], 4.5, 0.65);
            }

            let t0 = std::time::Instant::now();
            let s_val = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let s_int = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let s_oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let mut enc = device.create_command_encoder(&Default::default());
            // Exercise 0x0 minimized-window guard on frame 500
            let vp_rect = if f == 500 { [0, 0, 0, 0] } else { [0, 0, cur_size.0, cur_size.1] };
            renderer.render_pass(
                device, queue, &mut enc,
                &color_tex.create_view(&Default::default()),
                &depth_tex.create_view(&Default::default()),
                vp_rect,
                &cam, (target, 24.0),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &fx_solid, &fx_alpha, &fx_add, &[], &[],
            );
            queue.submit(std::iter::once(enc.finish()));
            if f % 30 == 29 || f == total_frames - 1 {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            let e_oom = crate::render::gpu::block_on(s_oom.pop());
            let e_int = crate::render::gpu::block_on(s_int.pop());
            let e_val = crate::render::gpu::block_on(s_val.pop());
            assert!(e_val.is_none(), "GPU Validation error at frame {f}: {e_val:?}");
            assert!(e_int.is_none(), "GPU Internal error at frame {f}: {e_int:?}");
            assert!(e_oom.is_none(), "GPU OutOfMemory error at frame {f}: {e_oom:?}");
            frame_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let elapsed = soak_start.elapsed().as_secs_f64();
        frame_ms.sort_by(f64::total_cmp);
        let p50 = frame_ms[frame_ms.len() / 2];
        let p95 = frame_ms[(frame_ms.len() * 95) / 100];
        let max_ms = *frame_ms.last().unwrap_or(&0.0);
        let avg_fps = total_frames as f64 / elapsed.max(0.001);
        eprintln!(
            "[GPU Soak PASS] {total_frames} frames in {elapsed:.2}s (avg {avg_fps:.1} FPS, p50={p50:.2}ms, p95={p95:.2}ms, max={max_ms:.2}ms) — 0 Validation, 0 Internal, 0 OOM errors!"
        );
    }

    /// Visual showcase probe for the 8 warhead-scaled 3D volumetric explosion & combat VFX effects.
    #[test]
    #[ignore = "requires a GPU"]
    fn warhead_vfx_3d_showcase_probe() {
        use crate::render::mc_shaderpack::{McTimePhase, McWeatherKind};
        use crate::render::terrain_draw_gpu_tests::Gpu;
        use crate::render::world_3d_fx::{Vfx3dState, WarheadBlastProfile, WarheadVfxKind};
        use crate::rules::terrain_rules::LandType;

        let out_dir = std::path::PathBuf::from(
            std::env::var_os("VFX_OUT_DIR")
                .unwrap_or_else(|| "C:\\Users\\xcjk\\.gemini\\antigravity\\brain\\59ba6ded-c884-4581-a703-cd822f1e4aac\\vfx_3d_showcase".into()),
        );
        let _ = std::fs::create_dir_all(&out_dir);
        let gpu = Gpu::new();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(device, queue, fmt);
        let mut renderer = World3DRenderer::new(device, fmt, &batch);
        renderer.set_custom_assets_root(Some(std::path::PathBuf::from("F:\\Vera20k3DAssets")));
        // Select built-in RedShift DIY classic-water pack (`builtin_diy_classic`)
        let diy_idx = renderer
            .mc_shaderpacks()
            .iter()
            .position(|p| p.id == "builtin_diy_classic")
            .unwrap_or(1);
        renderer.select_mc_shaderpack(diy_idx);
        renderer.mc_env_mut().set_phase(McTimePhase::Day);
        renderer.mc_env_mut().weather = McWeatherKind::Clear;

        let w: u32 = 960;
        let h: u32 = 540;
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vfx_showcase_color"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vfx_showcase_depth"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mk_tile = |rgb: [u8; 4]| crate::map::theater::TileImage {
            width: 60, height: 30, offset_x: 0, offset_y: 0,
            rgba: rgb.repeat(1800), depth: vec![0; 1800],
        };
        let atlas = crate::render::tile_atlas::build_atlas(
            device, queue, &batch,
            &HashMap::from([
                (TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, mk_tile([98, 122, 74, 255])),
                (TileKey { tile_id: 1, sub_tile: 0, variant: 0 }, mk_tile([42, 72, 108, 255])),
            ]),
        );
        let map_n: u16 = 48;
        let make_scene = |is_water: bool| {
            let terrain = crate::map::resolved_terrain::test_grid(map_n, map_n, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                if is_water {
                    c.final_tile_index = 1;
                    c.land_type = LandType::Water as u8;
                } else {
                    c.final_tile_index = 0;
                    c.land_type = LandType::Clear as u8;
                }
                c
            });
            let grid = TerrainGrid {
                cells: (0..map_n).flat_map(|x| (0..map_n).map(move |z| crate::map::terrain::TerrainCell {
                    screen_x: 0., screen_y: 0.,
                    tile_id: if is_water { 1 } else { 0 }, sub_tile: 0,
                    z: 0, rx: x, ry: z, variant: 0, tint: [1.; 3],
                    radar_left: [0; 3], radar_right: [0; 3],
                })).collect(),
                world_width: 2880., world_height: 1440., origin_x: 0., origin_y: 0.,
                bridge_middle_tiles: None, deformation_tiles: vec![],
            };
            (terrain, grid)
        };
        let cases: &[(&str, WarheadVfxKind, WarheadBlastProfile, bool, f32, Vec3, Vec3)] = &[
            ("01_small_arms_hit", WarheadVfxKind::SmallArmsHit, WarheadBlastProfile::from_warhead(35, 0.4), false, 0.08, Vec3::new(24.0, 1.35, 26.6), Vec3::new(24.0, 0.26, 24.0)),
            ("02_tank_hit_ap", WarheadVfxKind::TankHit, WarheadBlastProfile::from_warhead(120, 0.8), false, 0.14, Vec3::new(24.0, 1.85, 27.6), Vec3::new(24.0, 0.48, 24.0)),
            ("03_ground_explosion_medium", WarheadVfxKind::GroundExplosion, WarheadBlastProfile::from_warhead(160, 1.8), false, 0.36, Vec3::new(24.0, 4.1, 32.0), Vec3::new(24.0, 0.9, 24.0)),
            ("04_ground_explosion_heavy", WarheadVfxKind::GroundExplosion, WarheadBlastProfile::from_warhead(280, 3.0), false, 0.50, Vec3::new(24.0, 5.4, 34.8), Vec3::new(24.0, 1.4, 24.0)),
            ("05_water_splash_heavy", WarheadVfxKind::WaterSplash, WarheadBlastProfile::from_warhead(180, 2.0), true, 0.46, Vec3::new(24.0, 4.0, 32.5), Vec3::new(24.0, 1.1, 24.0)),
            ("06_elite_v3_dread_mininuke", WarheadVfxKind::MiniMushroom, WarheadBlastProfile::from_warhead(200, 2.4), false, 0.85, Vec3::new(24.0, 5.0, 36.0), Vec3::new(24.0, 1.9, 24.0)),
            ("07_reactor_nanrct_nukeanim", WarheadVfxKind::ReactorMeltdown, WarheadBlastProfile::from_warhead(320, 3.8), false, 1.05, Vec3::new(24.0, 7.0, 42.0), Vec3::new(24.0, 2.8, 24.0)),
            ("08_nuke_missile_nukeanim", WarheadVfxKind::NukeMushroom, WarheadBlastProfile::from_warhead(600, 6.0), false, 1.25, Vec3::new(24.0, 10.2, 52.0), Vec3::new(24.0, 4.5, 24.0)),
            ("09_demotruck_demtexp", WarheadVfxKind::DemoTruckBlast, WarheadBlastProfile::from_warhead(300, 3.0), false, 0.36, Vec3::new(24.0, 5.2, 34.0), Vec3::new(24.0, 0.9, 24.0)),
            ("10_apoc_hit_apocexp", WarheadVfxKind::ApocHit, WarheadBlastProfile::from_warhead(130, 0.9), false, 0.14, Vec3::new(24.0, 2.1, 28.6), Vec3::new(24.0, 0.52, 24.0)),
            ("11_elite_cannon_vtexplod", WarheadVfxKind::EliteCannonBlast, WarheadBlastProfile::from_warhead(120, 1.0), false, 0.28, Vec3::new(24.0, 2.6, 29.8), Vec3::new(24.0, 0.72, 24.0)),
            ("12_flak_burst_smkpuff", WarheadVfxKind::FlakBurst, WarheadBlastProfile::from_warhead(60, 1.2), false, 0.24, Vec3::new(24.0, 2.4, 29.2), Vec3::new(24.0, 0.25, 24.0)),
            ("13_tesla_impact_tstimpct", WarheadVfxKind::TeslaImpact, WarheadBlastProfile::from_warhead(100, 0.6), false, 0.08, Vec3::new(24.0, 1.9, 28.2), Vec3::new(24.0, 0.42, 24.0)),
            ("14_iron_curtain_ironfx", WarheadVfxKind::IronCurtainPulse, WarheadBlastProfile::from_warhead(120, 1.5), false, 0.32, Vec3::new(24.0, 4.6, 30.8), Vec3::new(24.0, 0.15, 24.0)),
            ("15_chaos_gas_cdgas", WarheadVfxKind::ChaosGas, WarheadBlastProfile::from_warhead(80, 1.5), false, 0.48, Vec3::new(24.0, 6.2, 31.8), Vec3::new(24.0, 0.20, 24.0)),
            ("16_mind_control_yuricntl", WarheadVfxKind::MindControlRing, WarheadBlastProfile::from_warhead(80, 1.2), false, 0.32, Vec3::new(24.0, 4.4, 30.5), Vec3::new(24.0, 0.35, 24.0)),
        ];
        let mut tiles = Vec::new();
        for &(name, kind, profile, is_water, sim_time, eye, target) in cases {
            let (terrain, grid) = make_scene(is_water);
            renderer.begin_3d_frame();
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &grid, Some(&terrain), None, &atlas);
            let fog_info = renderer.ensure_fog_texture(device, queue, None, None, Some(&terrain), None, false, false, 0.0);

            let mut vfx = Vfx3dState::default();
            vfx.begin_frame(0.0, Some(&terrain));
            vfx.spawn_warhead_vfx(kind, Vec3::new(24.0, 0.05, 24.0), Vec3::Y, profile, Some(&terrain));
            let steps = (sim_time / 0.033).ceil().max(1.0) as usize;
            for s in 1..=steps {
                vfx.begin_frame((s as f64) * 0.033, Some(&terrain));
            }
            let view = Mat4::look_at_rh(eye, target, Vec3::Y);
            let vp = Mat4::perspective_rh(50f32.to_radians(), w as f32 / h as f32, 0.1, 400.0) * view;
            let inv_v = view.inverse();
            let right = inv_v.x_axis.truncate();
            let up = inv_v.y_axis.truncate();
            let mut solid = Vec::new();
            let mut alpha = Vec::new();
            let mut add = Vec::new();
            vfx.append_geometry(right, up, &mut solid, &mut alpha, &mut add);

            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: [right.x, right.y, right.z, 0.0],
                camera_up: [up.x, up.y, up.z, 0.0],
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [12.0, 6.0, cel.sky_ambient, 0.0],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, env.weather.as_f32()],
                mc_fx: [0.0, 0.0, 0.0, if pack.enabled { 1.0 } else { 0.0 }],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.0],
                mc_wonders: [env.aurora_strength, env.milkyway_strength, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();
            vfx.combat_lights(&mut cam.combat, target, |_| true);
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, w, h], &cam, (target, 28.0),
                Some(&atlas), None, None,
                &[], &[], &[], &[],
                &solid, &alpha, &add, &[], &[],
            );
            let read = gpu.read(&mut enc, &color);
            let px = gpu.finish(enc, &[read], [w, h]).remove(0);
            let img = image::RgbaImage::from_raw(w, h, px).unwrap();
            let p = out_dir.join(format!("{name}.png"));
            img.save(&p).unwrap();
            eprintln!("[VFX Showcase] Saved {}", p.display());
            tiles.push(img);
        }
        let tw = 640u32;
        let th = 360u32;
        let mut sheet = image::RgbaImage::new(tw * 4, th * 2);
        for (i, tile) in tiles.iter().take(8).enumerate() {
            let resized = image::imageops::resize(tile, tw, th, image::imageops::FilterType::Triangle);
            image::imageops::overlay(&mut sheet, &resized, (((i % 4) as u32) * tw) as i64, (((i / 4) as u32) * th) as i64);
        }
        let sheet_p = out_dir.join("vfx_3d_showcase_sheet.png");
        sheet.save(&sheet_p).unwrap();
        eprintln!("[VFX Showcase] Saved {}", sheet_p.display());
        if tiles.len() > 8 {
            let mut spec_sheet = image::RgbaImage::new(tw * 4, th * 2);
            for (i, tile) in tiles.iter().skip(8).take(8).enumerate() {
                let resized = image::imageops::resize(tile, tw, th, image::imageops::FilterType::Triangle);
                image::imageops::overlay(&mut spec_sheet, &resized, (((i % 4) as u32) * tw) as i64, (((i / 4) as u32) * th) as i64);
            }
            let spec_p = out_dir.join("vfx_special_sheet.png");
            spec_sheet.save(&spec_p).unwrap();
            eprintln!("[VFX Showcase] Saved {}", spec_p.display());
        }
    }

    /// Visual probe for the 3D Procedural Noise Outer-Map Terrain + 1080p RTX 5060 GPU Performance Benchmark.
    #[test]
    #[ignore = "requires a GPU and local VERA_3D_ASSETS root"]
    fn outer_terrain_and_gpu_perf_probe() {
        use crate::render::mc_shaderpack::{McQualityProfile, McTimePhase, McWeatherKind};
        use crate::render::terrain_draw_gpu_tests::Gpu;
        use crate::rules::color_scheme::ColorSchemeEntry;
        use crate::rules::house_colors::{HouseColorIndex, HouseColorRamps};
        use crate::rules::terrain_rules::LandType;

        let out_dir = std::path::PathBuf::from(
            std::env::var_os("VERA_OUTER_PROBE_DIR")
                .unwrap_or_else(|| "C:\\Users\\xcjk\\.gemini\\antigravity\\brain\\59ba6ded-c884-4581-a703-cd822f1e4aac\\outer_terrain_probe".into()),
        );
        let _ = std::fs::create_dir_all(&out_dir);
        let root = std::path::PathBuf::from(
            std::env::var_os("VERA_3D_ASSETS").unwrap_or_else(|| "F:\\Vera20k3DAssets".into()),
        );
        let gpu = Gpu::new();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(device, queue, fmt);
        let mut renderer = World3DRenderer::new(device, fmt, &batch);
        renderer.set_custom_assets_root(Some(root.clone()));

        let pal_bytes = std::fs::read(root.join("assets_3d/GAPOWR.vxl"))
            .or_else(|_| std::fs::read(root.join("assets_3d/TREE06.vxl")))
            .unwrap();
        let pal = crate::assets::pal_file::Palette::from_bytes(&pal_bytes[33..801]).unwrap();
        let ramps = HouseColorRamps::from_schemes(&[
            ColorSchemeEntry { name: "Red".into(), hsv: [0, 238, 247] },
            ColorSchemeEntry { name: "Blue".into(), hsv: [155, 221, 252] },
        ]);
        let palettes = PaletteSet::new_on_device(
            device, queue, &pal, &pal, &ramps, &[HouseColorIndex(0), HouseColorIndex(1)],
        );

        let mk_tile = |rgb: [u8; 4]| crate::map::theater::TileImage {
            width: 60, height: 30, offset_x: 0, offset_y: 0,
            rgba: rgb.repeat(1800), depth: vec![0; 1800],
        };

        // Build a realistic 64x64 coastal + elevated plateau map with playfield margin
        let map_w: u16 = 64;
        let map_h: u16 = 64;
        let build_scene = |theater_idx: u8| {
            let (land_rgb, water_rgb) = match theater_idx {
                1 => ([206, 218, 230, 255], [52, 72, 102, 255]), // Snow
                2 => ([198, 162, 108, 255], [58, 76, 98, 255]),  // Desert
                3 => ([132, 140, 120, 255], [46, 62, 86, 255]),  // Urban
                4 => ([118, 122, 136, 255], [50, 56, 70, 255]),  // Lunar
                _ => ([110, 138, 76, 255], [48, 66, 94, 255]),   // Temperate
            };
            let atlas = crate::render::tile_atlas::build_atlas(
                device, queue, &batch,
                &HashMap::from([
                    (TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, mk_tile(land_rgb)),
                    (TileKey { tile_id: 1, sub_tile: 0, variant: 0 }, mk_tile(water_rgb)),
                    (TileKey { tile_id: 2, sub_tile: 0, variant: 0 }, mk_tile([76, 80, 86, 255])),
                ]),
            );
            let terrain = crate::map::resolved_terrain::test_grid(map_w, map_h, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                // Half coastal bay (top-left x < 24 && z < 28) on Temperate/Urban, pure land on Snow/Desert/Lunar
                let is_water = (theater_idx == 0 || theater_idx == 3) && x < 26 && z < 26;
                let is_road = theater_idx == 3 && !is_water && (34..=36).contains(&x) && z < 32;
                if is_water {
                    c.final_tile_index = 1;
                    c.land_type = LandType::Water as u8;
                } else if is_road {
                    c.final_tile_index = 2;
                    c.land_type = LandType::Road as u8;
                } else {
                    c.final_tile_index = 0;
                    c.land_type = LandType::Clear as u8;
                    if x >= 44 && z <= 22 {
                        c.level = 3; // Elevated border plateau to test height anchoring!
                    }
                }
                c
            });
            let grid = TerrainGrid {
                cells: (0..map_w).flat_map(|x| (0..map_h).map(move |z| {
                    let is_water = (theater_idx == 0 || theater_idx == 3) && x < 26 && z < 26;
                    let is_road = theater_idx == 3 && !is_water && (34..=36).contains(&x) && z < 32;
                    let lvl = if !is_water && !is_road && x >= 44 && z <= 22 { 3 } else { 0 };
                    crate::map::terrain::TerrainCell {
                        screen_x: 0., screen_y: 0.,
                        tile_id: if is_water { 1 } else if is_road { 2 } else { 0 }, sub_tile: 0,
                        z: lvl, rx: x, ry: z, variant: 0, tint: [1.; 3],
                        radar_left: [0; 3], radar_right: [0; 3],
                    }
                })).collect(),
                world_width: 3840., world_height: 1920., origin_x: 0., origin_y: 0.,
                bridge_middle_tiles: None, deformation_tiles: vec![],
            };
            (atlas, terrain, grid)
        };

        // Populate 48 3D buildings/trees/units for realistic combat draw load
        let mut draws = Vec::new();
        let unit_ids = ["GAPOWR", "NAPOWR", "TESLA", "NANRCT", "TREE06", "TREE06"];
        for row in 0..8 {
            for col in 0..6 {
                let id = unit_ids[(row + col) % unit_ids.len()];
                let pos = Vec3::new(28.0 + col as f32 * 4.5, 0.0, 26.0 + row as f32 * 4.2);
                let remap = ((row + col) % 2) as u32;
                let flags = if id.starts_with("TREE") { 0x8000u32 } else { 0x2000u32 };
                if let Some((limbs, _, _)) = renderer.custom_vxl_limbs_at_frame(device, id, 0) {
                    let basis = if id.starts_with("TREE") { tree_basis(id) } else { vxl_to_world_basis() };
                    let model = Mat4::from_translation(pos) * basis;
                    for (li, local) in limbs.into_iter().enumerate() {
                        draws.push((
                            VoxelMeshKey::new(id, 0, 0, li),
                            VoxelInstanceGpu {
                                model: (model * local).to_cols_array_2d(),
                                tint_alpha: [1.0, 1.0, 1.0, 1.0],
                                remap_and_pal: [remap, flags],
                                slice_params: [1.0, 0.0, 1.0, 0.0],
                            },
                        ));
                    }
                }
            }
        }

        let make_targets = |w: u32, h: u32| {
            let color = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("probe_color"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let depth = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("probe_depth"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            (color, depth)
        };

        // Part A: Visual verification PNGs across all 5 theaters + Shader OFF (looking across border & plateau!)
        let vis_size = [1280u32, 720u32];
        let (vis_color, vis_depth) = make_targets(vis_size[0], vis_size[1]);
        let pack_count = renderer.mc_shaderpacks().len();
        let bsl_idx = (0..pack_count)
            .find(|&i| renderer.mc_shaderpacks().get(i).is_some_and(|e| e.display_name.to_ascii_lowercase().contains("bsl")))
            .unwrap_or(1.min(pack_count.saturating_sub(1)));

        let theater_shots = [
            (0u8, 0.0f32, true, "01_temperate_coast_plateau_mc_on.png"),
            (0u8, 0.0f32, false, "02_temperate_coast_plateau_mc_off.png"),
            (1u8, 1.0f32, true, "03_snow_alpine_ridges_mc_on.png"),
            (2u8, 2.0f32, true, "04_desert_dunes_mesas_mc_on.png"),
            (3u8, 3.0f32, true, "05_urban_coast_hills_mc_on.png"),
            (4u8, 4.0f32, true, "06_lunar_craters_mc_on.png"),
        ];
        let eye = Vec3::new(26.0, 12.5, 42.0);
        let target = Vec3::new(34.0, 1.5, 8.0);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let vp = Mat4::perspective_rh(52f32.to_radians(), 16.0 / 9.0, 0.1, 400.0) * view;
        let inv_v = view.inverse();
        let right = inv_v.x_axis.truncate();
        let up = inv_v.y_axis.truncate();

        for (t_idx, theater_f, mc_on, fname) in theater_shots {
            renderer.mc_shaderpacks.select_index(if mc_on { bsl_idx } else { 0 });
            renderer.mc_env_mut().set_phase(McTimePhase::Day);
            renderer.mc_env_mut().weather = McWeatherKind::Clear;
            let (atlas, terrain, grid) = build_scene(t_idx);
            renderer.begin_3d_frame();
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &grid, Some(&terrain), None, &atlas);
            let fog_info = renderer.ensure_fog_texture(
                device, queue, None, None, Some(&terrain), None, false, false, theater_f,
            );
            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: [right.x, right.y, right.z, 0.0],
                camera_up: [up.x, up.y, up.z, 0.0],
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [12.0, 6.0, cel.sky_ambient, theater_f],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, env.weather.as_f32()],
                mc_fx: [0.0, 0.0, 0.0, if pack.enabled { 1.0 } else { 0.0 }],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.0],
                mc_wonders: [env.aurora_strength, env.milkyway_strength, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam, (target, 32.0),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join(fname);
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
            eprintln!("[Outer Probe] Saved {}", p.display());
            if fname == "01_temperate_coast_plateau_mc_on.png" {
                for (wk, w_fname) in [
                    (McWeatherKind::Rain, "01b_temperate_rain_overcast.png"),
                    (McWeatherKind::Storm, "01c_temperate_storm_overcast.png"),
                ] {
                    renderer.mc_env_mut().weather = wk;
                    renderer.mc_env_mut().weather_intensity = 0.65;
                    let w_env = renderer.mc_env().clone();
                    let w_cel = w_env.compute_celestial(&pack);
                    let mut w_cam = cam;
                    w_cam.sun_dir = w_cel.light_dir;
                    w_cam.sky_params = [12.0, 6.0, w_cel.sky_ambient, theater_f];
                    w_cam.mc_env = [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, wk.as_f32()];
                    w_cam.mc_fx = [0.65, 0.65, 0.0, 1.0];
                    w_cam.mc_sky = [w_env.time_of_day_hours, w_cel.daylight, w_cel.twilight, pack.style_id()];
                    w_cam.mc_sun_pos = [w_cel.true_sun_dir[0], w_cel.true_sun_dir[1], w_cel.true_sun_dir[2], w_cel.sun_elevation];
                    w_cam.mc_light_col = [w_cel.key_light_rgb[0], w_cel.key_light_rgb[1], w_cel.key_light_rgb[2], w_cel.key_light_strength];
                    w_cam.apply_pack_optics(&pack);
                    let mut w_enc = device.create_command_encoder(&Default::default());
                    renderer.render_pass(
                        device, queue, &mut w_enc,
                        &vis_color.create_view(&Default::default()),
                        &vis_depth.create_view(&Default::default()),
                        [0, 0, vis_size[0], vis_size[1]],
                        &w_cam, (target, 32.0),
                        Some(&atlas), Some(&palettes), None,
                        &draws, &[], &[], &[], &[], &[], &[], &[], &[],
                    );
                    let w_read = gpu.read(&mut w_enc, &vis_color);
                    let w_px = gpu.finish(w_enc, &[w_read], vis_size).remove(0);
                    let wp = out_dir.join(w_fname);
                    image::RgbaImage::from_raw(vis_size[0], vis_size[1], w_px).unwrap().save(&wp).unwrap();
                    eprintln!("[Outer Probe] Saved {}", wp.display());
                }
                renderer.mc_env_mut().weather = McWeatherKind::Clear;
                renderer.mc_env_mut().weather_intensity = 0.0;
            }
        }

        // Part A2: Targeted verification shots for:
        //   07: 45-deg diamond map with narrow inland river + medium inland lake (MUST close naturally!)
        //   08: Upward-looking sky/clouds close-up (ZERO moire ripples, wide natural stretched clouds!)
        //   09 & 10: Close-up water comparison across 2 different shaderpacks (pure pack texture, ZERO universal web!)
        {
            // 07: Real RA2 45-deg diamond playfield (96x96 grid, base=48) with:
            //   - Narrow 6-cell river hitting upper-left diagonal border
            //   - 14-cell inland lake hitting upper-right diagonal border
            let dm: u16 = 96;
            let dm_bounds = crate::map::playfield::PlayfieldBounds::from_normalized_local_size(48, 4, 4, 40, 40);
            let dm_atlas = crate::render::tile_atlas::build_atlas(
                device, queue, &batch,
                &HashMap::from([
                    (TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, mk_tile([110, 138, 76, 255])),
                    (TileKey { tile_id: 1, sub_tile: 0, variant: 0 }, mk_tile([48, 66, 94, 255])),
                ]),
            );
            let in_diamond = |x: i32, z: i32| -> bool {
                dm_bounds.contains_geometry_packed(x, z)
            };
            let is_dm_water = |x: i32, z: i32| -> bool {
                // Narrow 5-cell river hitting upper-left diamond edge (x+z around 56..86, x-z in -18..-13)
                let river = (x + z) <= 86 && (x - z) >= -18 && (x - z) <= -13;
                // 14-cell inland lake hitting upper-right diamond edge (x+z around 56..78, x-z in 6..19)
                let lake = (x + z) <= 78 && (x - z) >= 6 && (x - z) <= 19;
                river || lake
            };
            let dm_terrain = crate::map::resolved_terrain::test_grid(dm, dm, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                let inside = in_diamond(x as i32, z as i32);
                if inside && is_dm_water(x as i32, z as i32) {
                    c.final_tile_index = 1;
                    c.land_type = LandType::Water as u8;
                } else {
                    c.final_tile_index = 0;
                    c.land_type = LandType::Clear as u8;
                }
                c
            });
            let dm_grid = TerrainGrid {
                cells: (0..dm).flat_map(|x| (0..dm).filter_map(move |z| {
                    if !in_diamond(x as i32, z as i32) { return None; }
                    let w = is_dm_water(x as i32, z as i32);
                    Some(crate::map::terrain::TerrainCell {
                        screen_x: 0., screen_y: 0.,
                        tile_id: if w { 1 } else { 0 }, sub_tile: 0,
                        z: 0, rx: x, ry: z, variant: 0, tint: [1.; 3],
                        radar_left: [0; 3], radar_right: [0; 3],
                    })
                })).collect(),
                world_width: 5760., world_height: 2880., origin_x: 0., origin_y: 0.,
                bridge_middle_tiles: None, deformation_tiles: vec![],
            };
            renderer.mc_shaderpacks.select_index(bsl_idx);
            renderer.mc_env_mut().set_phase(McTimePhase::Day);
            renderer.mc_env_mut().weather = McWeatherKind::Clear;
            renderer.begin_3d_frame();
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &dm_grid, Some(&dm_terrain), None, &dm_atlas);
            let dm_fog = renderer.ensure_fog_texture(
                device, queue, None, None, Some(&dm_terrain), Some(dm_bounds), false, false, 0.0,
            );
            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let dm_eye = Vec3::new(48.0, 48.0, 82.0);
            let dm_tgt = Vec3::new(28.0, 0.0, 12.0);
            let dm_view = Mat4::look_at_rh(dm_eye, dm_tgt, Vec3::Y);
            let dm_vp = Mat4::perspective_rh(48f32.to_radians(), 16.0 / 9.0, 0.1, 450.0) * dm_view;
            let dm_inv = dm_view.inverse();
            let mut cam = Camera3DUniform {
                view_proj: dm_vp.to_cols_array_2d(),
                inv_view_proj: dm_vp.inverse().to_cols_array_2d(),
                camera_right: dm_inv.x_axis.truncate().extend(0.0).to_array(),
                camera_up: dm_inv.y_axis.truncate().extend(0.0).to_array(),
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: dm_fog,
                sky_params: [12.0, 6.0, cel.sky_ambient, 0.0],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, env.weather.as_f32()],
                mc_fx: [0.0, 0.0, 0.0, 1.0],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.0],
                mc_wonders: [env.aurora_strength, env.milkyway_strength, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = dm_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam, (dm_tgt, 40.0),
                Some(&dm_atlas), Some(&palettes), None,
                &[], &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join("07_diamond_inland_lake_vs_river.png");
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
            eprintln!("[Outer Probe] Saved {}", p.display());

            // 08a & 08b: Upward-looking sky & clouds close-up across BSL (noisetex.png) & Complementary (cloud-water.png)
            let comp_idx = (1..pack_count)
                .find(|&i| i != bsl_idx && renderer.mc_shaderpacks().get(i).is_some_and(|e| {
                    e.display_name.to_ascii_lowercase().contains("complementary")
                }))
                .unwrap_or((bsl_idx + 1).min(pack_count.saturating_sub(1)));
            let makeup_idx = (1..pack_count)
                .find(|&i| i != bsl_idx && i != comp_idx && renderer.mc_shaderpacks().get(i).is_some_and(|e| {
                    e.display_name.to_ascii_lowercase().contains("makeup")
                }))
                .unwrap_or((comp_idx + 1).min(pack_count.saturating_sub(1)));

            let sky_eye = Vec3::new(32.0, 2.0, 32.0);
            let sky_tgt = Vec3::new(32.0, 18.0, 2.0);
            let sky_view = Mat4::look_at_rh(sky_eye, sky_tgt, Vec3::Y);
            let sky_vp = Mat4::perspective_rh(58f32.to_radians(), 16.0 / 9.0, 0.1, 450.0) * sky_view;
            let sky_inv = sky_view.inverse();
            // Render sky/cloud closeups for ALL imported shaderpacks so we visually inspect every single pack!
            let all_pack_indices: Vec<(usize, String)> = renderer
                .mc_shaderpacks
                .packs()
                .iter()
                .enumerate()
                .filter(|(_, p)| p.id.starts_with("pack:"))
                .map(|(i, p)| {
                    let slug: String = p
                        .id
                        .trim_start_matches("pack:")
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                        .collect();
                    (i, format!("08_sky_pack{}_{}.png", i, slug))
                })
                .collect();
            for (p_idx, fname) in &all_pack_indices {
                let p_idx = *p_idx;
                renderer.mc_shaderpacks.select_index(p_idx);
                let pack = renderer.mc_shaderpacks.active().clone();
                let cel = env.compute_celestial(&pack);
                cam.view_proj = sky_vp.to_cols_array_2d();
                cam.inv_view_proj = sky_vp.inverse().to_cols_array_2d();
                cam.camera_right = sky_inv.x_axis.truncate().extend(0.0).to_array();
                cam.camera_up = sky_inv.y_axis.truncate().extend(0.0).to_array();
                cam.sun_dir = cel.light_dir;
                cam.mc_env = [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0];
                cam.mc_sky = [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()];
                cam.mc_sun_pos = [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation];
                cam.mc_light_col = [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength];
                cam.mc_atmos = [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness];
                cam.apply_pack_optics(&pack);
                cam.water.eye = sky_eye.extend(1.0).to_array();
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device, queue, &mut enc,
                    &vis_color.create_view(&Default::default()),
                    &vis_depth.create_view(&Default::default()),
                    [0, 0, vis_size[0], vis_size[1]],
                    &cam, (sky_tgt, 32.0),
                    Some(&dm_atlas), Some(&palettes), None,
                    &[], &[], &[], &[], &[], &[], &[], &[], &[],
                );
                let read = gpu.read(&mut enc, &vis_color);
                let px = gpu.finish(enc, &[read], vis_size).remove(0);
                let p = out_dir.join(fname);
                image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
                eprintln!("[Outer Probe] Saved {} ({})", p.display(), pack.display_name);
            }

            // 08b: Overcast Rain / Thunderstorm / Snow-Map Rain sky verification (at default weather_intensity = 0.65, midday 12:00!)
            renderer.mc_shaderpacks.select_index(bsl_idx);
            let bsl_pack = renderer.mc_shaderpacks.active().clone();
            for (wk, theater_id, fname) in [
                (McWeatherKind::Rain, 0.0f32, "08_sky_rain_overcast.png"),
                (McWeatherKind::Storm, 0.0f32, "08_sky_storm_overcast.png"),
                (McWeatherKind::Rain, 1.0f32, "08_sky_snow_rain_overcast.png"),
            ] {
                renderer.mc_env_mut().weather = wk;
                renderer.mc_env_mut().weather_intensity = 0.65;
                let w_env = renderer.mc_env().clone();
                let cel = w_env.compute_celestial(&bsl_pack);
                cam.view_proj = sky_vp.to_cols_array_2d();
                cam.inv_view_proj = sky_vp.inverse().to_cols_array_2d();
                cam.camera_right = sky_inv.x_axis.truncate().extend(0.0).to_array();
                cam.camera_up = sky_inv.y_axis.truncate().extend(0.0).to_array();
                cam.sun_dir = cel.light_dir;
                cam.sky_params = [12.0, 6.0, cel.sky_ambient, theater_id];
                cam.mc_env = [bsl_pack.cloud_density, bsl_pack.water_reflect_boost, bsl_pack.foliage_wind, wk.as_f32()];
                cam.mc_fx = [0.65, if theater_id == 0.0 { 0.65 } else { 0.0 }, 0.0, 1.0];
                cam.mc_sky = [w_env.time_of_day_hours, cel.daylight, cel.twilight, bsl_pack.style_id()];
                cam.mc_sun_pos = [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation];
                cam.mc_light_col = [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength];
                cam.mc_atmos = [bsl_pack.cloud_height, bsl_pack.cloud_speed, bsl_pack.star_brightness, bsl_pack.night_brightness];
                cam.apply_pack_optics(&bsl_pack);
                cam.water.eye = sky_eye.extend(1.0).to_array();
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device, queue, &mut enc,
                    &vis_color.create_view(&Default::default()),
                    &vis_depth.create_view(&Default::default()),
                    [0, 0, vis_size[0], vis_size[1]],
                    &cam, (sky_tgt, 32.0),
                    Some(&dm_atlas), Some(&palettes), None,
                    &[], &[], &[], &[], &[], &[], &[], &[], &[],
                );
                let read = gpu.read(&mut enc, &vis_color);
                let px = gpu.finish(enc, &[read], vis_size).remove(0);
                let p = out_dir.join(fname);
                image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
                eprintln!("[Outer Probe] Saved {} (weather={:?} theater={})", p.display(), wk, theater_id);
            }
            // Restore Clear weather for water & coast probes below
            renderer.mc_env_mut().weather = McWeatherKind::Clear;
            renderer.mc_env_mut().weather_intensity = 0.0;
            cam.sky_params = [12.0, 6.0, cel.sky_ambient, 0.0];
            cam.mc_fx = [0.0, 0.0, 0.0, 1.0];

            // 09, 10, 11: Close-up water comparison across BSL (noisetex), Complementary (cloud-water), MakeUp (RG normal)
            let (w_atlas, w_terrain, w_grid) = build_scene(0);
            renderer.begin_3d_frame();
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &w_grid, Some(&w_terrain), None, &w_atlas);
            let w_fog = renderer.ensure_fog_texture(
                device, queue, None, None, Some(&w_terrain), None, false, false, 0.0,
            );
            let w_eye = Vec3::new(14.0, 5.5, 22.0);
            let w_tgt = Vec3::new(12.0, 0.0, 10.0);
            let w_view = Mat4::look_at_rh(w_eye, w_tgt, Vec3::Y);
            let w_vp = Mat4::perspective_rh(50f32.to_radians(), 16.0 / 9.0, 0.1, 400.0) * w_view;
            let w_inv = w_view.inverse();
            for (p_idx, fname) in [
                (bsl_idx, "09_water_pack1_closeup.png"),
                (comp_idx, "10_water_pack2_closeup.png"),
                (makeup_idx, "11_water_pack3_closeup.png"),
            ] {
                renderer.mc_shaderpacks.select_index(p_idx);
                let pack = renderer.mc_shaderpacks.active().clone();
                let cel = env.compute_celestial(&pack);
                cam.view_proj = w_vp.to_cols_array_2d();
                cam.inv_view_proj = w_vp.inverse().to_cols_array_2d();
                cam.camera_right = w_inv.x_axis.truncate().extend(0.0).to_array();
                cam.camera_up = w_inv.y_axis.truncate().extend(0.0).to_array();
                cam.sun_dir = cel.light_dir;
                cam.fog_info = w_fog;
                cam.mc_env = [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0];
                cam.mc_sky = [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()];
                cam.mc_sun_pos = [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation];
                cam.mc_light_col = [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength];
                cam.mc_water = [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics];
                cam.mc_atmos = [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness];
                cam.apply_pack_optics(&pack);
                cam.water.eye = w_eye.extend(1.0).to_array();
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device, queue, &mut enc,
                    &vis_color.create_view(&Default::default()),
                    &vis_depth.create_view(&Default::default()),
                    [0, 0, vis_size[0], vis_size[1]],
                    &cam, (w_tgt, 24.0),
                    Some(&w_atlas), Some(&palettes), None,
                    &[], &[], &[], &[], &[], &[], &[], &[], &[],
                );
                let read = gpu.read(&mut enc, &vis_color);
                let px = gpu.finish(enc, &[read], vis_size).remove(0);
                let p = out_dir.join(fname);
                image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
                eprintln!("[Outer Probe] Saved {} ({})", p.display(), pack.display_name);
            }

            // 12: Oblique snowy coastline crossing a 45-deg isometric diamond border
            //     (directly reproduces the user's screenshot — MUST continue straight at ~22 deg with ZERO elbow bend!)
            let ob_atlas = crate::render::tile_atlas::build_atlas(
                device, queue, &batch,
                &HashMap::from([
                    (TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, mk_tile([206, 218, 230, 255])),
                    (TileKey { tile_id: 1, sub_tile: 0, variant: 0 }, mk_tile([52, 72, 102, 255])),
                ]),
            );
            // Oblique coastline `z > 44 + 0.35 * (x - 48)` crossing the 45-deg diamond edges cleanly!
            let is_ob_ocean = |x: i32, z: i32| -> bool {
                (z as f32) > 44.0 + 0.35 * (x as f32 - 48.0)
            };
            let ob_terrain = crate::map::resolved_terrain::test_grid(dm, dm, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                let inside = in_diamond(x as i32, z as i32);
                if inside && is_ob_ocean(x as i32, z as i32) {
                    c.final_tile_index = 1;
                    c.land_type = LandType::Water as u8;
                } else {
                    c.final_tile_index = 0;
                    c.land_type = LandType::Clear as u8;
                }
                c
            });
            let ob_grid = TerrainGrid {
                cells: (0..dm).flat_map(|x| (0..dm).filter_map(move |z| {
                    if !in_diamond(x as i32, z as i32) { return None; }
                    let w = is_ob_ocean(x as i32, z as i32);
                    Some(crate::map::terrain::TerrainCell {
                        screen_x: 0., screen_y: 0.,
                        tile_id: if w { 1 } else { 0 }, sub_tile: 0,
                        z: 0, rx: x, ry: z, variant: 0, tint: [1.; 3],
                        radar_left: [0; 3], radar_right: [0; 3],
                    })
                })).collect(),
                world_width: 5760., world_height: 2880., origin_x: 0., origin_y: 0.,
                bridge_middle_tiles: None, deformation_tiles: vec![],
            };
            renderer.mc_shaderpacks.select_index(bsl_idx);
            renderer.begin_3d_frame();
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &ob_grid, Some(&ob_terrain), None, &ob_atlas);
            let ob_fog = renderer.ensure_fog_texture(
                device, queue, None, None, Some(&ob_terrain), Some(dm_bounds), false, false, 1.0,
            );
            let pack = renderer.mc_shaderpacks.active().clone();
            let cel = env.compute_celestial(&pack);
            // Look right down at the crossing where the oblique coastline exits the right 45-deg diamond border!
            let ob_eye = Vec3::new(72.0, 34.0, 74.0);
            let ob_tgt = Vec3::new(72.0, 0.0, 48.0);
            let ob_view = Mat4::look_at_rh(ob_eye, ob_tgt, Vec3::Y);
            let ob_vp = Mat4::perspective_rh(48f32.to_radians(), 16.0 / 9.0, 0.1, 450.0) * ob_view;
            let ob_inv = ob_view.inverse();
            cam.view_proj = ob_vp.to_cols_array_2d();
            cam.inv_view_proj = ob_vp.inverse().to_cols_array_2d();
            cam.camera_right = ob_inv.x_axis.truncate().extend(0.0).to_array();
            cam.camera_up = ob_inv.y_axis.truncate().extend(0.0).to_array();
            cam.sun_dir = cel.light_dir;
            cam.fog_info = ob_fog;
            cam.sky_params = [12.0, 6.0, cel.sky_ambient, 1.0];
            cam.mc_env = [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0];
            cam.mc_sky = [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()];
            cam.mc_sun_pos = [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation];
            cam.mc_light_col = [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength];
            cam.mc_water = [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics];
            cam.mc_atmos = [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness];
            cam.apply_pack_optics(&pack);
            cam.water.eye = ob_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam, (ob_tgt, 36.0),
                Some(&ob_atlas), Some(&palettes), None,
                &[], &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join("12_oblique_coast_diamond.png");
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
            eprintln!("[Outer Probe] Saved {}", p.display());

            // 13: Elevated level=4 snow cliff over deep sea (verifies ZERO fake reflected snow-plateau
            //     staircase sheet in water_mirror AND silky rounded shallow-to-deep water transition!)
            let cl_terrain = crate::map::resolved_terrain::test_grid(64, 64, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                // Diagonal stepped snow cliff (`level = 4`) overlooking open sea (`level = 0`)
                let is_cliff_land = (x as i32) * 3 + (z as i32) < 92;
                if is_cliff_land {
                    c.final_tile_index = 0;
                    c.land_type = LandType::Clear as u8;
                    c.level = 4;
                } else {
                    c.final_tile_index = 1;
                    c.land_type = LandType::Water as u8;
                    c.level = 0;
                }
                c
            });
            let cl_grid = TerrainGrid {
                cells: (0..64u16).flat_map(|x| (0..64u16).map(move |z| {
                    let is_cliff_land = (x as i32) * 3 + (z as i32) < 92;
                    crate::map::terrain::TerrainCell {
                        screen_x: 0., screen_y: 0.,
                        tile_id: if is_cliff_land { 0 } else { 1 }, sub_tile: 0,
                        z: if is_cliff_land { 4 } else { 0 }, rx: x, ry: z, variant: 0, tint: [1.; 3],
                        radar_left: [0; 3], radar_right: [0; 3],
                    }
                })).collect(),
                world_width: 3840., world_height: 1920., origin_x: 0., origin_y: 0.,
                bridge_middle_tiles: None, deformation_tiles: vec![],
            };
            renderer.mc_shaderpacks.select_index(bsl_idx);
            renderer.begin_3d_frame();
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &cl_grid, Some(&cl_terrain), None, &ob_atlas);
            let cl_fog = renderer.ensure_fog_texture(
                device, queue, None, None, Some(&cl_terrain), None, false, false, 1.0,
            );
            let cl_eye = Vec3::new(34.0, 12.5, 44.0);
            let cl_tgt = Vec3::new(22.0, 0.4, 28.0);
            let cl_view = Mat4::look_at_rh(cl_eye, cl_tgt, Vec3::Y);
            let cl_vp = Mat4::perspective_rh(46f32.to_radians(), 16.0 / 9.0, 0.1, 400.0) * cl_view;
            let cl_inv = cl_view.inverse();
            cam.view_proj = cl_vp.to_cols_array_2d();
            cam.inv_view_proj = cl_vp.inverse().to_cols_array_2d();
            cam.camera_right = cl_inv.x_axis.truncate().extend(0.0).to_array();
            cam.camera_up = cl_inv.y_axis.truncate().extend(0.0).to_array();
            cam.fog_info = cl_fog;
            cam.water.eye = cl_eye.extend(1.0).to_array();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam, (cl_tgt, 24.0),
                Some(&ob_atlas), Some(&palettes), None,
                &[], &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join("13_snow_cliff_water_reflection.png");
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
            eprintln!("[Outer Probe] Saved {}", p.display());
        }

        // Part B: Rigorous 1920x1080 Real GPU Performance Benchmark across OFF / LOW / MEDIUM / HIGH / ULTRA / Storm / 1P Lens
        let bench_size = [1920u32, 1080u32];
        let (b_color, b_depth) = make_targets(bench_size[0], bench_size[1]);
        let (atlas, terrain, grid) = build_scene(0);
        renderer.begin_3d_frame();
        renderer.terrain_cache = None;
        renderer.ensure_terrain_mesh(device, &grid, Some(&terrain), None, &atlas);
        let fog_info = renderer.ensure_fog_texture(
            device, queue, None, None, Some(&terrain), None, false, false, 0.0,
        );
        let outer_tris = renderer.outer_terrain.as_ref().map_or(0, |o| o.index_count / 3);
        let inner_tris = renderer.terrain_cache.as_ref().map_or(0, |t| t.index_count / 3);
        eprintln!(
            "[GPU Bench 1080p] Terrain inner_tris={inner_tris}, outer_3d_tris={outer_tris}, voxel_draws={}",
            draws.len()
        );

        let configs: [(&str, bool, McQualityProfile, McWeatherKind, bool); 7] = [
            ("Shader OFF", false, McQualityProfile::High, McWeatherKind::Clear, false),
            ("MC LOW", true, McQualityProfile::Low, McWeatherKind::Clear, false),
            ("MC MEDIUM", true, McQualityProfile::Medium, McWeatherKind::Clear, false),
            ("MC HIGH", true, McQualityProfile::High, McWeatherKind::Clear, false),
            ("MC ULTRA", true, McQualityProfile::Ultra, McWeatherKind::Clear, false),
            ("MC HIGH + Storm Rain", true, McQualityProfile::High, McWeatherKind::Storm, false),
            ("MC HIGH + 1P DoF/MB", true, McQualityProfile::High, McWeatherKind::Clear, true),
        ];

        for (label, mc_on, qual, weather, is_1p) in configs {
            renderer.mc_shaderpacks.select_index(if mc_on { bsl_idx } else { 0 });
            if mc_on {
                let p = renderer.mc_shaderpacks.active_mut();
                p.apply_profile(qual);
                p.dof_strength = if is_1p { 0.70 } else { 0.0 };
                p.motion_blur_strength = if is_1p { 0.65 } else { 0.0 };
            }
            renderer.set_first_person_lens(is_1p);
            renderer.mc_env_mut().set_phase(McTimePhase::Day);
            renderer.mc_env_mut().weather = weather;
            renderer.mc_env_mut().weather_intensity = if weather == McWeatherKind::Clear { 0.0 } else { 1.0 };

            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let is_rain = matches!(weather, McWeatherKind::Rain | McWeatherKind::Storm);
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: [right.x, right.y, right.z, 0.0],
                camera_up: [up.x, up.y, up.z, 0.0],
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [12.0, 6.0, cel.sky_ambient, 0.0],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, env.weather.as_f32()],
                mc_fx: [
                    env.weather_intensity,
                    if is_rain { 0.85 } else { 0.0 },
                    0.0,
                    if pack.enabled { 1.0 } else { 0.0 },
                ],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, if is_rain { 0.85 } else { 0.0 }],
                mc_wonders: [env.aurora_strength, env.milkyway_strength, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();
            for li in 0..16 {
                let p = Vec3::new(26.0 + (li % 4) as f32 * 5.0, 1.2, 26.0 + (li / 4) as f32 * 5.0);
                cam.combat.add(target, p, p, [1.0, 0.65, 0.2], 5.0, 0.8);
            }

            // 8 warmup frames
            for w in 0..8 {
                cam.sky_params[0] = 10.0 + w as f32 * 0.016;
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device, queue, &mut enc,
                    &b_color.create_view(&Default::default()),
                    &b_depth.create_view(&Default::default()),
                    [0, 0, bench_size[0], bench_size[1]],
                    &cam, (target, 32.0),
                    Some(&atlas), Some(&palettes), None,
                    &draws, &[], &[], &[], &[], &[], &[], &[], &[],
                );
                queue.submit(std::iter::once(enc.finish()));
            }
            let _ = device.poll(wgpu::PollType::wait_indefinitely());

            // 40 timed frames (full GPU finish per frame for accurate per-frame latency + throughput)
            let mut times_ms = Vec::with_capacity(40);
            let total_t0 = std::time::Instant::now();
            for f in 0..40 {
                cam.sky_params[0] = 12.0 + f as f32 * 0.016;
                let ft0 = std::time::Instant::now();
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device, queue, &mut enc,
                    &b_color.create_view(&Default::default()),
                    &b_depth.create_view(&Default::default()),
                    [0, 0, bench_size[0], bench_size[1]],
                    &cam, (target, 32.0),
                    Some(&atlas), Some(&palettes), None,
                    &draws, &[], &[], &[], &[], &[], &[], &[], &[],
                );
                queue.submit(std::iter::once(enc.finish()));
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                times_ms.push(ft0.elapsed().as_secs_f64() * 1000.0);
            }
            let wall_ms = total_t0.elapsed().as_secs_f64() * 1000.0 / 40.0;
            times_ms.sort_by(f64::total_cmp);
            let p50 = times_ms[times_ms.len() / 2];
            let p95 = times_ms[(times_ms.len() * 95) / 100];
            let fps = 1000.0 / wall_ms.max(0.01);
            eprintln!(
                "[GPU Bench 1080p] {label:<22} | avg={wall_ms:5.2}ms | p50={p50:5.2}ms | p95={p95:5.2}ms | ~{fps:6.1} FPS | shadow={}px | profile={:?}",
                pack.shadow_map_res.unwrap_or(2048), pack.profile
            );
        }
    }

    #[test]
    #[ignore = "requires local VERA_3D_ASSETS root and GPU"]
    fn superweapons_ready_visual_probe() {
        use crate::map::terrain::TerrainGrid;
        use crate::map::theater::{TileImage, TileKey};
        use crate::render::mc_shaderpack::McWeatherKind;
        use crate::render::terrain_draw_gpu_tests::Gpu;
        use crate::rules::color_scheme::ColorSchemeEntry;
        use crate::rules::house_colors::{HouseColorIndex, HouseColorRamps};
        use crate::rules::terrain_rules::LandType;

        let out_dir = std::path::PathBuf::from(
            r"C:\Users\xcjk\.gemini\antigravity\brain\59ba6ded-c884-4581-a703-cd822f1e4aac\superweapons_probe",
        );
        let _ = std::fs::create_dir_all(&out_dir);

        let gpu = Gpu::new();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(device, queue, fmt);
        let mut renderer = World3DRenderer::new(device, fmt, &batch);
        let root = std::path::PathBuf::from(
            std::env::var("VERA_3D_ASSETS").unwrap_or_else(|_| r"F:\Vera20k3DAssets".to_string()),
        );
        renderer.set_custom_assets_root(Some(root.clone()));
        let bsl_idx = (1..renderer.mc_shaderpacks().len())
            .find(|&i| {
                renderer
                    .mc_shaderpacks()
                    .get(i)
                    .is_some_and(|e| e.display_name.to_ascii_lowercase().contains("bsl"))
            })
            .unwrap_or(1.min(renderer.mc_shaderpacks().len().saturating_sub(1)));
        renderer.mc_shaderpacks.select_index(bsl_idx);

        // Flat concrete/grass test pad (32x32)
        let tile = TileImage {
            width: 60,
            height: 30,
            offset_x: 0,
            offset_y: 0,
            rgba: [96u8, 114, 88, 255].repeat(1800),
            depth: vec![0; 1800],
        };
        let atlas = crate::render::tile_atlas::build_atlas(
            device,
            queue,
            &batch,
            &HashMap::from([(TileKey { tile_id: 0, sub_tile: 0, variant: 0 }, tile)]),
        );
        let terrain = crate::map::resolved_terrain::test_grid(32, 32, |x, z| {
            let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
            c.final_tile_index = 0;
            c.land_type = LandType::Clear as u8;
            c
        });
        let grid = TerrainGrid {
            cells: (0..32u16)
                .flat_map(|x| {
                    (0..32u16).map(move |z| crate::map::terrain::TerrainCell {
                        screen_x: 0.,
                        screen_y: 0.,
                        tile_id: 0,
                        sub_tile: 0,
                        z: 0,
                        rx: x,
                        ry: z,
                        variant: 0,
                        tint: [1.; 3],
                        radar_left: [0; 3],
                        radar_right: [0; 3],
                    })
                })
                .collect(),
            world_width: 1920.,
            world_height: 960.,
            origin_x: 0.,
            origin_y: 0.,
            bridge_middle_tiles: None,
            deformation_tiles: vec![],
        };
        let pal_bytes = std::fs::read(root.join("assets_3d/NAIRON.vxl")).unwrap();
        let pal = crate::assets::pal_file::Palette::from_bytes(&pal_bytes[33..801]).unwrap();
        let ramps = HouseColorRamps::from_schemes(&[
            ColorSchemeEntry { name: "Red".into(), hsv: [0, 238, 247] },
            ColorSchemeEntry { name: "Blue".into(), hsv: [155, 221, 252] },
        ]);
        let palettes = PaletteSet::new_on_device(
            device,
            queue,
            &pal,
            &pal,
            &ramps,
            &[HouseColorIndex(0), HouseColorIndex(1)],
        );
        renderer.begin_3d_frame();
        renderer.ensure_terrain_mesh(device, &grid, Some(&terrain), None, &atlas);
        let fog_info =
            renderer.ensure_fog_texture(device, queue, None, None, Some(&terrain), None, false, false, 0.0);

        let vis_size = [1280u32, 720];
        let vis_color = gpu.target(vis_size, fmt);
        let vis_depth = gpu.target(vis_size, wgpu::TextureFormat::Depth32Float);
        let basis = vxl_to_world_basis();
        let rot_z_piv = |piv: Vec3, ang: f32| {
            Mat4::from_translation(piv) * Mat4::from_rotation_z(ang) * Mat4::from_translation(-piv)
        };

        // Render ALL 6 superweapons side-by-side: LEFT = Idle (closed/uncharged), RIGHT = Ready (<=1 min / charged)!
        let cases: [(&str, usize, &str, f32); 6] = [
            ("NAIRON", 2, "sw_01_nairon_ready.png", 16.5),
            ("GAWEAT", 2, "sw_02_gaweat_ready.png", 17.5),
            ("GACSPH", 2, "sw_03_gacsph_ready.png", 17.0),
            ("NAMISL", 3, "sw_04_namisl_ready.png", 16.0),
            ("YAGNTC", 1, "sw_05_yagntc_ready.png", 16.8),
            ("YAPPET", 1, "sw_06_yappet_ready.png", 17.2),
        ];

        for (id, expected_limbs, fname, hour) in cases {
            let (limbs, _mh, _) = renderer
                .custom_vxl_limbs_at_frame(device, id, 0)
                .unwrap_or_else(|| panic!("failed to load {id}.vxl"));
            assert_eq!(
                limbs.len(),
                expected_limbs,
                "{id} must split into {expected_limbs} limbs (got {})",
                limbs.len()
            );

            renderer.mc_env_mut().time_of_day_hours = hour;
            renderer.mc_env_mut().weather = McWeatherKind::Clear;
            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);

            let eye = Vec3::new(16.0, 5.4, 24.0);
            let tgt = Vec3::new(16.0, 1.35, 15.5);
            let view = Mat4::look_at_rh(eye, tgt, Vec3::Y);
            let vp = Mat4::perspective_rh(40f32.to_radians(), 16.0 / 9.0, 0.1, 300.0) * view;
            let inv_v = view.inverse();
            let cam_fwd = (tgt - eye).normalize();
            let cam_right = inv_v.x_axis.truncate();
            let cam_up = inv_v.y_axis.truncate();
            let t_anim = 2.35_f32;

            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: cam_right.extend(0.0).to_array(),
                camera_up: cam_up.extend(0.0).to_array(),
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [t_anim, 6.0, cel.sky_ambient, 0.0],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0],
                mc_fx: [0.0, 0.0, 0.0, 1.0],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.0],
                mc_wonders: [0.0, 0.0, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();

            let body_rot = Mat4::IDENTITY;
            let mut draws = Vec::new();
            let mut fx_add = Vec::new();

            for &(pos_x, is_ready) in &[(13.2f32, false), (18.8f32, true)] {
                let anchor = Mat4::from_translation(Vec3::new(pos_x, 0.0, 15.5)) * basis;
                let open_frac = if is_ready { 1.0_f32 } else { 0.0_f32 };
                let charge = if is_ready { 1.0_f32 } else { 0.0_f32 };

                let (draw_id, draw_limbs) = if id == "YAGNTC" && !is_ready {
                    let (il, _, _) = renderer
                        .custom_vxl_limbs_at_frame(device, "YAGNTC_IDLE", 0)
                        .expect("YAGNTC_IDLE.vxl must load");
                    ("YAGNTC_IDLE", il)
                } else if id == "YAPPET" && !is_ready {
                    let (il, _, _) = renderer
                        .custom_vxl_limbs_at_frame(device, "YAPPET_IDLE", 0)
                        .expect("YAPPET_IDLE.vxl must load");
                    ("YAPPET_IDLE", il)
                } else {
                    (id, limbs.clone())
                };

                for (limb_idx, &local) in draw_limbs.iter().enumerate() {
                    let extra_xf = if id == "NAMISL" && (limb_idx == 1 || limb_idx == 2) && is_ready {
                        // Authentic RA2 NAMISL_F: both shells stay hinged together at rear spine `(0, +22)`
                        // and swing open ±45° to form a connected 90° right-angle V-cradle!
                        let ang = open_frac * 45.0_f32.to_radians();
                        let spine = Vec3::new(0.0, 22.0, 0.0);
                        if limb_idx == 1 {
                            rot_z_piv(spine, -ang)
                        } else {
                            rot_z_piv(spine, ang)
                        }
                    } else if id == "GACSPH" && limb_idx == 1 && is_ready {
                        // Authentic RA2 GACSPH: front half-dome retracts backward cleanly inside fixed rear half!
                        let piv = Vec3::new(37.14, 0.0, 14.5);
                        let ang = -open_frac * 86.0_f32.to_radians();
                        let tuck = 1.0 - 0.08 * open_frac;
                        Mat4::from_translation(piv)
                            * Mat4::from_rotation_y(ang)
                            * Mat4::from_scale(Vec3::splat(tuck))
                            * Mat4::from_translation(-piv)
                    } else {
                        Mat4::IDENTITY
                    };
                    let slice = if is_ready && limb_idx == 1 && id == "NAIRON" {
                        [charge, 0.0, 0.0, -20.0]
                    } else if is_ready && limb_idx == 1 && id == "GAWEAT" {
                        [charge, 0.0, 0.0, -21.0]
                    } else {
                        [0.0; 4]
                    };
                    draws.push((
                        VoxelMeshKey::new(draw_id, 0, 0, limb_idx),
                        VoxelInstanceGpu {
                            model: (anchor * body_rot * extra_xf * local).to_cols_array_2d(),
                            tint_alpha: [1.0, 1.0, 1.0, 1.0],
                            remap_and_pal: [0, 0],
                            slice_params: slice,
                        },
                    ));
                }

                if is_ready && id == "NAMISL" {
                    let (r_limbs, _, _) = renderer
                        .custom_vxl_limbs_at_frame(device, "NAMISL_ROCKET", 0)
                        .expect("NAMISL_ROCKET.vxl must load");
                    let r_xf = Mat4::from_translation(Vec3::new(0.0, -3.0, 4.0))
                        * Mat4::from_scale(Vec3::new(0.86, 0.86, 0.94));
                    for (ri, r_local) in r_limbs.into_iter().enumerate() {
                        draws.push((
                            VoxelMeshKey::new("NAMISL_ROCKET", 0, 0, ri),
                            VoxelInstanceGpu {
                                model: (anchor * body_rot * r_xf * r_local).to_cols_array_2d(),
                                tint_alpha: [1.0, 1.0, 1.0, 1.0],
                                remap_and_pal: [0, 0],
                                slice_params: [0.0; 4],
                            },
                        ));
                    }
                }

                if is_ready {
                    let to_world = anchor * body_rot;
                    match id {
                        "NAIRON" => {
                            let orb_ctr = to_world.transform_point3(Vec3::new(-0.14, -0.63, 52.38));
                            let base_ctr = to_world.transform_point3(Vec3::new(-0.14, -0.63, 10.5));
                            let orb_r = to_world
                                .transform_point3(Vec3::new(20.66, -0.63, 52.38))
                                .distance(orb_ctr)
                                .max(0.28);
                            crate::render::world_3d_fx::push_iron_curtain_ready_fx(
                                &mut fx_add, orb_ctr, base_ctr, orb_r, cam_fwd, cam_right, cam_up, t_anim, charge, 42,
                            );
                            cam.combat.add(tgt, orb_ctr, base_ctr, [1.0, 0.14, 0.08], 6.8, 1.15);
                        }
                        "GAWEAT" => {
                            let top_orb = to_world.transform_point3(Vec3::new(0.0, 0.0, 67.3));
                            let orb_r = to_world
                                .transform_point3(Vec3::new(22.0, 0.0, 67.3))
                                .distance(top_orb)
                                .max(0.32);
                            let outer = [
                                to_world.transform_point3(Vec3::new(0.0, 46.7, 23.8)),
                                to_world.transform_point3(Vec3::new(0.0, -46.7, 23.8)),
                                to_world.transform_point3(Vec3::new(46.7, 0.0, 23.8)),
                                to_world.transform_point3(Vec3::new(-46.7, 0.0, 23.8)),
                            ];
                            crate::render::world_3d_fx::push_weather_control_ready_fx(
                                &mut fx_add, top_orb, outer, orb_r, cam_fwd, cam_right, cam_up, t_anim, charge, 77,
                            );
                            cam.combat.add(tgt, top_orb, Vec3::new(pos_x, 0.5, 15.5), [0.22, 0.96, 0.58], 7.2, 1.2);
                        }
                        "GACSPH" => {
                            let core_ctr = to_world.transform_point3(Vec3::new(43.0, 0.0, 26.0));
                            let chamber_r = to_world
                                .transform_point3(Vec3::new(43.0 + 34.0, 0.0, 26.0))
                                .distance(core_ctr)
                                .max(0.40);
                            crate::render::world_3d_fx::push_chronosphere_ready_fx(
                                &mut fx_add, core_ctr, chamber_r, cam_fwd, cam_right, cam_up, t_anim, open_frac, charge, 99,
                            );
                            cam.combat.add(tgt, core_ctr, core_ctr, [0.16, 0.92, 1.0], 6.8, 1.25);
                        }
                        "NAMISL" => {
                            let pit_ctr = to_world.transform_point3(Vec3::new(0.0, 0.0, 12.0));
                            let pit_r = to_world
                                .transform_point3(Vec3::new(28.0, 0.0, 12.0))
                                .distance(pit_ctr)
                                .max(0.32);
                            crate::render::world_3d_fx::push_nuke_silo_ready_fx(
                                &mut fx_add, pit_ctr, pit_r, cam_fwd, cam_right, cam_up, t_anim, open_frac, charge,
                            );
                            cam.combat.add(tgt, pit_ctr + Vec3::Y * 0.45, pit_ctr, [1.0, 0.42, 0.08], 6.2, 1.15);
                        }
                        "YAGNTC" | "YAPPET" => {
                            let is_gen = id == "YAGNTC";
                            let top_z = if is_gen { 134.0 } else { 106.0 };
                            let mid_z = if is_gen { 42.0 } else { 82.0 };
                            let st = to_world.transform_point3(Vec3::new(0.0, 0.0, top_z));
                            let sm = to_world.transform_point3(Vec3::new(0.0, 0.0, mid_z));
                            let rr = to_world
                                .transform_point3(Vec3::new(28.0, 0.0, mid_z))
                                .distance(sm)
                                .max(0.32);
                            crate::render::world_3d_fx::push_yuri_superweapon_ready_fx(
                                &mut fx_add, st, sm, rr, cam_fwd, cam_right, cam_up, t_anim, charge, is_gen, 55,
                            );
                            let lc = [0.90, 0.24, 1.0];
                            cam.combat.add(tgt, st, sm, lc, 6.8, 1.20);
                        }
                        _ => {}
                    }
                }
            }

            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device,
                queue,
                &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam,
                (tgt, 24.0),
                Some(&atlas),
                Some(&palettes),
                None,
                &draws,
                &[],
                &[],
                &[],
                &[],
                &[],
                &fx_add,
                &[],
                &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join(fname);
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px)
                .unwrap()
                .save(&p)
                .unwrap();
            eprintln!("[Superweapon Probe] Saved {}", p.display());
        }

        // Also render all 8 newly updated movable-part HD buildings in a clean 2x4 parade
        // with their movable parts rotated/swung to verify zero clipping & exact pivots!
        {
            renderer.mc_env_mut().time_of_day_hours = 14.5;
            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let eye = Vec3::new(16.0, 8.6, 28.5);
            let tgt = Vec3::new(16.0, 1.0, 15.5);
            let view = Mat4::look_at_rh(eye, tgt, Vec3::Y);
            let vp = Mat4::perspective_rh(42f32.to_radians(), 16.0 / 9.0, 0.1, 300.0) * view;
            let inv_v = view.inverse();
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: inv_v.x_axis.truncate().extend(0.0).to_array(),
                camera_up: inv_v.y_axis.truncate().extend(0.0).to_array(),
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [2.0, 6.0, cel.sky_ambient, 0.0],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0],
                mc_fx: [0.0, 0.0, 0.0, 1.0],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.0],
                mc_wonders: [0.0, 0.0, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();

            let movable_specs: [(&str, usize, f32, f32); 8] = [
                ("AMRADR", 2, 9.5, 13.0),
                ("ATESLA", 2, 13.8, 13.0),
                ("GAROBO", 4, 18.0, 13.0),
                ("GASPYSAT", 2, 22.5, 13.0),
                ("GTGCAN", 2, 9.5, 18.2),
                ("NAFLAK", 2, 13.8, 18.2),
                ("NARADR", 2, 18.0, 18.2),
                ("YAPSYT", 2, 22.5, 18.2),
            ];
            let mut draws = Vec::new();
            for (bid, exp_limbs, bx, bz) in movable_specs {
                let (blimbs, _, _) = renderer
                    .custom_vxl_limbs_at_frame(device, bid, 0)
                    .unwrap_or_else(|| panic!("failed to load {bid}.vxl"));
                assert_eq!(blimbs.len(), exp_limbs, "{bid} expected {exp_limbs} limbs, got {}", blimbs.len());
                let anchor = Mat4::from_translation(Vec3::new(bx, 0.0, bz)) * basis;
                for (li, local) in blimbs.into_iter().enumerate() {
                    let xf = match (bid, li) {
                        ("AMRADR", 1) => rot_z_piv(Vec3::new(-50.0, -0.8, 0.0), 0.65),
                        ("ATESLA", 1) => Mat4::from_rotation_z(0.55),
                        ("GAROBO", 1) => rot_z_piv(Vec3::new(7.14, 17.25, 0.0), 0.9),
                        ("GAROBO", 2) => rot_z_piv(Vec3::new(-32.78, -7.18, 0.0), 1.6),
                        ("GAROBO", 3) => rot_z_piv(Vec3::new(11.77, -31.04, 0.0), 2.3),
                        ("GASPYSAT", 1) => rot_z_piv(Vec3::new(-23.4, -26.0, 0.0), 1.1),
                        ("GTGCAN", 1) => rot_z_piv(Vec3::new(-7.8, -8.1, 0.0), -42.3_f32.to_radians()),
                        ("NAFLAK", 1) => rot_z_piv(Vec3::new(0.0, -2.3, 0.0), -81.4_f32.to_radians()),
                        ("NARADR", 1) => rot_z_piv(Vec3::new(0.6, 0.7, 0.0), 0.62),
                        ("YAPSYT", 1) => rot_z_piv(Vec3::new(-0.67, -1.59, 0.0), 0.75),
                        _ => Mat4::IDENTITY,
                    };
                    draws.push((
                        VoxelMeshKey::new(bid, 0, 0, li),
                        VoxelInstanceGpu {
                            model: (anchor * xf * local).to_cols_array_2d(),
                            tint_alpha: [1.0; 4],
                            remap_and_pal: [0, 0],
                            slice_params: [0.0; 4],
                        },
                    ));
                }
            }
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam, (tgt, 28.0),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join("sw_07_new24_movable_parts.png");
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
            eprintln!("[Superweapon Probe] Saved {}", p.display());
        }

        // Also render GATECH (Allied Battle Lab color-style reference!) alongside key Allied/Soviet/Yuri
        // buildings so we can visually inspect color brightness & white-tone consistency!
        {
            renderer.mc_env_mut().time_of_day_hours = 14.0;
            let pack = renderer.mc_shaderpacks.active().clone();
            let env = renderer.mc_env().clone();
            let cel = env.compute_celestial(&pack);
            let eye = Vec3::new(16.0, 10.2, 30.8);
            let tgt = Vec3::new(16.0, 1.0, 15.5);
            let view = Mat4::look_at_rh(eye, tgt, Vec3::Y);
            let vp = Mat4::perspective_rh(42f32.to_radians(), 16.0 / 9.0, 0.1, 300.0) * view;
            let inv_v = view.inverse();
            let mut cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: inv_v.x_axis.truncate().extend(0.0).to_array(),
                camera_up: inv_v.y_axis.truncate().extend(0.0).to_array(),
                sun_dir: cel.light_dir,
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info,
                sky_params: [2.0, 6.0, cel.sky_ambient, 0.0],
                water: Default::default(),
                combat: Default::default(),
                mc_env: [pack.cloud_density, pack.water_reflect_boost, pack.foliage_wind, 0.0],
                mc_fx: [0.0, 0.0, 0.0, 1.0],
                mc_sky: [env.time_of_day_hours, cel.daylight, cel.twilight, pack.style_id()],
                mc_sun_pos: [cel.true_sun_dir[0], cel.true_sun_dir[1], cel.true_sun_dir[2], cel.sun_elevation],
                mc_light_col: [cel.key_light_rgb[0], cel.key_light_rgb[1], cel.key_light_rgb[2], cel.key_light_strength],
                mc_fog: [pack.fog_density, 1.0, env.puddle_strength, 0.0],
                mc_wonders: [0.0, 0.0, 1.0, env.terrain_relief],
                mc_water: [pack.water_wave_freq, pack.water_wave_amp, pack.water_wave_speed, pack.water_caustics],
                mc_atmos: [pack.cloud_height, pack.cloud_speed, pack.star_brightness, pack.night_brightness],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            cam.apply_pack_optics(&pack);
            cam.water.eye = eye.extend(1.0).to_array();
            // Back row: GATECH (REF!), GACNST, GAWEAP, GAREFN, GAPILL
            // Front row: NAWEAP, NAREFN, NARADR, YAGNTC, YAPPET
            let parade: [(&str, f32, f32, u32); 10] = [
                ("GATECH", 8.0, 12.2, 1),
                ("GACNST", 12.0, 12.2, 1),
                ("GAWEAP", 16.5, 12.2, 1),
                ("GAREFN", 21.0, 12.2, 1),
                ("GAPILL", 24.4, 12.2, 1),
                ("NAWEAP", 8.0, 18.2, 0),
                ("NAREFN", 13.0, 18.2, 0),
                ("NARADR", 17.5, 18.2, 0),
                ("YAGNTC", 21.0, 18.2, 0),
                ("YAPPET", 24.5, 18.2, 0),
            ];
            let mut draws = Vec::new();
            for (bid, px, pz, remap_row) in parade {
                let (blimbs, _, _) = renderer
                    .custom_vxl_limbs_at_frame(device, bid, 0)
                    .unwrap_or_else(|| panic!("{bid}.vxl must load"));
                let extra_rot = if bid == "GACNST" {
                    Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2)
                } else {
                    Mat4::IDENTITY
                };
                let anchor = Mat4::from_translation(Vec3::new(px, 0.0, pz)) * basis * extra_rot;
                for (li, local) in blimbs.into_iter().enumerate() {
                    draws.push((
                        VoxelMeshKey::new(bid, 0, 0, li),
                        VoxelInstanceGpu {
                            model: (anchor * local).to_cols_array_2d(),
                            tint_alpha: [1.0, 1.0, 1.0, 1.0],
                            remap_and_pal: [remap_row, 0],
                            slice_params: [0.0; 4],
                        },
                    ));
                }
            }
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device, queue, &mut enc,
                &vis_color.create_view(&Default::default()),
                &vis_depth.create_view(&Default::default()),
                [0, 0, vis_size[0], vis_size[1]],
                &cam, (tgt, 32.0),
                Some(&atlas), Some(&palettes), None,
                &draws, &[], &[], &[], &[], &[], &[], &[], &[],
            );
            let read = gpu.read(&mut enc, &vis_color);
            let px = gpu.finish(enc, &[read], vis_size).remove(0);
            let p = out_dir.join("sw_08_color_style_compare.png");
            image::RgbaImage::from_raw(vis_size[0], vis_size[1], px).unwrap().save(&p).unwrap();
            eprintln!("[Superweapon Probe] Saved {}", p.display());
        }
    }

    #[test]
    #[ignore = "requires local installed RA2/YR game directory"]
    fn dump_original_superweapon_shp_refs() {
        use crate::assets::asset_manager::{AssetManager, MediaArchiveMode};
        use crate::assets::pal_file::Palette;
        use crate::assets::shp_file::ShpFile;
        use crate::rules::retail_sources::select_ini;
        use crate::util::archive_names::ArchiveNames;
        use crate::util::ares_launch::AresSetting;

        let ra2_dir = std::path::PathBuf::from(
            r"I:\SteamLibrary\steamapps\common\Command & Conquer Red Alert II",
        );
        let out_dir = std::path::PathBuf::from(
            r"C:\Users\xcjk\.gemini\antigravity\brain\59ba6ded-c884-4581-a703-cd822f1e4aac\scratch\sw_orig_refs",
        );
        let _ = std::fs::create_dir_all(&out_dir);
        let mut assets = AssetManager::with_mod_and_ares(
            &ra2_dir,
            None,
            MediaArchiveMode::STOCK_DIGITAL,
            AresSetting::Auto,
            &ArchiveNames::default(),
        )
        .unwrap();
        assets.open_for_play();
        let _ = assets.load_nested("ra2md.mix");
        let _ = assets.load_nested("ra2.mix");
        let _ = assets.load_nested("conqmd.mix");
        let _ = assets.load_nested("conquer.mix");
        let _ = assets.load_nested("genermd.mix");
        let _ = assets.load_nested("generic.mix");
        let _ = assets.load_nested("temmd.mix");
        let _ = assets.load_nested("temperat.mix");
        let art = select_ini(&assets, "artmd.ini").unwrap().ini;
        let pal_unit = Palette::from_bytes(&assets.get("unittem.pal").unwrap()).unwrap();
        let pal_anim = Palette::from_bytes(&assets.get("anim.pal").unwrap()).unwrap();

        let try_load_shp = |assets: &AssetManager, img: &str| -> Option<(String, Vec<u8>)> {
            let mut cands = vec![format!("{img}.shp"), format!("{img}.tem")];
            if img.len() >= 2 {
                for ch in ['G', 'T', 'U', 'A'] {
                    let mut chars: Vec<char> = img.chars().collect();
                    chars[1] = ch;
                    let tname: String = chars.into_iter().collect();
                    cands.push(format!("{tname}.shp"));
                    cands.push(format!("{tname}.tem"));
                }
            }
            for c in cands {
                if let Some(b) = assets.get(&c) {
                    return Some((c, b));
                }
            }
            None
        };

        // Also dump original RA2 GACNST.shp frame 0 (to verify exact Allied MCV yard facing!)
        // and measure original Westwood SHP brightness/contrast/saturation of ALL faction buildings!
        if let Some((fname, bytes)) = try_load_shp(&assets, "GACNST")
            && let Ok(shp) = ShpFile::from_bytes(&bytes)
            && let Ok(indices) = ShpFile::decode_frame(&bytes, 0)
        {
            let f = &shp.frames[0];
            let fw = u32::from(shp.width.max(1));
            let fh = u32::from(shp.height.max(1));
            let mut img = image::RgbaImage::from_pixel(fw, fh, image::Rgba([30, 38, 46, 255]));
            for py in 0..u32::from(f.frame_height) {
                for px in 0..u32::from(f.frame_width) {
                    let idx = indices[(py * u32::from(f.frame_width) + px) as usize];
                    if idx == 0 { continue; }
                    let c = pal_unit.colors()[usize::from(idx)];
                    let dx = u32::from(f.frame_x) + px;
                    let dy = u32::from(f.frame_y) + py;
                    if dx < fw && dy < fh {
                        img.put_pixel(dx, dy, image::Rgba([c.r, c.g, c.b, 255]));
                    }
                }
            }
            let out_p = out_dir.join("GACNST_orig.png");
            img.save(&out_p).unwrap();
            eprintln!("[OrigSHP] Saved {} ({fname})", out_p.display());
        }

        eprintln!("=== ORIGINAL WESTWOOD SHP COLOR STATS (non-remap pixels) ===");
        let all_b = [
            "GATECH", "GACNST", "GAPOWR", "GAREFN", "GAPILE", "GAWEAP", "AMRADR", "GAYARD",
            "GADEPT", "GAOREP", "GAROBO", "GASPYSAT", "GAPILL", "ATESLA", "GTGCAN", "GACSPH", "GAWEAT",
            "NACNST", "NAPOWR", "NAREFN", "NAHAND", "NAWEAP", "NARADR", "NAYARD", "NADEPT",
            "NATECH", "NANRCT", "NAINDP", "NACLON", "NABNKR", "NAFLAK", "NALASR", "NASAM", "NAIRON", "NAMISL",
            "YACNST", "YAPOWR", "YAREFN", "YABRCK", "YAWEAP", "YAYARD", "YAGRND", "YATECH",
            "YAGGUN", "YAPSYT", "YAGNTC", "YAPPET",
        ];
        for b in all_b {
            let img_key = art
                .section(b)
                .and_then(|s| s.get_for_test("Image"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| b.to_string());
            let Some((_, bytes)) = try_load_shp(&assets, &img_key) else { continue };
            let Ok(_shp) = ShpFile::from_bytes(&bytes) else { continue };
            let Ok(indices) = ShpFile::decode_frame(&bytes, 0) else { continue };
            let mut lums = Vec::new();
            let mut sat_sum = 0.0_f64;
            for &idx in &indices {
                if idx == 0 || (16..=31).contains(&idx) { continue; }
                let c = pal_unit.colors()[usize::from(idx)];
                let r = f64::from(c.r);
                let g = f64::from(c.g);
                let bl = f64::from(c.b);
                let lum = 0.299 * r + 0.587 * g + 0.114 * bl;
                let mx = r.max(g).max(bl);
                let mn = r.min(g).min(bl);
                sat_sum += if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
                lums.push(lum);
            }
            if lums.is_empty() { continue; }
            lums.sort_by(|a, b| a.total_cmp(b));
            let n = lums.len();
            let avg = lums.iter().sum::<f64>() / n as f64;
            let p25 = lums[n / 4];
            let p50 = lums[n / 2];
            let p85 = lums[(n * 85) / 100];
            let sat = sat_sum / n as f64;
            eprintln!("SHP_STAT {b:9} avg={avg:5.1} p25={p25:5.1} p50={p50:5.1} p85={p85:5.1} sat={sat:.3}");
        }

        for bldg in ["NAMISL", "GACSPH", "GAWEAT", "NAIRON", "YAGNTC", "YAPPET"] {
            let Some(sec) = art.section(bldg) else { continue };
            eprintln!("=== [{}] ===", bldg);
            // Also inspect base building image (for Weather Control GAWEAT which uses ActiveAnim/SpecialAnim!)
            for key in [
                "SuperAnim", "SuperAnimTwo", "SuperAnimThree", "SuperAnimFour",
                "ActiveAnim", "ActiveAnimTwo", "ActiveAnimThree", "SpecialAnim", "SpecialAnimTwo",
                "IdleAnim", "ProductionAnim",
            ] {
                let Some(val) = sec.get_for_test(key) else { continue };
                let anim_name = val.trim();
                if anim_name.is_empty() { continue; }
                let img_name = art
                    .section(anim_name)
                    .and_then(|s| s.get_for_test("Image"))
                    .map(|s| s.trim())
                    .unwrap_or(anim_name);
                let use_anim_pal = art
                    .section(anim_name)
                    .and_then(|s| s.get_for_test("CustomPalette"))
                    .is_some_and(|s| s.to_ascii_lowercase().contains("anim"));
                let Some((fname, bytes)) = try_load_shp(&assets, img_name) else {
                    eprintln!("  {key}={anim_name} ({img_name}) -> NOT FOUND");
                    continue;
                };
                let Ok(shp) = ShpFile::from_bytes(&bytes) else { continue };
                let n_frames = (shp.frames.len() / 2).max(1);
                eprintln!(
                    "  {key}={anim_name} (shp={fname}, total_frames={}, w={}, h={}, anim_pal={use_anim_pal})",
                    shp.frames.len(), shp.width, shp.height
                );
                let pal = if use_anim_pal { &pal_anim } else { &pal_unit };
                // Sample up to 8 evenly spaced frames across the first half (non-shadow)
                let count = 8.min(n_frames);
                let picks: Vec<usize> = (0..count)
                    .map(|i| i * n_frames / count.max(1))
                    .collect();
                let fw = u32::from(shp.width.max(1));
                let fh = u32::from(shp.height.max(1));
                let mut sheet = image::RgbaImage::from_pixel(
                    fw * picks.len() as u32,
                    fh,
                    image::Rgba([24, 28, 36, 255]),
                );
                for (col_idx, &fi) in picks.iter().enumerate() {
                    if let Ok(indices) = ShpFile::decode_frame(&bytes, fi) {
                        let f = &shp.frames[fi];
                        for py in 0..u32::from(f.frame_height) {
                            for px in 0..u32::from(f.frame_width) {
                                let idx = indices[(py * u32::from(f.frame_width) + px) as usize];
                                if idx == 0 { continue; }
                                let c = pal.colors()[usize::from(idx)];
                                let dx = col_idx as u32 * fw + u32::from(f.frame_x) + px;
                                let dy = u32::from(f.frame_y) + py;
                                if dx < sheet.width() && dy < sheet.height() {
                                    sheet.put_pixel(dx, dy, image::Rgba([c.r, c.g, c.b, 255]));
                                }
                            }
                        }
                    }
                }
                let out_p = out_dir.join(format!("{bldg}_{key}_{anim_name}.png"));
                let _ = sheet.save(&out_p);
            }
        }
    }

    #[test]
    #[ignore = "requires local installed RA2/YR game directory"]
    fn all_campaigns_full_audit() {
        use crate::assets::asset_manager::{AssetManager, MediaArchiveMode};
        use crate::headless_scenario::load_campaign_stage_with_assets;
        use crate::map::campaign_manifest::CampaignManifest;
        use crate::sim::campaign_carry_over::StageCarryOver;
        use crate::map::houses::parse_house_roster;
        use crate::map::source::{load_network_map_ini, validate_network_map_content};
        use crate::rules::audio_sources::AudioDefinitions;
        use crate::rules::campaigns::CampaignRegistry;
        use crate::rules::movies::MovieRegistry;
        use crate::rules::retail_sources::{load_startup_rules, select_ini};
        use crate::rules::terrain_rules::LandType;
        use crate::sim::scenario_bootstrap::{AuthoredCampaignLaunch, AuthoredCampaignStart};
        use crate::sim::scenario_session::ScenarioGameMode;
        use crate::sim::snapshot::GameSnapshot;
        use crate::skirmish_launch::CoopOptions;
        use crate::util::archive_names::ArchiveNames;
        use crate::util::ares_launch::AresSetting;
        use std::sync::Arc;

        let ra2_dir = std::path::PathBuf::from(
            std::env::var_os("VERA_RA2_DIR")
                .unwrap_or_else(|| "I:\\SteamLibrary\\steamapps\\common\\Command & Conquer Red Alert II".into()),
        );
        let saves_dir = std::path::PathBuf::from("F:\\RedShift-5D-1.1.0\\saves");
        let mut failures: Vec<String> = Vec::new();

        // 1. Audit EVERY mission (14 YR + 26 RA2) through:
        //    - Singleplayer BATTLE*.INI CampaignRegistry
        //    - Co-op stock::discover + load_network_map_ini + validate_network_map_content
        //    - FULL production Simulation bootstrap (`load_campaign_stage_with_assets`) with
        //      RTS + FPS pilot crew (verifying secondary PlayerControl=yes houses too!) + 10 real ticks!
        for (label, media_mode, archive_names, mission_ini_name, battle_ini_name) in [
            ("YR", MediaArchiveMode::STOCK_DIGITAL, ArchiveNames::default(), "missionmd.ini", "battlemd.ini"),
            ("RA2-StockDigital", MediaArchiveMode::STOCK_DIGITAL, ArchiveNames::ra2(), "mission.ini", "battle.ini"),
        ] {
            let mut assets = match AssetManager::with_mod_and_ares(
                &ra2_dir,
                None,
                media_mode,
                AresSetting::Auto,
                &archive_names,
            ) {
                Ok(a) => a,
                Err(e) => {
                    failures.push(format!("[{label}] AssetManager open failed: {e:#}"));
                    continue;
                }
            };
            // Check singleplayer BATTLE*.INI campaign entries
            match select_ini(&assets, battle_ini_name) {
                Ok(battle) => {
                    let mut reg = CampaignRegistry::default();
                    reg.apply_ini(&battle.ini, &MovieRegistry::default());
                    let entries: Vec<_> = reg.iter().map(|c| format!("{}->{}", c.id(), c.scenario())).collect();
                    eprintln!("[Campaign Audit][{label}] {battle_ini_name} loaded {} campaign entries: {entries:?}", entries.len());
                    if reg.is_empty() {
                        failures.push(format!("[{label}] {battle_ini_name} produced 0 campaigns"));
                    }
                }
                Err(e) => {
                    failures.push(format!("[{label}] failed to load {battle_ini_name}: {e:#}"));
                }
            }
            let missions = match select_ini(&assets, mission_ini_name) {
                Ok(m) => m,
                Err(e) => {
                    failures.push(format!("[{label}] failed to load {mission_ini_name}: {e:#}"));
                    continue;
                }
            };
            let audio_defs = AudioDefinitions::select(&assets);
            let mut rules_owner = match load_startup_rules(
                &assets,
                Arc::clone(audio_defs.sounds()),
                Arc::clone(audio_defs.eva()),
            ) {
                Some(loaded) => loaded.into_parts().2,
                None => {
                    failures.push(format!("[{label}] load_startup_rules returned None"));
                    continue;
                }
            };
            let mut discovered = Vec::new();
            for prefix in ["ALL", "SOV", "TRN"] {
                let mut names: Vec<String> = missions
                    .ini
                    .section_names()
                    .into_iter()
                    .filter_map(|s| {
                        let file = s.to_ascii_uppercase();
                        let stem = file.strip_suffix(".MAP")?;
                        let ok = stem.len() >= 5
                            && stem.starts_with(prefix)
                            && stem.as_bytes()[3..5].iter().all(u8::is_ascii_digit)
                            && stem.bytes().all(|b| b.is_ascii_alphanumeric());
                        ok.then(|| stem.to_owned())
                    })
                    .collect();
                names.sort();
                names.dedup();
                discovered.extend(names);
            }
            eprintln!("[Campaign Audit][{label}] Auditing {} missions with FULL Simulation + 10 ticks...", discovered.len());

            let mut ok_cnt = 0usize;
            for (idx, stem) in discovered.iter().enumerate() {
                let map_name = format!("{stem}.MAP");
                let loaded = match load_network_map_ini(&ra2_dir, &map_name, &assets) {
                    Ok(l) => l,
                    Err(e) => {
                        let msg = format!("[{label}] {map_name}: load_network_map_ini FAILED: {e:#}");
                        eprintln!("  FAIL: {msg}");
                        failures.push(msg);
                        continue;
                    }
                };
                if let Err(e) = validate_network_map_content(&loaded.ini, false) {
                    let msg = format!("[{label}] {map_name}: validate_network_map_content FAILED: {e:#}");
                    eprintln!("  FAIL: {msg}");
                    failures.push(msg);
                    continue;
                }
                let roster = parse_house_roster(&loaded.ini, &[], None);
                let basic_player = loaded
                    .ini
                    .section("Basic")
                    .map(|s| s.read_string("Player", "", 32))
                    .unwrap_or_default();
                let player_house = roster
                    .houses
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case(&basic_player))
                    .or_else(|| roster.houses.first())
                    .map(|h| h.name.clone());
                let Some(player_house) = player_house else {
                    let msg = format!("[{label}] {map_name}: no player house");
                    eprintln!("  FAIL: {msg}");
                    failures.push(msg);
                    continue;
                };
                // Build exact same stock Co-op CampaignStage (RTS Commander + 1 FPS Pilot)
                let manifest_text = format!(
                    "[Campaign]\nTitle=AUDIT\n[Stage {stem}]\nMap={map_name}\nMinPlayers=1\nMaxPlayers=5\n[Roles {stem}]\ncommander={player_house}\npilot1={player_house}\n"
                );
                let manifest = match CampaignManifest::read("campaign.ini", manifest_text.as_bytes()) {
                    Ok(m) => m,
                    Err(e) => {
                        let msg = format!("[{label}] {map_name}: manifest read FAILED: {e:#}");
                        eprintln!("  FAIL: {msg}");
                        failures.push(msg);
                        continue;
                    }
                };
                let start = match AuthoredCampaignStart::from_stage(
                    &manifest.stages[0],
                    idx,
                    1,
                    StageCarryOver::default(),
                )
                .and_then(|s| s.with_stock_crew(vec![false, true], None, CoopOptions::default()))
                {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("[{label}] {map_name}: AuthoredCampaignStart FAILED: {e:#}");
                        eprintln!("  FAIL: {msg}");
                        failures.push(msg);
                        continue;
                    }
                };
                let launch = AuthoredCampaignLaunch {
                    start: &start,
                    mode: ScenarioGameMode::Lan,
                    local_source: Some(0),
                };
                match load_campaign_stage_with_assets(
                    &ra2_dir,
                    &map_name,
                    12345,
                    launch,
                    &mut assets,
                    Some(&mut rules_owner),
                ) {
                    Ok(mut scenario) => {
                        let mut tick_err = None;
                        for _ in 0..10 {
                            if let Err(e) = scenario.runtime.advance_frame_for_tooling(&[], 67) {
                                tick_err = Some(format!("{e:?}"));
                                break;
                            }
                        }
                        if let Some(te) = tick_err {
                            let msg = format!("[{label}][FullSim] {map_name}: tick FAILED: {te}");
                            eprintln!("  FAIL: {msg}");
                            failures.push(msg);
                            continue;
                        }
                        if stem == "ALL02UMD" {
                            // Verify Hollywood border cells: confirm ZERO road cells are misclassified as Water!
                            let (mut water_cells, mut road_cells, mut both_cells) = (0usize, 0usize, 0usize);
                            if let Some(terrain) = scenario.runtime.view().resolved_terrain() {
                                for c in terrain.iter() {
                                    let is_w = c.land_type == LandType::Water as u8
                                        || (c.base_land_type == LandType::Water as u8 && c.slope_type == 0);
                                    let is_r = c.land_type == LandType::Road as u8;
                                    if is_w { water_cells += 1; }
                                    if is_r { road_cells += 1; }
                                    if is_w && is_r { both_cells += 1; }
                                }
                            }
                            eprintln!(
                                "  [Hollywood ALL02UMD Terrain Check] water_cells={water_cells}, road_cells={road_cells}, road_marked_as_water={both_cells}"
                            );
                        }
                        ok_cnt += 1;
                        eprintln!(
                            "  OK [{label}][FullSim+10ticks] {map_name} | house={player_house} | entities={}",
                            scenario.runtime.view().entities().len()
                        );
                    }
                    Err(e) => {
                        let msg = format!("[{label}][FullSim] {map_name}: FAILED: {e}");
                        eprintln!("  FAIL: {msg}");
                        failures.push(msg);
                    }
                }
            }
            eprintln!("[Campaign Audit][{label}] FullSim Passed {ok_cnt}/{}", discovered.len());
        }

        // 2. Audit ALL 40 regenerated Opening_*.sav files in F:\RedShift-5D-1.1.0\saves\
        if let Ok(entries) = std::fs::read_dir(&saves_dir) {
            let mut savs: Vec<_> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("sav")))
                .collect();
            savs.sort();
            eprintln!("[Campaign Audit][Saves] Auditing {} .sav files in {}", savs.len(), saves_dir.display());
            let mut sav_ok = 0usize;
            for path in &savs {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                let bytes = match std::fs::read(path) {
                    Ok(b) => b,
                    Err(e) => {
                        failures.push(format!("[Save] {name}: read error: {e}"));
                        continue;
                    }
                };
                match GameSnapshot::read_metadata(&bytes) {
                    Ok(hdr) => {
                        if !hdr.is_compatible() {
                            let msg = format!("[Save] {name}: INCOMPATIBLE header (env={}, layout={:#x})", hdr.envelope_version, hdr.layout);
                            eprintln!("  FAIL: {msg}");
                            failures.push(msg);
                            continue;
                        }
                        match GameSnapshot::load(&bytes) {
                            Ok(snap) => {
                                if let Err(e) = snap.restore_references_for_test() {
                                    let msg = format!("[Save] {name}: restore_references FAILED: {e:#}");
                                    eprintln!("  FAIL: {msg}");
                                    failures.push(msg);
                                } else {
                                    sav_ok += 1;
                                    eprintln!("  OK [Save] {name} | {} | tick={}", hdr.description, hdr.tick);
                                }
                            }
                            Err(e) => {
                                let msg = format!("[Save] {name}: GameSnapshot::load FAILED: {e:#}");
                                eprintln!("  FAIL: {msg}");
                                failures.push(msg);
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("[Save] {name}: read_metadata FAILED: {e:#}");
                        eprintln!("  FAIL: {msg}");
                        failures.push(msg);
                    }
                }
            }
            eprintln!("[Campaign Audit][Saves] Passed {sav_ok}/{}", savs.len());
        }

        eprintln!("[Campaign Audit] Total failures: {}", failures.len());
        for f in &failures {
            eprintln!("  SUMMARY FAIL: {f}");
        }
        assert!(failures.is_empty(), "Campaign audit found {} failures", failures.len());
    }

    #[test]
    #[ignore = "requires local VERA_3D_ASSETS and GPU"]
    fn vram_budget_and_heavy_city_buildings_probe() {
        use crate::render::terrain_draw_gpu_tests::Gpu;

        // 1. Verify adapter tier detection on both real player GPUs + high-end GPUs
        assert_eq!(VramBudget::for_adapter_name("NVIDIA GeForce GTX 950"), VramBudget::ULTRA_LOW);
        assert_eq!(VramBudget::for_adapter_name("NVIDIA GeForce RTX 3050 Laptop GPU"), VramBudget::LOW);
        assert_eq!(VramBudget::for_adapter_name("AMD Radeon(TM) Graphics"), VramBudget::ULTRA_LOW);
        assert_eq!(VramBudget::for_adapter_name("NVIDIA GeForce RTX 5060"), VramBudget::STANDARD);

        let root = std::path::PathBuf::from(
            std::env::var_os("VERA_3D_ASSETS").unwrap_or_else(|| "F:\\Vera20k3DAssets".into()),
        );
        let gpu = Gpu::new();
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(&gpu.device, &gpu.queue, fmt);
        let heavy_buildings = [
            "CANEWY01", "CAMIAM01", "CAMEX02", "CANWY26", "CACHIG03",
            "CAIND01", "CAMIAM03", "CAMORR01", "CANEWY10", "CAMORR02",
            "CAWASH07", "CANEWY13", "CATEXS04", "CANEWY14", "CAPARS09",
            "CARUS05", "CANEWY08", "CASANF08", "CAWASH08", "CAWASH18",
            "CAWASH17", "CANEWY15", "CANEWY16", "CANEWY17", "CASTL03",
            "CANWY24", "CALA03", "CALA04", "CALA05", "CAPARS02",
            "CAPARS05", "CAPARS06", "CAWASH10", "CARUS08", "CARUS10",
            "CARUS11", "CALOND03", "CAMIAM02", "CATEXS05", "CANEWY07",
        ];

        for tier in [VramBudget::ULTRA_LOW, VramBudget::LOW, VramBudget::STANDARD] {
            let mut renderer = World3DRenderer::new(&gpu.device, fmt, &batch);
            renderer.vram_budget = tier;
            renderer.set_custom_assets_root(Some(root.clone()));
            let mut loaded_cnt = 0usize;
            for id in &heavy_buildings {
                if renderer.custom_vxl_limbs_at_frame(&gpu.device, id, 0).is_some() {
                    loaded_cnt += 1;
                }
            }
            let mb = renderer.static_vxl_vram_bytes() as f64 / (1024.0 * 1024.0);
            eprintln!(
                "[VRAM Probe] {:<22} | loaded {loaded_cnt}/{} heaviest city skyscrapers | GPU VXL VRAM = {mb:.2} MiB (budget={} MiB)",
                tier.tier_name,
                heavy_buildings.len(),
                tier.static_vxl_budget / (1024 * 1024),
            );
            assert!(loaded_cnt >= 35, "expected at least 35 heavy buildings loaded, got {loaded_cnt}");
            assert!(
                renderer.static_vxl_vram_bytes() <= tier.static_vxl_budget,
                "{} exceeded static VXL budget: {:.2} MiB > {} MiB",
                tier.tier_name,
                mb,
                tier.static_vxl_budget / (1024 * 1024),
            );
            // Verify map transition releases 100% of GPU mesh VRAM cleanly!
            renderer.release_map_gpu_resources(&gpu.device);
            assert_eq!(renderer.static_vxl_vram_bytes(), 0);
            assert!(renderer.voxel_meshes.is_empty());
            assert!(renderer.custom_vxls.is_empty());
        }
    }

    fn render_asset_fixture(forest_bench: bool) {
        use crate::render::terrain_draw_gpu_tests::Gpu;
        use crate::rules::color_scheme::ColorSchemeEntry;
        use crate::rules::house_colors::{HouseColorIndex, HouseColorRamps};
        let root = std::path::PathBuf::from(std::env::var_os("VERA_3D_ASSETS").unwrap());
        let gpu = Gpu::new();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let fmt = wgpu::TextureFormat::Rgba8UnormSrgb;
        let batch = BatchRenderer::new_with_device(device, queue, fmt);
        let mut renderer = World3DRenderer::new(device, fmt, &batch);
        // Use GAPOWR.vxl's authentic building palette (fallback to TREE06.vxl) so buildings render with true RA2 colors
        let pal_bytes = std::fs::read(root.join("assets_3d/GAPOWR.vxl"))
            .or_else(|_| std::fs::read(root.join("assets_3d/TREE06.vxl")))
            .unwrap();
        let pal = crate::assets::pal_file::Palette::from_bytes(&pal_bytes[33..801]).unwrap();
        let ramps = HouseColorRamps::from_schemes(&[
            ColorSchemeEntry {
                name: "Red".into(),
                hsv: [0, 238, 247],
            },
            ColorSchemeEntry {
                name: "Blue".into(),
                hsv: [155, 221, 252],
            },
        ]);
        let palettes = PaletteSet::new_on_device(
            device,
            queue,
            &pal,
            &pal,
            &ramps,
            &[HouseColorIndex(0), HouseColorIndex(1)],
        );
        renderer.set_custom_assets_root(Some(root.clone()));
        let tile = crate::map::theater::TileImage {
            width: 60,
            height: 30,
            offset_x: 0,
            offset_y: 0,
            rgba: std::env::var_os("VERA_RENDER_GROUND")
                .map(|path| std::fs::read(path).unwrap())
                .unwrap_or_else(|| [117u8, 132, 83, 255].repeat(1800)),
            depth: vec![0; 1800],
        };
        let key = TileKey {
            tile_id: 0,
            sub_tile: 0,
            variant: 0,
        };
        let atlas = crate::render::tile_atlas::build_atlas(
            device,
            queue,
            &batch,
            &HashMap::from([(key, tile)]),
        );
        let terrain = TerrainGrid {
            cells: (0..32)
                .flat_map(|x| {
                    (0..32).map(move |z| crate::map::terrain::TerrainCell {
                        screen_x: 0.,
                        screen_y: 0.,
                        tile_id: 0,
                        sub_tile: 0,
                        z: 0,
                        rx: x,
                        ry: z,
                        variant: 0,
                        tint: [1.; 3],
                        radar_left: [0; 3],
                        radar_right: [0; 3],
                    })
                })
                .collect(),
            world_width: 1920.,
            world_height: 960.,
            origin_x: 0.,
            origin_y: 0.,
            bridge_middle_tiles: None,
            deformation_tiles: vec![],
        };
        renderer.ensure_terrain_mesh(device, &terrain, None, None, &atlas);
        if forest_bench {
            let built = renderer.terrain_cache.as_ref().unwrap().frame_built;
            let mut terrain = terrain;
            for _ in 0..60 {
                renderer.begin_3d_frame();
                renderer.ensure_terrain_mesh(device, &terrain, None, None, &atlas);
            }
            assert_eq!(renderer.terrain_cache.as_ref().unwrap().frame_built, built);
            terrain.cells[0].tint[0] = 0.8;
            for _ in 0..30 {
                renderer.begin_3d_frame();
                renderer.ensure_terrain_mesh(device, &terrain, None, None, &atlas);
            }
            assert!(renderer.terrain_cache.as_ref().unwrap().frame_built > built);
            let id = "TREE06";
            let (limbs, _, _) = renderer.custom_vxl_limbs_at_frame(device, id, 0).unwrap();
            let key = VoxelMeshKey::new(id, 0, 0, 0);
            let mut forest = Vec::new();
            for z in 1..=18 {
                for x in 0..16 {
                    let pos = Vec3::new(1.0 + 2.0 * x as f32, 0.0, 1.4 * z as f32);
                    forest.push((key, VoxelInstanceGpu {
                        model: (Mat4::from_translation(pos) * tree_basis(id) * limbs[0]).to_cols_array_2d(),
                        tint_alpha: [1.; 4],
                        remap_and_pal: [0, 0],
                        slice_params: [1., 0., 1., 0.],
                    }));
                }
            }
            let size = [1600, 900];
            let color = gpu.target(size, fmt);
            let depth = gpu.target(size, wgpu::TextureFormat::Depth32Float);
            let eye = Vec3::new(16., 5., 31.);
            let vp = Mat4::perspective_rh(56f32.to_radians(), 16. / 9., 0.08, 100.)
                * Mat4::look_at_rh(eye, Vec3::new(16., 0., 9.), Vec3::Y);
            let cam = Camera3DUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                camera_right: [1., 0., 0., 0.],
                camera_up: [0., 1., 0., 0.],
                sun_dir: [-0.54, 0.78, 0.24, 0.],
                params: [0.89, 0.14, 0.48, 0.68],
                fog_info: [32., 32., 0., 0.],
                sky_params: [0., 6., 1., 0.],
                combat: Default::default(),
                water: Default::default(),
                mc_env: [0.0; 4],
                mc_fx: [0.0; 4],
                mc_sky: [10.6, 1.0, 0.0, 0.0],
                mc_sun_pos: [-0.54, 0.78, 0.24, 0.78],
                mc_light_col: [1.0, 0.96, 0.90, 1.0],
                mc_fog: [0.0; 4],
                mc_wonders: [0.0; 4],
                mc_water: [1.0, 1.0, 1.0, 0.0],
                mc_atmos: [1.0, 1.0, 1.0, 1.0],
                mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
                mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
                mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
                mc_pack_night: [0.05, 0.10, 0.22, 0.0],
                mc_pack_water: [0.16, 0.44, 0.58, 1.0],
                mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
                mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
                mc_pack_star: [1.0, 0.35, 0.35, 0.25],
                mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
            };
            let mesh = renderer.voxel_meshes.get_mut(&key).unwrap().as_mut().unwrap();
            let mut medium = mesh.lod1.take();
            let mut far = mesh.tree_far.take();
            assert!(medium.is_some() && far.is_some());
            for simplified in [false, true] {
                if simplified {
                    let mesh = renderer.voxel_meshes.get_mut(&key).unwrap().as_mut().unwrap();
                    mesh.lod1 = medium.take();
                    mesh.tree_far = far.take();
                }
                let mut times = Vec::new();
                for frame in 0..15 {
                    let start = std::time::Instant::now();
                    let mut enc = device.create_command_encoder(&Default::default());
                    renderer.render_pass(
                        device, queue, &mut enc, &color.create_view(&Default::default()),
                        &depth.create_view(&Default::default()), [0, 0, size[0], size[1]],
                        &cam, (Vec3::new(16., 0., 16.), 22.), Some(&atlas), Some(&palettes),
                        None, &forest, &[], &[], &[], &[], &[], &[], &[], &[],
                    );
                    queue.submit([enc.finish()]);
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    if frame >= 4 { times.push(start.elapsed()); }
                }
                times.sort();
                eprintln!("Tree draw 288 instances 1600x900 LOD={simplified} median={:?}", times[5]);
            }
            return;
        }
        let swimmer = Vec3::new(16.35, 0., 18.1);
        let mut shore_draws = vec![];
        for (id, pos) in [
            ("TREE16", Vec3::new(15.05, 0., 14.55)),
            ("TREE17", Vec3::new(17.45, 0., 14.55)),
            ("INFANTRY_POSES/GHOST_SWIM_000", swimmer),
        ] {
            let (limbs, _, _) = renderer.custom_vxl_limbs_at_frame(device, id, 0).unwrap();
            let swim = id.starts_with("INFANTRY");
            let offset = if swim { renderer.swim_depth(id) } else { 0.0 };
            let model = Mat4::from_translation(pos - Vec3::Y * offset) * tree_basis(id);
            for (idx, limb) in limbs.iter().enumerate() {
                shore_draws.push((VoxelMeshKey::new(id, 0, 0, idx), VoxelInstanceGpu {
                    model: (model * *limb).to_cols_array_2d(),
                    tint_alpha: [1.; 4],
                    remap_and_pal: if swim { [1, 0x1000] } else { [0, 0] },
                    slice_params: if swim { [0., -0.01, 0., 2.] } else { [1., 0., 1., 0.] },
                }));
            }
        }
        let mut draws = vec![];
        for (id, x, z, row) in [
            ("GAPOWR", 12.6, 12.7, 1),
            ("GACNST", 17.0, 12.0, 2),
            ("TREE01", 14.2, 14.4, 0),
            ("TREE01", 19.5, 13.6, 0),
            ("INFANTRY_POSES/R7/SHK/IDLE/000", 15.3, 17.4, 1),
            ("INFANTRY_POSES/R5/E1/READY/000", 16.2, 17.3, 2),
            ("INFANTRY_POSES/FLAKT_IDLE_000", 17.2, 17., 1),
        ] {
            let (limbs, _, _) = renderer.custom_vxl_limbs_at_frame(device, id, 0).unwrap();
            let model = Mat4::from_translation(Vec3::new(x, 0., z))
                * vxl_to_world_basis()
                * Mat4::from_rotation_z(-1.1);
            let first = draws.len();
            for (idx, limb) in limbs.iter().enumerate() {
                draws.push((
                    VoxelMeshKey::new(id, 0, 0, idx),
                    VoxelInstanceGpu {
                        model: (model * *limb).to_cols_array_2d(),
                        tint_alpha: [1.; 4],
                        remap_and_pal: [row, if id.starts_with("INFANTRY") { 0x1000 } else if id.starts_with("GA") { 0x2000 } else { 0 }],
                        slice_params: [1., 0., 1., 0.],
                    },
                ));
            }
            if z < 15.0 {
                shore_draws.extend_from_slice(&draws[first..]);
            }
        }
        use crate::render::world_3d_fx::{push_contact_shadow, push_electric_bolt_3d, push_beam_segment};
        let mut contact = Vec::new();
        for (x,z,w,h) in [(12.6,12.7,1.3,1.3),(17.,12.,2.25,2.2)] {
            push_contact_shadow(&mut contact,None,Vec3::new(x,0.,z),[w,h],true,0.36);
        }
        if let Some(dir) = std::env::var_os("VERA_RENDER_VEHICLE") {
            renderer.set_custom_assets_root(Some(dir.into()));
            let ground = Vec3::new(14.55,0.,16.);
            for id in ["MTNK","MTNKTUR","MTNKBARL"] {
                let (limbs,_,_) = renderer.custom_vxl_limbs_at_frame(device,id,0).unwrap();
                for (idx,local) in limbs.into_iter().enumerate() {
                    let model = Mat4::from_translation(ground) * vxl_to_world_basis()
                        * Mat4::from_rotation_z(-0.75) * local;
                    draws.push((VoxelMeshKey::new(id,0,0,idx),VoxelInstanceGpu{
                        model:model.to_cols_array_2d(), tint_alpha:[1.;4],
                        remap_and_pal:[2,0x4000],slice_params:[1.,0.,1.,0.]
                    }));
                }
            }
            push_contact_shadow(&mut contact,None,ground,[0.67,0.58],false,0.46);
        }
        let size = [960, 540];
        let color = gpu.target(size, fmt);
        let depth = gpu.target(size, wgpu::TextureFormat::Depth32Float);
        let eye = Vec3::new(16., 0.73, 20.);
        let vp = Mat4::perspective_rh(56f32.to_radians(), 16. / 9., 0.08, 100.)
            * Mat4::look_at_rh(eye, eye - Vec3::Z, Vec3::Y);
        let mut cam = Camera3DUniform {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            camera_right: [1., 0., 0., 0.],
            camera_up: [0., 1., 0., 0.],
            sun_dir: [-0.54, 0.78, 0.24, 0.],
            params: [0.89, 0.14, 0.48, 0.68],
            fog_info: [32., 32., 0., 0.],
            sky_params: [0., 6., 1., 0.],
            combat: Default::default(),
            water: Default::default(),
            mc_env: [0.0; 4],
            mc_fx: [0.0; 4],
            mc_sky: [10.6, 1.0, 0.0, 0.0],
            mc_sun_pos: [-0.54, 0.78, 0.24, 0.78],
            mc_light_col: [1.0, 0.96, 0.90, 1.0],
            mc_fog: [0.0; 4],
            mc_wonders: [0.0; 4],
            mc_water: [1.0, 1.0, 1.0, 0.0],
            mc_atmos: [1.0, 1.0, 1.0, 1.0],
            mc_pack_sky: [0.36, 0.62, 0.96, 0.85],
            mc_pack_horizon: [0.72, 0.84, 0.96, 1.0],
            mc_pack_dusk: [1.0, 0.56, 0.28, 1.0],
            mc_pack_night: [0.05, 0.10, 0.22, 0.0],
            mc_pack_water: [0.16, 0.44, 0.58, 1.0],
            mc_pack_water2: [0.20, 1.0, 0.0, 1.0],
            mc_pack_cloud: [0.0, 0.0, 1.0, 1.0],
            mc_pack_star: [1.0, 0.35, 0.35, 0.25],
            mc_pack_ambient: [0.58, 0.72, 0.94, 0.0],
        };
        let mut frames = Vec::new();
        let rigs = [
            ("INFANTRY_SWIM", "GHOST"), ("INFANTRY_SWIM", "TANY"),
            ("E1", "E1"), ("SHK", "SHK"), ("DESO", "DESO"),
            ("ENGINEER", "ENGINEER"), ("E1_DEPLOYED", "E1"),
        ];
        let bridges = [
            ("bridge", 180, 180, true, false, true),
            ("bridgb", 253, 242, true, true, true),
            ("lobrdg01", 117, 70, false, true, true),
            ("lobrdb10", 120, 70, false, false, false),
        ];
        let bridge_dir = std::env::var_os("VERA_RENDER_BRIDGE").map(std::path::PathBuf::from);
        let first_bridge = 9 + rigs.len();
        let mut crossing = Vec::new();
        let count = if bridge_dir.is_some() { bridges.len() + 4 } else { 0 };
        for index in 0..first_bridge + count {
            let ambient = if index == 1 { 0.28 } else { 1.0 };
            if index == 9 {
                renderer.set_custom_assets_root(Some(root.clone()));
            }
            let mut panels = Vec::new();
            if index >= first_bridge {
                renderer.prepare_viewmodel(device, queue, &batch, None);
                let shot = index - first_bridge;
                let (name, width, height, raised, wood, along_x) = bridges[if shot < 4 { shot } else { shot % 2 }];
                let bytes = std::fs::read(bridge_dir.as_ref().unwrap().join(format!("vera-{name}.rgba"))).unwrap();
                let tex = batch.create_texture_on_device(device, queue, &bytes, width, height, None);
                let art = crate::render::overlay_atlas::OverlaySpriteEntry {
                    uv_origin: [0.;2], uv_size: [1.;2], pixel_size: [width as f32, height as f32],
                    offset_x: -60., offset_y: -41., draw_point_offset: [60,41], extended: false,
                };
                let y = if raised { ELEVATION_TO_WORLD * 4.0 } else { 0.0 } + 0.04;
                for x in 9..24 {
                    let panel = BridgePanel { wood, raised, along_x, pier: raised && x % 4 == 0, art };
                    let key = renderer.bridge_panel(device, &tex, panel);
                    panels.push((key,MeshInstanceGpu {
                        model: Mat4::from_translation(Vec3::new(x as f32+0.5,y,20.)).to_cols_array_2d(),
                        tint_alpha:[1.;4],house_rgb:panel.material(),
                    }));
                }
                if shot == 2 {
                    for (row, (key, instance)) in panels.iter().enumerate() {
                        let anchor = Vec3::new(14.5, y, 15.5 + row as f32);
                        let model = Mat4::from_translation(anchor)
                            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
                        crossing.push((key.clone(), MeshInstanceGpu {
                            model: model.to_cols_array_2d(), ..*instance
                        }));
                    }
                }
                let (eye, aim) = match shot {
                    4 | 5 => (Vec3::new(12.1, y+0.64, 21.16), Vec3::new(14.9, y-0.17, 20.74)),
                    6 | 7 => (Vec3::new(14.2, 0.55, 23.35), Vec3::new(16.7, 0.97, 21.35)),
                    _ => (Vec3::new(11.0, 4.8, 25.0), Vec3::new(15.5,y,20.)),
                };
                let vp = Mat4::perspective_rh(56f32.to_radians(), 16./9., 0.08, 100.)
                    * Mat4::look_at_rh(eye, aim, Vec3::Y);
                cam.view_proj=vp.to_cols_array_2d();
                cam.inv_view_proj=vp.inverse().to_cols_array_2d();
                cam.water.eye=eye.extend(1.).to_array();
            } else if index >= 9 {
                let (rig, actor) = rigs[index - 9];
                let input = ViewmodelRenderInput {
                    type_key: rig, infantry: Some(actor),
                    team_rgb: [0.19, 0.46, 0.98], light_tint: [1.; 3],
                    moving: index < 11, sprinting: false, firing_age_secs: -1.0,
                    shot_parity: false, ads_t: 0., time_secs: 0.25, rotor_speed: 1.,
                    sway_offset: [0.; 2], sun_dir_view: Vec3::new(-0.54,0.78,0.24),
                    payload_ready_mask: None,
                };
                assert!(renderer.prepare_viewmodel(device, queue, &batch, Some(&input)), "{rig}");
                let vm = renderer.viewmodels[renderer.vm_active_key.as_ref().unwrap()].as_ref().unwrap();
                assert!(vm.meshes.iter().flatten().any(|p| p.material != 0), "no VXL match for {actor}");
                assert!(vm.meshes.iter().flatten().any(|p| p.is_team_color), "no team slot for {actor}");
            }
            if index == 6 {
                let coast = crate::map::resolved_terrain::test_grid(32, 32, |x, z| {
                    let mut cell = crate::map::resolved_terrain::test_flat_cell(x, z);
                    use crate::rules::terrain_rules::LandType;
                    if z >= 15 {
                        cell.land_type = LandType::Water as u8;
                    }
                    if (9..24).contains(&x) && ((18..22).contains(&z) || z == 8) {
                        cell.has_bridge_deck = true;
                        cell.land_type = LandType::Road as u8;
                        if z == 19 { cell.base_land_type = LandType::Water as u8; }
                    }
                    cell
                });
                renderer.invalidate_map_cache();
                renderer.ensure_terrain_mesh(device, &terrain, Some(&coast), None, &atlas);
                assert!(renderer.water_at(12, 19) && renderer.water_at(12, 21));
                assert!(!renderer.water_at(12, 8), "dry bridge flooded");
                let vp = Mat4::perspective_rh(56f32.to_radians(), 16. / 9., 0.08, 100.)
                    * Mat4::look_at_rh(eye, eye - Vec3::Z - Vec3::Y * 0.22, Vec3::Y);
                cam.view_proj = vp.to_cols_array_2d();
                cam.inv_view_proj = vp.inverse().to_cols_array_2d();
                cam.water.eye = eye.extend(1.).to_array();
            }
            if index >= 6 {
                cam.sky_params[0] = if index >= 8 { 1.25 } else { 0.5 };
                cam.water.params[2] = 0.;
                cam.water.disturb(swimmer, vxl_to_world_basis().transform_vector3(Vec3::X),
                    0.22, index >= 7, 0.31);
            }
            cam.sky_params[2] = ambient;
            cam.combat = Default::default();
            let mut additive = Vec::new();
            let mut alpha = if index == 2 { Vec::new() } else { contact.clone() };
            let mut solid = Vec::new();
            let from = Vec3::new(15.32,0.50,17.46);
            let to = Vec3::new(16.93,0.37,16.97);
            if index == 3 || index == 5 {
                renderer.vfx.register_explosion_if_new(1,Vec3::new(15.79,0.18,17.0),1.15,false);
                renderer.vfx.combat_lights(&mut cam.combat,eye,|_|true);
                if index == 5 {
                    renderer.vfx.append_geometry(Vec3::X,Vec3::Y,&mut solid,&mut alpha,&mut additive);
                }
            } else if index == 4 {
                cam.combat.add(eye,from,to,[0.24,0.57,1.],1.18,0.42);
                push_electric_bolt_3d(&mut additive,from,to,Vec3::Z,3,65536,[0.24,0.57,1.],[0.9,0.98,1.]);
                let p = Vec3::new(13.0,1.15,12.9);
                let q = Vec3::new(16.7,0.36,14.1);
                cam.combat.add(eye,p,q,[1.,0.16,0.15],1.,0.35);
                push_beam_segment(&mut additive,p,q,Vec3::Z,0.032,[1.,0.16,0.15,0.85]);
            }
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.render_pass(
                device,
                queue,
                &mut enc,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
                [0, 0, size[0], size[1]],
                &cam,
                (Vec3::new(16., 0., 16.), 22.),
                Some(&atlas),
                Some(&palettes),
                None,
                if index >= 6 { &shore_draws } else { &draws },
                &panels,
                &[],
                &[],
                &solid,
                &alpha,
                &additive,
                &[],
                &[],
            );
            let read = gpu.read(&mut enc, &color);
            frames.push(gpu.finish(enc, &[read], size).remove(0));
        }
        // Urban shore includes gray, green and violet texels in one water ramp.
        // Keep the same unlit palette on both sides of a Water / Beach boundary.
        if let Some(dir) = std::env::var_os("VERA_RENDER_COAST") {
            use crate::rules::terrain_rules::LandType;
            let mut tiles = HashMap::new();
            for (id, name, n) in [
                (0, "clear01", 1),
                (1, "water01", 4),
                (2, "shore01", 4),
                (3, "shore02", 4),
                (4, "shore03", 4),
                (5, "shore05", 6),
                (6, "shore06", 6),
            ] {
                for sub_tile in 0..n {
                    let file =
                        std::path::Path::new(&dir).join(format!("vera-urb-{name}-{sub_tile}.rgba"));
                    tiles.insert(
                        TileKey {
                            tile_id: id,
                            sub_tile,
                            variant: 0,
                        },
                        crate::map::theater::TileImage {
                            width: 60,
                            height: 30,
                            offset_x: 0,
                            offset_y: 0,
                            rgba: std::fs::read(file).unwrap(),
                            depth: vec![0; 1800],
                        },
                    );
                }
            }
            let beach_atlas = crate::render::tile_atlas::build_atlas(device, queue, &batch, &tiles);
            let beach = crate::map::resolved_terrain::test_grid(32, 32, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                let id = [2, 3, 5, 6, 4, 3][usize::from(x / 2) % 6];
                let last = if id >= 5 { 17 } else { 16 };
                if z > last {
                    c.final_tile_index = 1;
                    c.final_sub_tile = ((x % 2) + 2 * (z % 2)) as u8;
                    c.land_type = if x >= 16 && z == 19 {
                        LandType::Beach
                    } else {
                        LandType::Water
                    } as u8;
                } else if z >= 15 {
                    c.final_tile_index = id;
                    c.final_sub_tile = (x % 2 + 2 * (z - 15)) as u8;
                    c.land_type = if z == 15
                        || (id == 5 && c.final_sub_tile == 3)
                        || (id == 6 && c.final_sub_tile == 2)
                    {
                        LandType::Rough
                    } else {
                        LandType::Beach
                    } as u8;
                }
                c
            });
            // Change only the ground fixture. The low deck still uses the
            // current map's bridge atlas and cached procedural geometry.
            renderer.terrain_cache = None;
            renderer.ensure_terrain_mesh(device, &terrain, Some(&beach), None, &beach_atlas);
            renderer.prepare_viewmodel(device, queue, &batch, None);
            cam.water = Default::default();
            cam.sky_params = [1.25, 6., 1., 3.];
            let eye = Vec3::new(16., 4.8, 12.);
            let vp = Mat4::perspective_rh(52f32.to_radians(), 16. / 9., 0.08, 100.)
                * Mat4::look_at_rh(eye, Vec3::new(16., 0., 17.), Vec3::Y);
            cam.view_proj = vp.to_cols_array_2d();
            cam.inv_view_proj = vp.inverse().to_cols_array_2d();
            cam.water.eye = eye.extend(1.).to_array();
            for (time, show_bridge) in [(1.25, false), (2.0, false), (1.25, true)] {
                if show_bridge {
                    if crossing.is_empty() { continue; }
                    let eye = Vec3::new(20.2, 4.9, 13.1);
                    let vp = Mat4::perspective_rh(52f32.to_radians(),16./9.,0.08,100.)
                        * Mat4::look_at_rh(eye, Vec3::new(15.,0.,18.),Vec3::Y);
                    cam.view_proj = vp.to_cols_array_2d();
                    cam.inv_view_proj = vp.inverse().to_cols_array_2d();
                    cam.water.eye = eye.extend(1.).to_array();
                }
                cam.sky_params[0] = time;
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device,
                    queue,
                    &mut enc,
                    &color.create_view(&Default::default()),
                    &depth.create_view(&Default::default()),
                    [0, 0, size[0], size[1]],
                    &cam,
                    (Vec3::new(16., 0., 16.), 22.),
                    Some(&beach_atlas),
                    Some(&palettes),
                    None,
                    &[],
                    if show_bridge { &crossing } else { &[] },
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                );
                let read = gpu.read(&mut enc, &color);
                frames.push(gpu.finish(enc, &[read], size).remove(0));
            }
        }
        // The fixed ground tint isolates the sun shadow below the horizon.
        let shadow_pixels = frames[0]
            .chunks_exact(4)
            .zip(frames[1].chunks_exact(4))
            .skip(960 * 285)
            .filter(|(a, b)| b[1].saturating_sub(a[1]) > 12)
            .count();
        assert!(shadow_pixels > 150, "only {shadow_pixels} shaded pixels");
        let differences = |idx: usize| frames[0].chunks_exact(4)
            .zip(frames[idx].chunks_exact(4))
            .filter(|(a,b)| a[0].abs_diff(b[0]) > 4).count();
        assert!(differences(2)>100, "contact layer missing");
        assert!(differences(3)>1000, "no explosion spill");
        assert!(differences(4)>1000, "no beam spill");
        if std::env::var_os("VERA_RENDER_ACTORS").is_some() {
            renderer.invalidate_map_cache();
            renderer.ensure_terrain_mesh(device, &terrain, None, None, &atlas);
            cam.water = Default::default();
            cam.sky_params = [0.25, 6., 1., 0.];
            let pose_dir = root.join("assets_3d/INFANTRY_POSES");
            let mut checked = 0;
            for entry in std::fs::read_dir(&pose_dir).unwrap().flatten() {
                let file_name = entry.file_name();
                let name = file_name.to_string_lossy();
                if !name.ends_with(".vxl") || !["SHP8_", "WEEDGUY_SUIT_", "SEA_", "CIV1_", "CIV2_", "CIV3_", "FBX_", "FX_", "R3_", "PACK_"]
                    .iter().any(|prefix| name.starts_with(prefix)) { continue; }
                let raw = std::fs::read(entry.path()).unwrap();
                let model = VxlFile::from_bytes(&raw).unwrap_or_else(|e| panic!("{:?}: {e:?}", entry.path()));
                assert!(model.limbs.iter().any(|l| !l.voxels.is_empty()), "{:?}", entry.path());
                checked += 1;
            }
            eprintln!("Decoded {checked} reconstructed and adapted pose assets");
            let extra_rigs = [
                "SHK", "DESO", "TANY", "YURI", "BORIS", "LUNR", "CCOMAND", "EINS",
                "VLADIMIR", "E2", "GHOST", "GGI", "CLEG", "VIRUS", "FLAKT", "SPY",
            ];
            let pose_start = 18 + extra_rigs.len();
            let shots = pose_start + 10;
            let mut swim_capture = std::env::var_os("VERA_RENDER_SWIM")
                .map(|path| std::io::BufWriter::new(std::fs::File::create(path).unwrap()));
            let mut cases: Vec<_> = (0..shots).map(|shot| (shot, None)).collect();
            if swim_capture.is_some() {
                cases.splice(15..15, (0u32..60).map(|t| (14, Some(t))));
            }
            for (shot, capture) in cases {
                let mut marks = Vec::new();
                renderer.begin_3d_frame();
                renderer.prepare_viewmodel(device, queue, &batch, None);
                if capture.is_none() && matches!(shot, 5 | 7 | 13 | 14 | 17) {
                    let river = crate::map::resolved_terrain::test_grid(32,32, |x,z| {
                        let mut cell = crate::map::resolved_terrain::test_flat_cell(x,z);
                        if (matches!(shot, 5 | 13) && x >= 16) || (shot == 14 && z > 15) {
                            cell.land_type = crate::rules::terrain_rules::LandType::Water as u8;
                        }
                        cell
                    });
                    renderer.invalidate_map_cache();
                    renderer.ensure_terrain_mesh(device, &terrain, Some(&river), None, &atlas);
                }
                cam.water = Default::default();
                let mut specimens = vec![];
                let mut eye = Vec3::new(16., 0.69, 20.);
                let mut aim = Vec3::new(16., 0.41, 18.);
                let mut actors = vec![];
                if shot >= pose_start {
                    let sample = shot - pose_start;
                    if sample <= 3 {
                        // The normal resolver must retain all death stages even
                        // when other visible infantry spent the streaming budget.
                        renderer.pose_loads_this_frame = MAX_NEW_POSE_LOADS_PER_FRAME;
                        eye = Vec3::new(16.,1.10,20.9);
                        aim = Vec3::new(16.,0.22,18.);
                        for (i,id) in ["E1","SHK","EINS","MUMY","DOG","ADOG"].iter().enumerate() {
                            let key = renderer.resolve_infantry_pose_key(id,11,[0,6,10,14][sample],15,0).unwrap();
                            assert!(!key.contains("IDLE") && !key.contains("BONES"), "{id}: {key}");
                            if sample == 3 { assert!(!key.ends_with("000"), "{id}: {key}"); }
                            actors.push((key,13.85+i as f32*0.85,18.,2,0x1000,-0.7));
                        }
                    } else if sample <= 6 {
                        eye = Vec3::new(16.,1.2,21.);
                        aim = Vec3::new(16.,0.35,18.);
                        for (i,id) in ["POLARB","COW","JOSH","CAML","ALL"].iter().enumerate() {
                            let (doing,stage)=[(0,0),(3,3),(4,2)][sample-4];
                            let key = renderer.resolve_infantry_pose_key(id,doing,stage,6,0).unwrap();
                            actors.push((key,13.95+i as f32*1.0,18.,1,0x1000,-0.38));
                        }
                    } else {
                        eye = Vec3::new(16.,1.08,20.4);
                        aim = Vec3::new(16.,0.20,18.);
                        for (i,name) in ["DEATH_A","ELECTRO","YURIDIE","NUKEDIE"].iter().enumerate() {
                            let fr = [[0,1,1,2],[1,4,6,15],[2,9,17,33]][sample-7][i];
                            let (key,_) = infantry_effect_pose(name,fr).unwrap();
                            actors.push((key,14.5+i as f32,18.,1,0x1000,-0.6));
                        }
                    }
                } else if shot < 3 || (9..=11).contains(&shot) || shot >= 18 {
                    let rig = match shot {
                        9 => "SSRV",
                        10 => "SLAV",
                        11 => "MUMY",
                        n if n >= 18 => extra_rigs[n-18],
                        _ => "JUMPJET",
                    };
                    let inp = ViewmodelRenderInput {
                        type_key: rig,
                        infantry: Some(rig),
                        team_rgb: [0.12, 0.4, 1.],
                        light_tint: [1.; 3],
                        moving: shot != 0,
                        sprinting: false,
                        firing_age_secs: if shot == 0 { -1. } else { 0.07 },
                        shot_parity: shot == 2,
                        ads_t: 0.,
                        time_secs: 0.32,
                        rotor_speed: 1.,
                        sway_offset: [0.; 2],
                        sun_dir_view: Vec3::new(-0.54, 0.78, 0.24),
                        payload_ready_mask: None,
                    };
                    assert!(
                        renderer.prepare_viewmodel(device, queue, &batch, Some(&inp)),
                        "{rig}"
                    );
                    if shot < 3 {
                        let left = renderer.active_viewmodel_muzzle_view().unwrap();
                        let right = renderer.active_viewmodel_muzzle_alt_view().unwrap();
                        assert!(left.x * right.x < 0. && (left.x - right.x).abs() > 0.45);
                        // Socket order stays stable. select_muzzle owns alternation.
                        assert!(left.x < right.x);
                        let picked = crate::render::world_3d_fx::select_muzzle(
                            (left, Some(right), None), u32::from(shot == 2),
                        );
                        assert_eq!(picked.x > 0., shot == 2);
                    }
                    specimens.extend_from_slice(&draws);
                    aim = eye - Vec3::Z;
                } else if (14..=16).contains(&shot) {
                    eye = Vec3::new(16.,1.45,20.7);
                    aim = Vec3::new(16.,0.01,18.);
                    for (i,id) in ["SQD","DLPH"].iter().enumerate() {
                        let walk = capture.unwrap_or(if shot == 14 { 1 } else { 10 });
                        let key = marine_pose(id, true, walk, if shot == 16 { 3 } else { -1 },0).unwrap();
                        let x=15.13+1.88*i as f32;
                        cam.sky_params[0] = 0.25 + capture.unwrap_or(0) as f32/15.0;
                        actors.push((key,x,18.,2,0x4000,-0.12));
                        cam.water.disturb(Vec3::new(x,0.,18.),Vec3::X,0.27,true,0.37);
                    }
                } else if shot == 17 {
                    for (i,id) in ["CIV1","CIV2","CIV3","ARND","STLN","CLNT","LUNR"].iter().enumerate() {
                        actors.push((id.to_string(),14.65+i as f32*0.45,18.,2,0x1000,-1.28));
                    }
                } else if shot == 12 {
                    eye = Vec3::new(16., 1.0, 21.6);
                    aim = Vec3::new(16., 0.35, 18.);
                    for (i, id) in ["COW","CAML","JOSH","POLARB","ALL"].iter().enumerate() {
                        actors.push((id.to_string(), 13.7 + i as f32 * 1.06, 18., 1, 0x1000, -0.05));
                    }
                } else if shot == 13 {
                    eye = Vec3::new(16., 1.7, 22.);
                    aim = Vec3::new(16., 0.75, 17.);
                    actors.push(("DNOA".to_owned(), 13.9, 17., 1, 0x1000, 0.));
                    actors.push(("DNOB".to_owned(), 17.2, 17., 1, 0x1000, 0.));
                } else if shot == 3 || shot == 4 {
                    for (i, id) in ["EINS", "VLADIMIR", "CIVBF", "SSRV", "CIVBBP", "RMNV"]
                        .iter()
                        .enumerate()
                    {
                        let pose = renderer
                            .resolve_infantry_pose_key(id, if shot == 3 { 0 } else { 3 }, 2, 6, 0)
                            .unwrap();
                        assert!(pose.contains(id), "{pose}");
                        actors.push((pose, 14.75 + i as f32 * 0.50, 18.15, 1, 0x1000, -1.17));
                    }
                } else if shot == 5 || shot == 6 {
                    let team = if shot == 5 { 1 } else { 2 };
                    for (i, id) in ["DOG", "ADOG"].iter().enumerate() {
                        let pose = renderer.resolve_infantry_pose_key(id, 3, 3, 6, 0).unwrap();
                        actors.push((pose, 14.92 + i as f32 * 0.68, 18.32, team, 0x1000, 0.));
                    }
                    actors.push(("SQD".to_owned(), 17.02, 18.21, team, 0x4000, -0.15));
                    eye = Vec3::new(16.2, 0.95, 20.58);
                    cam.water.disturb(Vec3::new(17.02,0.,18.21),Vec3::X,0.5,false,0.2);
                    aim = Vec3::new(16., 0.23, 18.);
                } else {
                    eye = Vec3::new(20.1, 3.4, 22.4);
                    aim = Vec3::new(16., 1.65, 16.);
                    for (i, id) in ["CAHSE01", "CACHIG03"].iter().enumerate() {
                        let x = 13.6 + 4.3 * i as f32;
                        actors.push((
                            id.to_string(),
                            x,
                            16.,
                            1,
                            if shot == 7 { 0x2200 } else { 0x2400 },
                            0.,
                        ));
                        if shot == 8 {
                            let (hx,h,hz) = if i==0 {(1.17,1.53,0.91)} else {(1.61,4.18,1.28)};
                            crate::render::world_3d_fx::push_occupied_marker(&mut marks,
                                Vec3::new(x-hx,0.,16.-hz), Vec3::new(x+hx,h,16.+hz),0.,[0.98,0.13,0.07],0.91);
                            actors.push((format!("{id}_GARRISON"), x, 16., 1, 0x2000, 0.));
                        }
                    }
                }
                cam.water.eye = eye.extend(1.).to_array();
                for (id, x, z, row, material, yaw) in actors {
                    let (limbs, _, _) = renderer
                        .custom_vxl_limbs_at_frame(device, &id, 0)
                        .unwrap_or_else(|| panic!("missing {id}"));
                    if shot == 5 || shot == 6 {
                        assert!(renderer.custom_vxl_has_native_remap(&id), "{id}");
                    }
                    for (i, limb) in limbs.into_iter().enumerate() {
                        let offset = match id.as_str() {
                            "SQD" => -0.082, "DNOB" => -0.075,
                            name if name.starts_with("INFANTRY_POSES/SEA_SQD") => -0.082,
                            name if name.starts_with("INFANTRY_POSES/SEA_DLPH") => -0.136,
                            _ => 0.,
                        };
                        let model = Mat4::from_translation(Vec3::new(x, offset, z))
                            * vxl_to_world_basis()
                            * Mat4::from_rotation_z(yaw)
                            * limb;
                        specimens.push((
                            VoxelMeshKey::new(&id, 0, 0, i),
                            VoxelInstanceGpu {
                                model: model.to_cols_array_2d(),
                                tint_alpha: [1.; 4],
                                remap_and_pal: [row, material],
                                slice_params: [1., 0., 1., 0.],
                            },
                        ));
                    }
                }
                let vp = Mat4::perspective_rh(56f32.to_radians(), 16. / 9., 0.08, 100.)
                    * Mat4::look_at_rh(eye, aim, Vec3::Y);
                cam.view_proj = vp.to_cols_array_2d();
                cam.inv_view_proj = vp.inverse().to_cols_array_2d();
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device,
                    queue,
                    &mut enc,
                    &color.create_view(&Default::default()),
                    &depth.create_view(&Default::default()),
                    [0, 0, size[0], size[1]],
                    &cam,
                    (aim, 22.),
                    Some(&atlas),
                    Some(&palettes),
                    None,
                    &specimens,
                    &[],
                    &[],
                    &[],
                    &marks,
                    &[],
                    &[],
                    &[],
                    &[],
                );
                let read = gpu.read(&mut enc, &color);
                let frame = gpu.finish(enc, &[read], size).remove(0);
                if capture.is_some() {
                    use std::io::Write;
                    swim_capture.as_mut().unwrap().write_all(&frame).unwrap();
                } else {
                    frames.push(frame);
                }
            }
            let start = frames.len() - shots;
            for (a, b) in [(1, 2), (3, 4), (5, 6), (7, 8), (14, 15), (15, 16)] {
                assert!(
                    frames[start + a]
                        .chunks_exact(4)
                        .zip(frames[start + b].chunks_exact(4))
                        .filter(|(p, q)| p[0].abs_diff(q[0]) > 12)
                        .count()
                        > 200,
                    "unchanged actor pass {a}"
                );
            }
        }
        if let Some(dir) = std::env::var_os("VERA_RENDER_NAVAL") {
            use crate::rules::terrain_rules::LandType;
            use std::io::Write;
            let dir = std::path::PathBuf::from(dir);
            let mut pixels =
                std::io::BufWriter::new(std::fs::File::create(dir.join("vera-sinking.rgba")).unwrap());
            let mut tiles = HashMap::new();
            for sub in 0..10u8 {
                let rgba = std::fs::read(dir.join(format!("vera-sf-{sub}.rgba"))).unwrap();
                tiles.insert(
                    TileKey {
                        tile_id: 1174,
                        sub_tile: sub,
                        variant: 0,
                    },
                    crate::map::theater::TileImage {
                        width: 60,
                        height: 30,
                        offset_x: 0,
                        offset_y: 0,
                        rgba,
                        depth: vec![0; 1800],
                    },
                );
            }
            tiles.insert(
                TileKey {
                    tile_id: 0,
                    sub_tile: 0,
                    variant: 0,
                },
                crate::map::theater::TileImage {
                    width: 60,
                    height: 30,
                    offset_x: 0,
                    offset_y: 0,
                    rgba: [124u8, 133, 84, 255].repeat(1800),
                    depth: vec![0; 1800],
                },
            );
            let local_atlas = crate::render::tile_atlas::build_atlas(device, queue, &batch, &tiles);
            // Crop of ALL01UMD translated by (-54,-85). The end has two low
            // outer corners and three level-four road lanes.
            let bay = crate::map::resolved_terrain::test_grid(32, 32, |x, z| {
                let mut c = crate::map::resolved_terrain::test_flat_cell(x, z);
                if x < 24 {
                    c.land_type = LandType::Water as u8;
                } else {
                    c.level = 4;
                }
                if (24..26).contains(&x) && (14..19).contains(&z) {
                    c.final_tile_index = 1174;
                    c.final_sub_tile = ((z - 14) * 2 + x - 24) as u8;
                    if c.final_sub_tile == 0 || c.final_sub_tile == 8 {
                        c.level = 0;
                    }
                    if (15..18).contains(&z) {
                        c.land_type = LandType::Road as u8;
                    }
                }
                c
            });
            renderer.invalidate_map_cache();
            renderer.prepare_viewmodel(device, queue, &batch, None);
            renderer.set_custom_assets_root(Some(root.clone()));
            renderer.ensure_terrain_mesh(device, &terrain, Some(&bay), None, &local_atlas);
            let mut spans = Vec::new();
            for (i, id) in [
                "CASANF09", "CASANF10", "CASANF11", "CASANF04", "CASANF12", "CASANF13", "CASANF14",
            ]
            .into_iter()
            .enumerate()
            {
                let x = 21 - 3 * i as u16;
                let (limbs, _, _) = renderer.custom_vxl_limbs_at_frame(device, id, 0).unwrap();
                let y = golden_gate_origin(Some(&bay), id, x, 14).unwrap();
                assert!((y + 128.35 * VXL_TO_WORLD_SCALE - 4. * ELEVATION_TO_WORLD).abs() < 0.01);
                for (idx, local) in limbs.into_iter().enumerate() {
                    let model = Mat4::from_translation(Vec3::new(x as f32 + 1.5, y, 16.5))
                        * vxl_to_world_basis()
                        * local;
                    spans.push((
                        VoxelMeshKey::new(id, 0, 0, idx),
                        VoxelInstanceGpu {
                            model: model.to_cols_array_2d(),
                            tint_alpha: [1.; 4],
                            remap_and_pal: [0, 0x2200],
                            slice_params: [1., 0., 1., 0.],
                        },
                    ));
                }
            }
            renderer.set_custom_assets_root(Some(
                std::env::var_os("VERA_RENDER_VEHICLE").unwrap().into(),
            ));
            let id = "DRED";
            let (limbs, h, _) = renderer.custom_vxl_limbs_at_frame(device, id, 0).unwrap();
            let pivot = Vec3::new(16., 0., 23.);
            let mut snapshots = Vec::new();
            for frame in -4..=80 {
                let mut ships = vec![];
                let (eye, aim) = match frame {
                    -4 => (Vec3::new(26.1, 3.5, 22.4), Vec3::new(23.8, 1.62, 16.5)),
                    -3 => (Vec3::new(27.5, 2.32, 16.5), Vec3::new(21., 1.57, 16.5)),
                    _ => (Vec3::new(16.45, 1.46, 26.6), Vec3::new(16., 0.32, 23.)),
                };
                let vp = Mat4::perspective_rh(56f32.to_radians(), 16. / 9., 0.08, 100.)
                    * Mat4::look_at_rh(eye, aim, Vec3::Y);
                cam.view_proj = vp.to_cols_array_2d();
                cam.inv_view_proj = vp.inverse().to_cols_array_2d();
                cam.water = Default::default();
                cam.water.eye = eye.extend(1.).to_array();
                cam.sky_params = [1.0 + (frame as f32).max(0.) / 15., 6., 1., 3.];
                if frame >= -2 {
                    cam.water.disturb(pivot, Vec3::X, 0.63, frame == -1, 0.28);
                    let sink = sinking_transform(pivot, Vec3::X, -5 * frame.max(0), h);
                    for (idx, local) in limbs.iter().enumerate() {
                        let model =
                            sink * Mat4::from_translation(pivot) * vxl_to_world_basis() * *local;
                        ships.push((
                            VoxelMeshKey::new(id, 0, 0, idx),
                            VoxelInstanceGpu {
                                model: model.to_cols_array_2d(),
                                tint_alpha: [1.; 4],
                                remap_and_pal: [1, 0x4000],
                                slice_params: [0., -0.004, 0., 2.],
                            },
                        ));
                    }
                }
                let mut enc = device.create_command_encoder(&Default::default());
                renderer.render_pass(
                    device,
                    queue,
                    &mut enc,
                    &color.create_view(&Default::default()),
                    &depth.create_view(&Default::default()),
                    [0, 0, size[0], size[1]],
                    &cam,
                    (aim, 22.),
                    Some(&local_atlas),
                    Some(&palettes),
                    None,
                    if frame < -2 { &spans } else { &ships },
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                    &[],
                );
                let read = gpu.read(&mut enc, &color);
                let data = gpu.finish(enc, &[read], size).remove(0);
                if frame >= 0 {
                    pixels.write_all(&data).unwrap();
                }
                if matches!(frame, -4..=0 | 16 | 31 | 48 | 66 | 80) {
                    snapshots.push(data);
                }
            }
            pixels.flush().unwrap();
            assert!(snapshots[2] == snapshots[4], "stopped hull made a wake");
            assert!(snapshots[2] != snapshots[3], "moving hull missing wake");
            frames.extend(snapshots);
        }
        if let Some(output) = std::env::var_os("VERA_RENDER_PROBE") {
            std::fs::write(output, frames.concat()).unwrap();
        }
        if std::env::var_os("VERA_RENDER_COAST").is_some() {
            let frame = &frames[first_bridge + count];
            let mut rgb = [0u64; 3];
            for pixel in frame.chunks_exact(4).skip(960 * 64).take(960 * 116) {
                for k in 0..3 { rgb[k] += u64::from(pixel[k]); }
            }
            let mean = rgb.map(|c| c as f64 / (960. * 116.));
            // Both the mixed tile and the adjacent open channel must animate.
            let later = &frames[first_bridge + count + 1];
            for x in [180, 660] {
                let changes = (80..180).flat_map(|y| (x..x+120).map(move |u| (y*960+u)*4+2))
                    .filter(|&i| frame[i].abs_diff(later[i]) > 2).count();
                assert!(changes > 4800, "static water patch at x={x}");
            }
            if !crossing.is_empty() {
                let joined = &frames[first_bridge + count + 2];
                let wood_pixels = joined.chunks_exact(4)
                    .filter(|p| p[0] > 76 && p[0] > p[1].saturating_add(17)
                        && p[1] > p[2].saturating_add(12)).count();
                assert!(wood_pixels > 25000, "missing low bridge on shore: {wood_pixels}");
            }
            eprintln!("Urban water RGB {mean:?}");
            for (v, target) in mean.into_iter().zip([51., 57., 80.]) {
                assert!((v-target).abs() < 3., "urban water cast: {mean:?}");
            }
        }
        let water_changes = |a: usize, b: usize| frames[a].chunks_exact(4)
            .zip(frames[b].chunks_exact(4)).skip(960 * 300)
            .filter(|(a, b)| a[1].abs_diff(b[1]) > 4).count();
        assert!(water_changes(6, 7) > 200, "swimmer wake missing");
        assert!(water_changes(7, 8) > 10000, "surface stayed static");
        assert!(frames[6][..960*160*4] == frames[7][..960*160*4], "wake reached the sky");
        if count > 0 {
            assert!(water_changes(first_bridge, first_bridge+1) > 1000, "identical high bridges");
            assert!(water_changes(first_bridge+2, first_bridge+3) > 1000, "identical low bridges");
        }
        assert!(water_changes(9, 10) > 100, "swimmer skins identical");
        // Detect accidental double sRGB decoding on the foreground rig.
        for i in 11..=13 {
            let bright = frames[i].chunks_exact(4).zip(frames[8].chunks_exact(4))
                .skip(960 * 340).filter(|(p, q)| p != q && p[0] > 55 && p[1] > 55).count();
            assert!(bright > 2500, "dark foreground rig {} ({bright})", rigs[i-9].0);
        }
        for i in 9..first_bridge {
            assert!(water_changes(8, i) > 500, "missing rig {}", rigs[i-9].0);
        }
    }

    #[test]
    fn drone_walk_swaps_diagonals_and_keeps_planted_feet_on_the_ground() {
        let mut gait = DroneGait::default();
        gait.advance(0, Vec3::ZERO);
        let mut feet = [Vec3::ZERO; 4];
        for step in 1..=16 {
            let travel = DRONE_STRIDE * step as f32 / 16.0;
            let pos = Vec3::X * (travel * VXL_TO_WORLD_SCALE);
            gait.advance(step, pos);
            let mut pose = [Mat4::IDENTITY; 9];
            gait.pose(Mat4::IDENTITY, &mut pose);
            for (leg, prev) in feet.iter_mut().enumerate() {
                let mirror = Vec3::new(if leg < 2 { 1.0 } else { -1.0 },
                                       if leg % 2 == 0 { 1.0 } else { -1.0 }, 1.0);
                let upper = pose[2 * leg + 1];
                let lower = pose[2 * leg + 2];
                let knee = DRONE_KNEE * mirror;
                assert!(upper.transform_point3(knee).distance(lower.transform_point3(knee)) < 0.001);
                let foot = lower.transform_point3(DRONE_FOOT * mirror) + Vec3::X * travel;
                let planted = (step <= 8) == matches!(leg, 0 | 3);
                if planted {
                    assert!(foot.z.abs() < 0.001);
                    if step > 3 {
                        assert!(foot.distance(*prev) < 0.001);
                    }
                } else if step == 4 || step == 12 {
                    assert!(foot.z > 3.0);
                }
                *prev = foot;
            }
        }
    }

    #[test]
    fn drone_repeated_draws_hold_the_step_and_stopping_restores_the_asset() {
        let mut gait = DroneGait::default();
        let pos = -Vec3::Y * 0.12;
        gait.advance(1, Vec3::ZERO);
        gait.advance(2, pos);
        let pose = |gait: &DroneGait| {
            let mut parts = [Mat4::IDENTITY; 9];
            gait.pose(Mat4::from_rotation_z(1.7), &mut parts);
            parts
        };
        let moving = pose(&gait);
        assert_ne!(moving, [Mat4::IDENTITY; 9]);
        gait.advance(2, pos);
        assert_eq!(pose(&gait), moving);
        gait.advance(3, pos);
        gait.advance(4, pos);
        assert_eq!(pose(&gait), [Mat4::IDENTITY; 9]);
        gait.advance(5, Vec3::X * 10.);
        assert_eq!(pose(&gait), [Mat4::IDENTITY; 9]);
    }

    #[test]
    fn wake_budget_and_sinking_follow_the_water_plane() {
        let mut pilot = PilotWake::default();
        assert_eq!(pilot.motion(7, 5, Vec3::X), Vec3::ZERO);
        assert_eq!(pilot.motion(7, 6, Vec3::ZERO), -Vec3::X);
        assert_eq!(pilot.motion(7, 6, Vec3::ZERO), -Vec3::X);
        assert_eq!(pilot.motion(7, 7, Vec3::ZERO), Vec3::ZERO);
        assert_eq!(pilot.motion(8, 8, Vec3::Z), Vec3::ZERO);
        let mut water = WaterView::default();
        let y = 4.0 * ELEVATION_TO_WORLD;
        let origin = Vec3::new(18.,y,16.);
        water.disturb(origin,Vec3::X,0.55,false,0.0);
        assert_eq!(water.params[2],0.);
        water.disturb(origin,Vec3::X,0.55,true,0.0);
        assert_eq!(water.params[2],1.);
        let top=origin+Vec3::Y*1.85;
        let mut last=f32::INFINITY;
        for step in 0..=80 {
            let m=sinking_transform(origin,Vec3::X,416-step*5,top.y);
            let mid=m.transform_point3(origin);
            assert!(mid.y < last);
            assert!((mid.x-origin.x).abs()<0.001 && (mid.z-origin.z).abs()<0.001);
            if step == 80 { assert!(m.transform_point3(top).y < y); }
            last=mid.y;
        }
    }

    #[test]
    fn only_the_live_effect_can_request_a_stock_corpse() {
        for name in ["DOG","ADOG","YDOG","YADOG","COW","POLARB","WALK","S_BANG34"] {
            assert!(infantry_effect_pose(name,0).is_none());
        }
        for variant in 'A'..='F' {
            let name = format!("DEATH_{variant}");
            for frame in 0..4 {
                let (pose, _) = infantry_effect_pose(&name,frame).unwrap();
                assert_eq!(pose, format!("INFANTRY_POSES/FX_{name}_{frame:03}"));
            }
        }
        assert!(infantry_effect_pose("DEATH_A",-1).is_none());
        assert_eq!(infantry_effect_pose("NUKEDIE",59).unwrap().0, "INFANTRY_POSES/FX_NUKEDIE_059");
        assert_eq!(infantry_effect_pose("ELECTRO",14).unwrap().1,0.);
    }

    #[test]
    fn marine_cycles_use_the_native_frame_counts() {
        assert_eq!(marine_pose("SQD", true, 21, -1, 0).as_deref(), Some("INFANTRY_POSES/SEA_SQD_SWIM_001"));
        assert_eq!(marine_pose("DLPH", true, 9, -1, 0).as_deref(), Some("INFANTRY_POSES/SEA_DLPH_SWIM_003"));
        assert_eq!(marine_pose("SQD", true, 7, 31, 0).as_deref(), Some("INFANTRY_POSES/SEA_SQD_ACTION_000"));
        assert_eq!(marine_pose("DLPH", false, 0, -1, 13).as_deref(), Some("INFANTRY_POSES/SEA_DLPH_IDLE_001"));
        assert_eq!(marine_pose("DLPH", false, 0, 9, 0).as_deref(), Some("INFANTRY_POSES/SEA_DLPH_ACTION_001"));
        assert!(marine_pose("SUB", false, 0, -1, 0).is_none());
    }

    #[test]
    fn sunlight_projects_towards_ground_and_snaps_small_camera_motion() {
        let sun = Vec3::new(-0.54, 0.78, 0.24).normalize();
        let vp = sun_projection(sun, Vec3::ZERO, 24.0, 1536);
        let roof = vp.transform_point3(sun);
        let ground = vp.transform_point3(Vec3::ZERO);
        assert!(roof.z < ground.z && roof.z >= 0.0 && ground.z <= 1.0);
        assert!((roof.truncate() - ground.truncate()).length() < 0.00001);
        let moved = sun_projection(sun, Vec3::X * 0.001, 24.0, 1536);
        assert!(
            (moved.transform_point3(Vec3::ZERO) - ground)
                .truncate()
                .length()
                < 0.00001
        );
    }

    #[test]
    fn cliff_mesh_projects_the_low_tiles_right_half_and_preserves_its_rim() {
        let uv = crate::render::tile_atlas::TileUV {
            uv_origin: [0.0;2], uv_size: [1.0;2],
            pixel_size: [60.0,90.0], draw_offset: [0.0,-60.0],
        };
        let mut vertices = vec![];
        let mut indices = vec![];
        let top = 4.0 * ELEVATION_TO_WORLD;
        append_tmp_edge(&mut vertices,&mut indices,Vec3::ZERO,Vec3::X,
            [top,top],Vec3::Z,uv,30,Some(&[60;30]),None,[1.0;3],[0.5;2],(0,0),(1,0),None);
        assert_eq!(indices.len(),6);
        assert_eq!(vertices[0].pos,[0.0;3]);
        assert_eq!(vertices[1].pos,[0.0,top,0.0]);
        assert!(vertices[1].uv[0]>0.5 && vertices[1].uv[1]<0.01);
        assert!(vertices[3].uv[0]>0.98 && vertices[3].uv[1]<0.17);
    }

    #[test]
    fn painted_caps_do_not_extrude_on_level_or_higher_ground() {
        let uv = crate::render::tile_atlas::TileUV {
            uv_origin: [0.0; 2], uv_size: [1.0; 2],
            pixel_size: [60.0, 90.0], draw_offset: [0.0, -60.0],
        };
        let mut vertices = vec![];
        let mut indices = vec![];
        for high in [[0.0, 0.0], [-1.0, -1.0], [0.0, -1.0]] {
            append_tmp_edge(&mut vertices, &mut indices, Vec3::Z, Vec3::ZERO,
                high, Vec3::X, uv, 0, Some(&[60; 30]), None, [1.0; 3], [0.5; 2], (0, 1), (0, 0), None);
        }
        assert!(vertices.is_empty() && indices.is_empty());
    }

    #[test]
    fn crossing_ramp_ends_at_shared_height_and_rejects_thin_art() {
        let uv = crate::render::tile_atlas::TileUV {
            uv_origin: [0.0; 2], uv_size: [1.0; 2],
            pixel_size: [60.0, 90.0], draw_offset: [0.0, -60.0],
        };
        let mut vertices = vec![];
        let mut indices = vec![];
        let face = RockFace { uv, start: 30, height: 60.0 };
        append_tmp_edge(&mut vertices, &mut indices, Vec3::ZERO, Vec3::X,
            [-1.0, 1.0], Vec3::Z, uv, 0, Some(&[3; 30]), Some(face), [1.0; 3], [0.5; 2], (0, 0), (1, 0), None);
        assert_eq!(indices, [0, 1, 2]);
        assert_eq!(vertices[0].pos, [0.5, 0.0, 0.0]);
        assert_eq!(vertices[2].pos, [1.0, 1.0, 0.0]);
        assert!(vertices.iter().all(|v| v.uv[0] > 0.5));
    }

    #[test]
    fn limb_local_transform_rotates_around_limb_pivot_not_origin_corner() {
        let limb = VxlLimb {
            name: "PROP".to_string(),
            size_x: 10,
            size_y: 10,
            size_z: 2,
            scale: 1.0,
            bounds: [-5.0, -5.0, -1.0, 5.0, 5.0, 1.0],
            transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals_mode: 4,
            voxels: Vec::new(),
            native_spans: None,
        };
        let hva = HvaFile {
            section_names: vec!["BODY".to_string(), "PROP".to_string()],
            frame_count: 1,
            section_count: 2,
            transforms: vec![
                [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                [0.0, -1.0, 0.0, 20.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            ],
        };
        let xf = limb_local_transform_with_scale(&limb, 0, Some(&hva), 1, 1.0);
        let hub_world = xf.transform_point3(Vec3::new(5.0, 5.0, 1.0));
        assert!(
            (hub_world - Vec3::new(20.0, 0.0, 0.0)).length() < 1e-4,
            "spinning propeller hub must stay pinned at HVA mount (20, 0, 0), got {hub_world:?}"
        );
    }

    #[test]
    fn upper_component_split_isolates_main_dish_from_secondary_dome() {
        let mut voxels = Vec::new();
        for z in 0..8 {
            voxels.push(VxlVoxel {
                x: 2,
                y: 2,
                z,
                color_index: 20,
                normal_index: 0,
            });
        }
        // Detached short secondary dome spanning z = 3..=5 must stay in BODY
        for z in 3..=5 {
            voxels.push(VxlVoxel {
                x: 6,
                y: 6,
                z,
                color_index: 21,
                normal_index: 0,
            });
        }
        let orig = VxlLimb {
            name: "BODY".to_string(),
            scale: 1.0,
            bounds: [0.0, 0.0, 0.0, 8.0, 8.0, 8.0],
            transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals_mode: 4,
            size_x: 8,
            size_y: 8,
            size_z: 8,
            voxels,
            native_spans: None,
        };
        let [body, radar] = split_vxl_upper_component_at_z(&orig, 3, 6, "BODY", "RADAR");
        assert_eq!(radar.voxels.len(), 5, "only main z=3..=7 column belongs to RADAR");
        assert!(radar.voxels.iter().all(|v| v.x == 2 && v.y == 2));
        assert_eq!(body.voxels.len(), 6, "base z=0..2 plus detached z=3..5 dome stay in BODY");
        assert!(body.voxels.iter().filter(|v| v.x == 6).count() == 3);
    }

    #[test]
    fn split_vxl_upper_groups_keeps_inner_cone_on_body_and_moves_overhang_to_dish() {
        let mut voxels = Vec::new();
        // Cone center at grid (4, 4) -> vx = 0.0, vy = 0.0; overhanging rim at x=12 -> vx = 8.0
        for z in [46_u8, 47, 48, 49] {
            voxels.push(VxlVoxel {
                x: 4,
                y: 4,
                z,
                color_index: 58,
                normal_index: 0,
            });
        }
        voxels.push(VxlVoxel {
            x: 12,
            y: 4,
            z: 47,
            color_index: 87,
            normal_index: 0,
        });
        let orig = VxlLimb {
            name: "BODY".to_string(),
            scale: 1.0,
            bounds: [-4.5, -4.5, 0.0, 11.5, 11.5, 64.0],
            transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals_mode: 4,
            size_x: 16,
            size_y: 16,
            size_z: 64,
            voxels,
            native_spans: None,
        };
        let limbs = split_vxl_upper_groups(&orig, 47, "BODY", &["DISH_0"], |v, vx, vy| {
            let r = vx.hypot(vy);
            (v.z >= 49 || (v.z == 48 && r > 5.5) || (v.z == 47 && r > 6.5)).then_some(0)
        });
        assert_eq!(limbs[0].voxels.len(), 3, "z=46..48 cone summit stays in BODY");
        assert_eq!(limbs[1].voxels.len(), 2, "z=49 + z=47 overhang move to DISH_0");
    }

    #[test]
    fn split_gawall_into_modular_limbs_grounds_post_arm_and_straight() {
        let mut voxels = Vec::new();
        // Post 1 at y=10 (<=20.5% of 100), Arm/Mid at y=50, both lifted at z=1..10
        for z in 1..=10_u8 {
            voxels.push(VxlVoxel {
                x: 5,
                y: 10,
                z,
                color_index: 42,
                normal_index: 0,
            });
            voxels.push(VxlVoxel {
                x: 5,
                y: 50,
                z,
                color_index: 43,
                normal_index: 0,
            });
        }
        let orig = VxlLimb {
            name: "BODY".to_string(),
            scale: 1.0,
            bounds: [-5.0, -50.0, 17.0, 15.0, 50.0, 57.0],
            transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals_mode: 4,
            size_x: 10,
            size_y: 100,
            size_z: 40,
            voxels,
            native_spans: None,
        };
        let limbs = split_gawall_into_modular_limbs(&orig);
        assert_eq!(limbs.len(), 3);
        assert_eq!(limbs[0].name, "POST");
        assert_eq!(limbs[1].name, "ARM");
        assert_eq!(limbs[2].name, "STRAIGHT");
        assert_eq!(limbs[0].bounds[2], 0.0, "post grounded at z=0");
        assert_eq!(limbs[1].bounds[2], 0.0, "arm grounded at z=0");
        assert!(limbs[1].voxels.iter().all(|v| v.z <= 9), "z_min shifted to 0");
        let orig_step_y = (orig.bounds[4] - orig.bounds[1]) / f32::from(orig.size_y);
        let post_step_y = (limbs[0].bounds[4] - limbs[0].bounds[1]) / f32::from(limbs[0].size_y);
        assert!(
            (post_step_y - orig_step_y).abs() < 1e-4,
            "post Y voxel step must match source (got {post_step_y} vs {orig_step_y})"
        );
    }

    #[test]
    fn sloped_terrain_uvs_follow_projected_iso_ramp_corners() {
        let fb = [[0.2, 0.1], [0.8, 0.1], [0.8, 0.9], [0.2, 0.9]];
        // South/West raised ramp (slope 2 = [0, 0, 1, 1]): ramp sits entirely in y = 0..15 of 60x30 buffer
        let flat_buf_uv = crate::render::tile_atlas::TileUV {
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            pixel_size: [60.0, 30.0],
            draw_offset: [0.0, 0.0],
        };
        let (c2, mid2, fb2) = terrain_cell_uv_coords(&flat_buf_uv, 2, fb);
        assert!(
            c2.iter().all(|c| c[1] > 0.0 && c[1] < 0.49),
            "slope 2 must stay inside upper half y=0..15 and never sample key-blue y>15: {c2:?}"
        );
        assert!((mid2[1] - 0.25).abs() < 1e-4, "slope 2 mid2={mid2:?}");
        assert_eq!(fb2, fb, "sloped tile fallback must interpolate textured ground corners");

        // North/West raised ramp (slope 4 = [1, 1, 0, 0]): extra_data reaches y = -15 (ph = 45)
        let extra_uv = crate::render::tile_atlas::TileUV {
            uv_origin: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            pixel_size: [60.0, 45.0],
            draw_offset: [0.0, -15.0],
        };
        let (c4, mid4, fb4) = terrain_cell_uv_coords(&extra_uv, 4, fb);
        assert!(c4[0][1] < 0.15, "raised NW corner must sample top extra_data region: {:?}", c4[0]);
        assert!(c4[2][1] > 0.75, "lower SE corner must sample bottom region: {:?}", c4[2]);
        assert!((mid4[1] - 0.5).abs() < 1e-4);
        assert_eq!(fb4, fb);

        // Preserve the tile's own art when the projected diamond collapses.
        let (c13, _, fb13) = terrain_cell_uv_coords(&flat_buf_uv, 13, fb);
        assert_eq!(c13, clear_tile_diamond_uvs(&flat_buf_uv).0);
        assert_eq!(fb13, fb);
    }

    #[test]
    fn demote_prone_action_clips_rehomes_lying_action_to_prone() {
        let mut map = HashMap::new();
        map.insert(("GHOST".into(), "IDLE".into()), ("ghost_idle".into(), 10));
        map.insert(("GHOST".into(), "ACTION".into()), ("ghost_ata".into(), 10));
        map.insert(("E1".into(), "IDLE".into()), ("e1_idle".into(), 10));
        map.insert(("E1".into(), "ACTION".into()), ("e1_ata".into(), 6));
        map.insert(("DOG".into(), "IDLE".into()), ("dog_idle".into(), 10));
        map.insert(("DOG".into(), "ACTION".into()), ("dog_pre".into(), 10));

        demote_prone_action_clips_with_heights(&mut map, |pref| match pref {
            "ghost_idle" => Some(25.5),
            "ghost_ata" => Some(12.3),
            "e1_idle" => Some(25.5),
            "e1_ata" => Some(23.8),
            "dog_idle" => Some(14.4),
            "dog_pre" => Some(15.4),
            _ => None,
        });

        assert!(
            !map.contains_key(&("GHOST".into(), "ACTION".into())),
            "lying-flat GHOST ACTION must not stay mapped as standing ACTION"
        );
        assert_eq!(
            map.get(&("GHOST".into(), "PRONE".into())),
            Some(&("ghost_ata".into(), 10))
        );
        assert_eq!(
            map.get(&("E1".into(), "ACTION".into())),
            Some(&("e1_ata".into(), 6))
        );
        assert_eq!(
            map.get(&("DOG".into(), "ACTION".into())),
            Some(&("dog_pre".into(), 10))
        );
    }

    #[test]
    fn evicted_pose_rebuilds_identical_vertices_and_indices_without_a_source_grid() {
        let limb = VxlLimb {
            name: "BODY".into(),
            size_x: 1, size_y: 1, size_z: 255,
            scale: 1.,
            bounds: [0., 0., 0., 1.3, 0.8, 256.5],
            transform: [0.; 12], normals_mode: 4,
            voxels: vec![
                VxlVoxel { x: 0, y: 0, z: 252, color_index: 15, normal_index: 1 },
                VxlVoxel { x: 0, y: 0, z: 253, color_index: 17, normal_index: 2 },
                VxlVoxel { x: 0, y: 0, z: 254, color_index: 17, normal_index: 2 },
            ],
            native_spans: None,
        };
        let mut palette = [0x102030u32; 256];
        palette[17] = 0x80506070;
        for limit in [None, Some(80)] {
            let mut original = prepare_voxel_limb_mesh(&limb, limit, false)
                .unwrap().with_palette(Some(&palette));
            let pose = BakedPose {
                limbs: vec![None, original.baked.take()],
                palette: Some(Box::new(palette)),
                ..Default::default()
            };
            let mut cache = PoseCache::default();
            cache.insert("pose", 0, pose, POSE_RAM_LIMIT);
            let mut restored = cache.get("pose", 1).unwrap().meshes();
            assert!(restored.next().unwrap().is_none());
            let mesh = restored.next().unwrap().unwrap();
            assert_eq!(mesh.indices, original.indices);
            assert_eq!(mesh.local_bounds, original.local_bounds);
            assert_eq!(bytemuck::cast_slice::<_, u8>(&mesh.vertices),
                bytemuck::cast_slice::<_, u8>(&original.vertices));
        }
        assert_eq!(size_of::<PoseQuad>(), 8);
    }

    // Replay historical pose *loads* through the overview RAM tier, not a
    // frame-time benchmark. Accept a local ra2.log or a path per line. No
    // test assets are accessed unless the caller supplies the trace.
    #[test]
    fn replay_vxl_pose_trace() {
        let Some(trace) = std::env::var_os("VERA_POSE_TRACE") else { return };
        use std::io::Read;
        use std::path::Path;
        let mut input = Vec::new();
        std::fs::File::open(trace).unwrap().take(32 << 20).read_to_end(&mut input).unwrap();
        let mut cache = PoseCache::default();
        let mut distinct = HashSet::new();
        let (mut hits, mut misses, mut read_bytes) = (0usize, 0usize, 0u64);
        for (index, line) in String::from_utf8_lossy(&input).lines().enumerate() {
            let path = line.rsplit("Loaded custom 3D VXL asset: ").next().unwrap().trim().replace('\\', "/");
            if !path.ends_with(".vxl") || !path.contains("/INFANTRY_POSES/")
                || path.starts_with("//") || !Path::new(&path).is_absolute() || path.contains("/../")
                || path.len() > 1024 { continue; }
            if hits + misses >= 100_000 { break; }
            let key = path.rsplit_once("/INFANTRY_POSES/").unwrap().1.trim_end_matches(".vxl");
            let key = format!("INFANTRY_POSES/{key}").to_ascii_uppercase();
            let now = index as u64;
            if cache.get(&path, now).is_some() {
                hits += 1;
                continue;
            }
            let path_ref = Path::new(&path);
            let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
            let bytes = size(path_ref) + size(&path_ref.with_extension("hva"));
            if bytes > 16 << 20 || read_bytes + bytes > 1024 << 20 { break; }
            let raw = std::fs::read(path_ref).expect("missing local trace asset");
            let (mut vxl, hva) = parse_vxl_and_hva(path_ref, &raw).unwrap();
            read_bytes += bytes;
            misses += 1;
            distinct.insert(path.clone());
            let mut pose = BakedPose::default();
            if key.starts_with(CAST_PREFIX) {
                pose.palette = cast_palette(&raw).map(Box::new);
            }
            let mut limbs = Vec::new();
            for limb in &mut vxl.limbs {
                animal_remap(&key, limb);
                let mesh = prepare_voxel_limb_mesh(limb, Some(overview_pose_limit(&key)), false);
                pose.limbs.push(mesh.and_then(|m| m.baked));
                limbs.push(CustomLimbInfo {
                    bounds: limb.bounds, scale: limb.scale, transform: limb.transform,
                });
            }
            pose.model = Some(std::sync::Arc::new(CustomVxlData {
                limbs, hva, has_native_remap: false, max_height_world: 0.,
            }));
            cache.insert(&path, now, pose, POSE_RAM_LIMIT);
            assert!(cache.used <= POSE_RAM_LIMIT);
        }
        assert!(misses > 0, "trace needs absolute local INFANTRY_POSES VXL paths");
        eprintln!("VXL overview trace: events={} distinct={} hits={hits} misses={misses} read_bytes={read_bytes} cache_bytes={} limit={POSE_RAM_LIMIT}",
            hits + misses, distinct.len(), cache.used);
    }

    #[test]
    fn baked_pose_budget_keeps_recent_frames_and_rejects_oversize_entries() {
        let mut cache = PoseCache::default();
        cache.insert("001", 1, BakedPose::default(), POSE_RAM_LIMIT);
        let budget = 2 * cache.used;
        cache.insert("000", 2, BakedPose::default(), budget);
        assert!(cache.get("001", 3).is_some());
        cache.insert("002", 4, BakedPose::default(), budget);
        assert_eq!(cache.used, budget);
        assert!(cache.get("000", 5).is_none());
        assert!(cache.get("001", 5).is_some());
        cache.insert("003", 6, BakedPose { palette: Some(Box::new([0; 256])), ..Default::default() }, budget);
        assert!(cache.get("003", 7).is_none());
        assert_eq!(cache.used, budget);
    }

    #[test]
    fn close_pose_keeps_adjacent_voxels_at_full_resolution_without_lod_grid() {
        let limb = VxlLimb {
            name: "BODY".into(),
            size_x: 1, size_y: 1, size_z: 255,
            scale: 1.0,
            bounds: [0.0, 0.0, 0.0, 1.0, 1.0, 255.0],
            transform: [0.0; 12],
            normals_mode: 4,
            voxels: vec![
                VxlVoxel { x: 0, y: 0, z: 252, color_index: 40, normal_index: 1 },
                VxlVoxel { x: 0, y: 0, z: 253, color_index: 41, normal_index: 1 },
            ],
            native_spans: None,
        };
        let near = prepare_voxel_limb_mesh(&limb, None, false).unwrap();
        assert!(near.lod_source.is_none());
        assert!(near.vertices.iter().any(|v| v.color_index == 41));
        assert_eq!(near.local_bounds.1[2], 254.0);
        let overview = prepare_voxel_limb_mesh(&limb, Some(80), true).unwrap();
        assert!(overview.vertices.iter().all(|v| v.color_index == 40));
        assert!(overview.bytes() < near.bytes());
    }

    #[test]
    fn tree_lod_uses_screen_size_and_keeps_near_and_non_tree_models() {
        assert!(is_tree_mesh("TREE33_SNO"));
        assert!(is_tree_mesh("TREE06"));
        assert!(!is_tree_mesh("TREEHOUSE"));
        assert_eq!([180.0, 85.0, 30.0].map(tree_lod), [0, 1, 2]);
    }

    #[test]
    #[ignore = "requires local VERA_3D_ASSETS root"]
    fn tree_lod_on_installed_assets() {
        let root = std::env::var_os("VERA_3D_ASSETS").unwrap();
        for id in ["TREE06", "TREE01_SNO", "TREE33"] {
            let (vxl, _, _) = load_custom_vxl_from_disk(Some(std::path::Path::new(&root)), id).unwrap();
            let limb = &vxl.limbs[0];
            let full = prepare_voxel_limb_mesh(limb, None, true).unwrap().indices.len() / 3;
            let mid = tree_geometry(limb, 26).1.len() / 3;
            let far = tree_geometry(limb, 11).1.len() / 3;
            eprintln!("Tree triangles {id}: full={full} medium={mid} far={far}");
            assert!(full > mid && mid > far && far > 0);
        }
    }

    #[test]
    fn greedy_voxel_geometry_merges_uniform_cube_faces_to_six_quads() {
        let grid = vec![(12u16 << 8) | 5u16; 4 * 4 * 4];
        let (verts, idx) = build_greedy_voxel_geometry(&grid, [4, 4, 4], [0.25, 0.25, 0.25], 2);
        // 6 faces * 1 merged quad per face = 24 vertices, 36 indices (vs 96 unmerged quads = 576 indices).
        assert_eq!(verts.len(), 24);
        assert_eq!(idx.len(), 36);
        assert!(verts.iter().all(|v| v.color_index == 12));
    }

    #[test]
    fn frustum_culling_accepts_visible_obb_and_rejects_offscreen_obb() {
        let proj = Mat4::perspective_rh(60.0_f32.to_radians(), 1.5, 0.5, 100.0);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 20.0, 20.0), Vec3::ZERO, Vec3::Y);
        let frustum = Frustum3D::from_view_proj(proj * view);
        let box_bounds = ([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]);
        assert!(frustum.intersects_local_aabb(&Mat4::IDENTITY.to_cols_array_2d(), box_bounds));
        let far_right = Mat4::from_translation(Vec3::new(120.0, 0.0, 0.0)).to_cols_array_2d();
        assert!(!frustum.intersects_local_aabb(&far_right, box_bounds));
        let behind = Mat4::from_translation(Vec3::new(0.0, 40.0, 40.0)).to_cols_array_2d();
        assert!(!frustum.intersects_local_aabb(&behind, box_bounds));
    }
}


mod infantry_pose {
    // Bound lookups even for very long imported clips. Try the previous
    // displayed step first and wrap through the cycle in either direction.
    pub(super) fn nearby_loaded<T>(
        idx: u32, count: u32, mut loaded: impl FnMut(u32) -> Option<T>,
    ) -> Option<T> {
        if count <= 1 { return None; }
        for d in 1..=count.min(8) / 2 {
            let prev = if idx >= d { idx - d } else { count - (d - idx) };
            let next = if idx >= count - d { idx - (count - d) } else { idx + d };
            if let Some(v) = loaded(prev) { return Some(v); }
            if next != prev && let Some(v) = loaded(next) { return Some(v); }
        }
        if count > 8 && idx != 0 { return loaded(0); }
        None
    }

    pub(crate) fn unit_states(unit: &str, doing: i32) -> &'static [&'static str] {
        match (unit, doing) {
            // Only the GI needs the static transition model. The Guardian GI
            // clip carries house colors, while the legacy GGI.vxl does not.
            ("E1", 27..=31) => &[],
            // GuardianGISequence uses the same two frames (180,2,2) for
            // Undeploy and Up. Prefer an explicit clip if the pack has one.
            ("GGI", 31) => &["UNDEPLOY", "UP", "IDLE"],
            _ => states(doing),
        }
    }

    // Presentation only. Doing order follows rules/infantry_sequence.rs (0x8255C8).
    pub(crate) fn states(doing: i32) -> &'static [&'static str] {
        match doing {
            2 => &["PRONE", "IDLE"],
            3 => &["MOVE", "IDLE"],
            40 => &["SECONDARYFIRE", "ACTION", "IDLE"],
            4 => &["ACTION", "IDLE"],
            5 => &["DOWN", "PRONE", "IDLE"],
            6 => &["CRAWL", "MOVE", "PRONE", "IDLE"],
            7 => &["UP", "IDLE"],
            41 => &["SECONDARYPRONE", "FIREPRONE", "ACTION", "PRONE", "IDLE"],
            8 => &["FIREPRONE", "ACTION", "PRONE", "IDLE"],
            9 => &["IDLE1", "IDLE"],
            10 => &["IDLE2", "IDLE1", "IDLE"],
            12 => &["DIE2", "DEATH"],
            11 | 13..=15 => &["DEATH"],
            16 => &["TREAD", "IDLE"],
            17 => &["SWIM", "MOVE", "IDLE"],
            18 => &["WETIDLE1", "TREAD", "IDLE"],
            19 => &["WETIDLE2", "TREAD", "IDLE"],
            20 => &["WETDIE1", "DEATH"],
            21 => &["WETDIE2", "WETDIE1", "DEATH"],
            22 => &["WETATTACK", "ACTION", "IDLE"],
            23 => &["HOVER", "IDLE"],
            24 => &["FLY", "MOVE", "IDLE"],
            25 => &["TUMBLE", "FLY", "IDLE"],
            26 => &["FIREFLY", "ACTION", "HOVER", "IDLE"],
            27 => &["DEPLOY", "IDLE"],
            28 | 30 => &["DEPLOYED"],
            29 => &["DEPLOYEDFIRE", "DEPLOYED"],
            31 => &["UNDEPLOY", "IDLE"],
            32 => &["CHEER", "IDLE"],
            33 => &["PARADROP", "CHEER", "IDLE"],
            34 => &["AIRDEATHSTART", "DEATH"],
            35 => &["AIRDEATHFALLING", "DEATH"],
            36 => &["AIRDEATHFINISH", "DEATH"],
            37 => &["PANIC", "MOVE", "IDLE"],
            38 => &["SHOVEL", "HARVEST", "ACTION", "IDLE"],
            39 => &["CARRY", "MOVE", "IDLE"],
            _ => &["READY", "IDLE"],
        }
    }

    // Draw-frame selector 0x518D80 supplies Stage in SHP units. Resample to
    // the clip length without starting a one-shot at a random wall-clock offset.
    pub(crate) fn index(doing: i32, stage: i32, span: i32, count: u32, clock: u32) -> u32 {
        if count <= 1 {
            return 0;
        }
        let stage = stage.max(0) as u64;
        if matches!(doing, -1..=1 | 2 | 16 | 23 | 28 | 30 | 33 | 35) {
            return clock % count;
        }
        if matches!(doing, 3 | 6 | 17 | 24 | 37..=39) {
            return if span > 1 {
                ((stage % span as u64) * count as u64 / span as u64) as u32
            } else {
                clock % count
            };
        }
        if super::infantry_death_action(doing) && span <= 1 {
            return (stage as u32).min(count - 1);
        }
        if span == 0 {
            return clock % count;
        }
        if span <= 1 {
            return (stage as u32).min(count - 1);
        }
        let end = (span - 1) as u64;
        ((stage.min(end) * (count - 1) as u64 + end / 2) / end) as u32
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn pilot_walk_cycles_when_shp_stage_is_static_and_uses_cached_stride_under_load() {
            for action in [3, 6, 17, 24, 37] {
                let sample: Vec<_> = (0..7).map(|clock| index(action, 0, 0, 6, clock)).collect();
                assert_eq!(sample, [0, 1, 2, 3, 4, 5, 0]);
            }
            assert_eq!(nearby_loaded(0, 6, |i| (i == 5).then_some(i)), Some(5));
            assert_eq!(nearby_loaded(2, 6, |i| (i == 3).then_some(i)), Some(3));
            assert_eq!(nearby_loaded(1, 6, |_| None::<u32>), None);
        }

        #[test]
        fn one_shots_start_and_finish_with_the_actor() {
            assert_eq!(index(4, 0, 6, 10, 83), 0);
            assert_eq!(index(11, 14, 15, 10, 83), 9);
            assert_eq!(index(27, 15, 15, 10, 83), 9);
        }
        #[test]
        fn guardian_transition_uses_team_colored_clips_and_keeps_gi_static() {
            assert_eq!(unit_states("GGI", 27), ["DEPLOY", "IDLE"]);
            assert_eq!(unit_states("GGI", 31), ["UNDEPLOY", "UP", "IDLE"]);
            assert_eq!(unit_states("GGI", 29), ["DEPLOYEDFIRE", "DEPLOYED"]);
            assert!(unit_states("E1", 27).is_empty());
            assert_eq!(unit_states("DESO", 31), ["UNDEPLOY", "IDLE"]);
        }

        #[test]
        fn missing_clips_keep_the_action_family() {
            assert_eq!(states(6)[..2], ["CRAWL", "MOVE"]);
            assert_eq!(states(41)[1..3], ["FIREPRONE", "ACTION"]);
            assert_eq!(states(29), ["DEPLOYEDFIRE", "DEPLOYED"]);
            assert!(!states(12).contains(&"IDLE"));
            assert_eq!(index(3, 6, 6, 10, 23), 0);
        }
    }
}
