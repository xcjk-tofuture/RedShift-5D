//! Texture atlas for terrain tiles — packs many tile images into one GPU texture.
//!
//! Instead of one GPU texture per tile (expensive context switches), all tile
//! images are packed into a single large texture. Each tile gets a UV rectangle
//! that the sprite batch shader uses to sample the correct region.
//!
//! ## Atlas layout
//! Tiles are shelf-packed: sorted by height (tallest first), placed left-to-right
//! in rows. This handles variable-size tiles (e.g., 60×55 cliff tiles with extra
//! data) without clipping.
//!
//! ## Dependency rules
//! - Part of render/ — depends on render/gpu, render/batch.
//! - Reads TileKey/TileImage from map/theater (simple data types, no logic).

use std::collections::HashMap;

use crate::map::theater::{TileImage, TileKey};
use crate::render::atlas_growth;
use crate::render::batch::BatchRenderer;
use crate::render::batch::BatchTexture;
use crate::util::lookup_hash::LookupMap;

/// Padding between tiles in the atlas (pixels). Prevents texture bleeding
/// from bilinear filtering at tile boundaries.
const TILE_PADDING: u32 = 1;

/// UV coordinates and rendering metadata for a tile within the atlas texture.
#[derive(Debug, Clone, Copy)]
pub struct TileUV {
    /// Top-left UV coordinate in the atlas (0.0..1.0).
    pub uv_origin: [f32; 2],
    /// UV width and height (0.0..1.0).
    pub uv_size: [f32; 2],
    /// Actual pixel dimensions of this tile image.
    pub pixel_size: [f32; 2],
    /// Draw offset from the standard diamond origin (in pixels).
    /// A cliff tile with extra data above the diamond has draw_offset[1] < 0.
    pub draw_offset: [f32; 2],
}

/// Immutable CPU-side tile lookup tables shared between 2D rendering and
/// background 3D terrain mesh rebuilds via `Arc`.
#[derive(Default)]
pub(crate) struct TileAtlasLookup {
    uv_map: LookupMap<TileKey, TileUV>,
    relief: LookupMap<TileKey, [u8; 60]>,
    reef_heights: LookupMap<TileKey, [u8; 25]>,
    boulder_heights: LookupMap<TileKey, ([u8; 49], u8)>,
}

impl TileAtlasLookup {
    pub(crate) fn relief(&self, key: TileKey) -> Option<&[u8; 60]> {
        self.relief.get(&key)
    }

    pub(crate) fn reef_heights(&self, key: TileKey) -> Option<&[u8; 25]> {
        self.reef_heights.get(&key)
    }

    pub(crate) fn boulder_heights(&self, key: TileKey) -> Option<&([u8; 49], u8)> {
        self.boulder_heights.get(&key)
    }

    pub(crate) fn get_uv(&self, key: TileKey) -> Option<TileUV> {
        self.uv_map.get(&key).copied()
    }
}

/// A GPU texture atlas containing all terrain tiles for the current map.
///
/// Created once at map load time. The batch renderer uses `get_uv()` to
/// look up per-tile UV coordinates when building sprite instances.
pub struct TileAtlas {
    /// The GPU texture containing all packed tiles, as encoded colour.
    pub texture: BatchTexture,
    /// Parallel R8 depth atlas — same UV layout as color, one byte per pixel.
    /// Contains per-pixel Z-depth from TMP files for occlusion (cliffs, ramps).
    pub depth_texture_view: wgpu::TextureView,
    /// Pre-built bind group for the Z-depth pipeline (color + sampler + R8 depth).
    /// Used by `draw_with_buffer_zdepth()` in the render pass.
    pub zdepth_bind_group: wgpu::BindGroup,
    /// Shared immutable CPU lookup tables (UVs, cliff relief, reefs, boulders).
    lookup: std::sync::Arc<TileAtlasLookup>,
}

fn is_tmp_water_pixel(r: u8, g: u8, b: u8, a: u8) -> bool {
    if a < 128 {
        return true;
    }
    let rf = f32::from(r);
    let gf = f32::from(g);
    let bf = f32::from(b);
    let cool = bf >= rf - 1.0 && bf >= gf * 0.81 && bf >= 52.0 && rf.max(gf) <= 106.0 && bf <= 124.0;
    let slate = bf >= rf + 8.0 && bf >= gf + 3.0 && bf >= 66.0 && bf <= 164.0 && rf <= 118.0 && gf <= 128.0;
    let charcoal = (rf - gf).abs() < 2.0 && (gf - bf).abs() < 2.0 && bf >= 48.0 && bf <= 102.0;
    let key_blue = r < 36 && g < 41 && b > 92;
    cool || slate || charcoal || key_blue
}

/// Detect mixed water+rock tiles (sea reefs, coastal outcrops) and build a 5x5 normalized
/// dry-rock height grid matching the exact original TMP rock silhouette.
fn tmp_reef_heights(tile: &TileImage) -> Option<[u8; 25]> {
    let mut grid = [0u8; 25];
    let mut water_cnt = 0u32;
    let mut dry_cnt = 0u32;
    for gz in 0..5usize {
        for gx in 0..5usize {
            let u = gx as f32 * 0.25;
            let v = gz as f32 * 0.25;
            // Project cell (u, v) in [0, 1]^2 onto the RA2 60x30 isometric diamond
            let dx = 30.0 + (u - v) * 28.0;
            let dy = (u + v) * 14.0 + 1.0;
            let px = (dx - tile.offset_x as f32).round() as i32;
            let py = (dy - tile.offset_y as f32).round() as i32;
            let mut local_dry = 0u32;
            let mut local_total = 0u32;
            for oy in -2..=2 {
                for ox in -2..=2 {
                    let sx = px + ox;
                    let sy = py + oy;
                    if sx < 0 || sy < 0 || sx >= tile.width as i32 || sy >= tile.height as i32 {
                        continue;
                    }
                    let idx = (sy as usize * tile.width as usize + sx as usize) * 4;
                    if let Some(&[r, g, b, a]) = tile.rgba.get(idx..idx + 4) {
                        if a < 128 {
                            continue;
                        }
                        local_total += 1;
                        if !is_tmp_water_pixel(r, g, b, a) {
                            local_dry += 1;
                        }
                    }
                }
            }
            if local_total > 0 {
                let frac = local_dry as f32 / local_total as f32;
                if frac > 0.35 {
                    dry_cnt += 1;
                    grid[gz * 5 + gx] = ((frac * 255.0).round() as u32).min(255) as u8;
                } else {
                    water_cnt += 1;
                }
            }
        }
    }
    if dry_cnt >= 2 && water_cnt >= 4 {
        // Gentle interior mound peak where dry rock is surrounded by dry neighbors
        let src = grid;
        for gz in 0..5usize {
            for gx in 0..5usize {
                let c = src[gz * 5 + gx];
                if c == 0 {
                    continue;
                }
                let mut sum = u32::from(c) * 2;
                let mut cnt = 2u32;
                for (dx, dz) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = gx as i32 + dx;
                    let nz = gz as i32 + dz;
                    if (0..5).contains(&nx) && (0..5).contains(&nz) {
                        sum += u32::from(src[nz as usize * 5 + nx as usize]);
                        cnt += 1;
                    }
                }
                grid[gz * 5 + gx] = ((sum / cnt).min(255)) as u8;
            }
        }
        Some(grid)
    } else {
        None
    }
}

/// Detect discrete standing rocks / boulders painted on dry-land TMP tiles (Snow, Temperate,
/// Desert, Urban) and build a 7x7 normalized 3D extrusion height grid matching their exact silhouette.
/// Returns `(heights_7x7, peak_scale_u8)` where `peak_scale_u8` encodes height (100 = 0.42u, 220 = 0.86u).
fn tmp_boulder_heights(tile: &TileImage, has_extra_relief: bool) -> Option<([u8; 49], u8)> {
    let mut rgb_grid = [[0.0f32; 3]; 49];
    let mut luma_grid = [0.0f32; 49];
    let mut valid_grid = [false; 49];
    let mut perim_samples: Vec<(f32, [f32; 3])> = Vec::with_capacity(24);

    for gz in 0..7usize {
        for gx in 0..7usize {
            let u = gx as f32 / 6.0;
            let v = gz as f32 / 6.0;
            let dx = 30.0 + (u - v) * 28.0;
            let dy = (u + v) * 14.0 + 1.0;
            let px = (dx - tile.offset_x as f32).round() as i32;
            let py = (dy - tile.offset_y as f32).round() as i32;
            let mut sr = 0.0f32;
            let mut sg = 0.0f32;
            let mut sb = 0.0f32;
            let mut cnt = 0u32;
            for oy in -1..=1 {
                for ox in -1..=1 {
                    let sx = px + ox;
                    let sy = py + oy;
                    if sx < 0 || sy < 0 || sx >= tile.width as i32 || sy >= tile.height as i32 {
                        continue;
                    }
                    let idx = (sy as usize * tile.width as usize + sx as usize) * 4;
                    if let Some(&[r, g, b, a]) = tile.rgba.get(idx..idx + 4) {
                        if a < 128 {
                            continue;
                        }
                        sr += f32::from(r);
                        sg += f32::from(g);
                        sb += f32::from(b);
                        cnt += 1;
                    }
                }
            }
            if cnt > 0 {
                let inv = 1.0 / cnt as f32;
                let rgb = [sr * inv, sg * inv, sb * inv];
                let luma = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
                let slot = gz * 7 + gx;
                rgb_grid[slot] = rgb;
                luma_grid[slot] = luma;
                valid_grid[slot] = true;
                if gx == 0 || gx == 6 || gz == 0 || gz == 6 {
                    perim_samples.push((luma, rgb));
                }
            }
        }
    }
    if perim_samples.len() < 8 {
        return None;
    }
    // Reference ground color from the brighter half of the perimeter (snow/grass/sand around boulder)
    perim_samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let start = perim_samples.len() / 2;
    let end = (perim_samples.len() * 9 / 10).max(start + 1);
    let slice = &perim_samples[start..end];
    let inv_n = 1.0 / slice.len() as f32;
    let bg_luma: f32 = slice.iter().map(|s| s.0).sum::<f32>() * inv_n;
    let bg_rgb = [
        slice.iter().map(|s| s.1[0]).sum::<f32>() * inv_n,
        slice.iter().map(|s| s.1[1]).sum::<f32>() * inv_n,
        slice.iter().map(|s| s.1[2]).sum::<f32>() * inv_n,
    ];

    let mut raw = [0.0f32; 49];
    let mut rock_interior = 0u32;
    let mut ground_cnt = 0u32;
    let mut max_drop = 0.0f32;
    for gz in 0..7usize {
        for gx in 0..7usize {
            let slot = gz * 7 + gx;
            if !valid_grid[slot] {
                continue;
            }
            let rgb = rgb_grid[slot];
            let luma = luma_grid[slot];
            let luma_drop = (bg_luma - luma).max(0.0);
            let dr = rgb[0] - bg_rgb[0];
            let dg = rgb[1] - bg_rgb[1];
            let db = rgb[2] - bg_rgb[2];
            let col_dist = (dr * dr + dg * dg + db * db).sqrt();
            let by_dark = ((luma_drop - 18.0) / 42.0).clamp(0.0, 1.0);
            let by_col = if luma < bg_luma - 8.0 {
                ((col_dist - 34.0) / 52.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let s = by_dark.max(by_col);
            if s > 0.28 {
                raw[slot] = s;
                if gx > 0 && gx < 6 && gz > 0 && gz < 6 {
                    rock_interior += 1;
                    max_drop = max_drop.max(luma_drop);
                }
            } else {
                ground_cnt += 1;
            }
        }
    }

    // Must be a coherent rock mass (suppresses scattered dirt speckles!)
    if rock_interior < 3 || ground_cnt < 6 {
        return None;
    }
    // Filter isolated 1-point noise spikes: require at least 1 rock neighbor
    let mut filtered = [0.0f32; 49];
    let mut coherent = 0u32;
    for gz in 1..6usize {
        for gx in 1..6usize {
            let slot = gz * 7 + gx;
            if raw[slot] <= 0.0 {
                continue;
            }
            let mut n_cnt = 0u32;
            for (dx, dz) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
                let nslot = ((gz as i32 + dz) as usize) * 7 + ((gx as i32 + dx) as usize);
                if raw[nslot] > 0.25 {
                    n_cnt += 1;
                }
            }
            if n_cnt >= 1 {
                filtered[slot] = raw[slot];
                coherent += 1;
            }
        }
    }
    if coherent < 3 {
        return None;
    }

    // Shape into a steep-sided 3D boulder profile: interior core rises higher than rim
    let mut shaped = [0u8; 49];
    for gz in 1..6usize {
        for gx in 1..6usize {
            let slot = gz * 7 + gx;
            let c = filtered[slot];
            if c <= 0.0 {
                continue;
            }
            let mut n_sum = c * 1.6;
            let mut n_wt = 1.6f32;
            let mut rock_nb = 0u32;
            for (dx, dz) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
                let nv = filtered[((gz as i32 + dz) as usize) * 7 + ((gx as i32 + dx) as usize)];
                n_sum += nv;
                n_wt += 1.0;
                if nv > 0.22 {
                    rock_nb += 1;
                }
            }
            // Steep shoulder + peaked crest for interior vertices surrounded by rock
            let avg = n_sum / n_wt;
            let crest = match rock_nb {
                4 => 1.18,
                3 => 1.04,
                2 => 0.88,
                _ => 0.68,
            };
            let h = (avg.powf(0.65) * crest).clamp(0.0, 1.0);
            shaped[slot] = (h * 255.0).round() as u8;
        }
    }

    // Tall standing monoliths (strong dark contrast or TMP extra vertical relief) rise higher
    let contrast_boost = ((max_drop - 30.0) / 110.0).clamp(0.0, 1.0);
    let base_peak = if has_extra_relief { 165.0 } else { 115.0 };
    let peak_u8 = (base_peak + contrast_boost * 65.0).clamp(100.0, 235.0) as u8;
    Some((shaped, peak_u8))
}

// TMP extra pixels on a vertical face repeat the depth at its foot. The
// depth byte is a draw-order value, not a displacement in world coordinates.
fn tmp_relief(tile: &TileImage) -> Option<[u8; 60]> {
    let mut heights = [0u8; 60];
    for (x, height) in heights.iter_mut().enumerate() {
        let col = x as i32 - tile.offset_x;
        if !(0..tile.width as i32).contains(&col) {
            continue;
        }
        let edge = (2 * x as i32 - 59).abs() / 4;
        let base = edge - tile.offset_y;
        let mut bottom_depth = None;
        for dy in 1..=base.min(255) {
            let row = base - dy;
            if row >= tile.height as i32 { break; }
            let i = row as usize * tile.width as usize + col as usize;
            let Some([r,g,b,a]) = tile.rgba.get(i * 4..i * 4 + 4) else { break };
            if *a < 128 || (*r < 36 && *g < 41 && *b > 92) {
                break;
            }
            if let Some(&z) = tile.depth.get(i).filter(|&&z| z != 0) {
                let foot = *bottom_depth.get_or_insert(z);
                if z.abs_diff(foot) > 3 { break; }
            }
            *height = dy as u8;
        }
    }
    heights.iter().any(|&n| n >= 2).then_some(heights)
}

impl TileAtlas {
    pub(crate) fn lookup(&self) -> &TileAtlasLookup {
        &self.lookup
    }

    pub(crate) fn lookup_arc(&self) -> std::sync::Arc<TileAtlasLookup> {
        std::sync::Arc::clone(&self.lookup)
    }

    pub(crate) fn relief(&self, key: TileKey) -> Option<&[u8; 60]> {
        self.lookup.relief(key)
    }

    pub(crate) fn reef_heights(&self, key: TileKey) -> Option<&[u8; 25]> {
        self.lookup.reef_heights(key)
    }

    pub(crate) fn boulder_heights(&self, key: TileKey) -> Option<&([u8; 49], u8)> {
        self.lookup.boulder_heights(key)
    }

    /// Look up UV and rendering data for a tile. Returns None if not in the atlas.
    pub fn get_uv(&self, key: TileKey) -> Option<TileUV> {
        self.lookup.get_uv(key)
    }

    /// Number of tiles in the atlas.
    pub fn tile_count(&self) -> usize {
        self.lookup.uv_map.len()
    }
}

/// Build a texture atlas from pre-loaded tile images using shelf packing.
///
/// Tiles are sorted by height (tallest first) for packing density, then placed
/// left-to-right in rows. Each tile is stored at its actual dimensions — no
/// clipping of oversized tiles with extra data (cliffs, shores).
pub fn build_atlas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    batch: &BatchRenderer,
    tiles: &HashMap<TileKey, TileImage>,
) -> TileAtlas {
    if tiles.is_empty() {
        let rgba: Vec<u8> = vec![0u8; 4];
        let texture: BatchTexture =
            batch.create_encoded_texture_on_device(device, queue, &rgba, 1, 1);
        let depth_texture_view = create_r8_texture(device, queue, &[0u8], 1, 1);
        let zdepth_bind_group =
            batch.create_zdepth_bind_group_on_device(device, &texture.view, &depth_texture_view);
        return TileAtlas {
            texture,
            depth_texture_view,
            zdepth_bind_group,
            lookup: std::sync::Arc::new(TileAtlasLookup::default()),
        };
    }

    let sorted_keys = packing_order(tiles.keys().copied());
    let sizes: Vec<[u32; 2]> = sorted_keys
        .iter()
        .map(|key| [tiles[key].width, tiles[key].height])
        .collect();
    let max_texture_dim: u32 = device.limits().max_texture_dimension_2d;
    let plan = atlas_growth::plan_initial_shelves(
        &sizes,
        atlas_growth::InitialShelfPolicy {
            padding: TILE_PADDING,
            max_dim: max_texture_dim,
            split_pages: false,
        },
    );
    let atlas_width = plan.width;
    let used_height = plan.single_page_height();
    if used_height > max_texture_dim {
        // Can't grow wider — use what we have and hope for the best.
        log::warn!(
            "Tile atlas height {} exceeds GPU limit {} even at max width {}",
            used_height,
            max_texture_dim,
            atlas_width
        );
    }
    // A page of empty tiles has no rows; the device wants at least one. A
    // tile placed past a clamped page would sample outside it: it is left
    // out instead, and the log says how many.
    let atlas_height = used_height.min(max_texture_dim).max(1);
    let atlas_width = atlas_width.max(1);
    let mut left_out = 0usize;

    // Allocate RGBA color buffer and R8 depth buffer (same layout), then blit tiles.
    let mut rgba: Vec<u8> = vec![0u8; (atlas_width * atlas_height * 4) as usize];
    let mut depth_buf: Vec<u8> = vec![0u8; (atlas_width * atlas_height) as usize];
    let mut uv_map: LookupMap<TileKey, TileUV> =
        LookupMap::with_capacity_and_hasher(plan.placements.len(), Default::default());
    let aw: f32 = atlas_width as f32;
    let ah: f32 = atlas_height as f32;

    let mut relief = LookupMap::default();
    let mut reef_heights = LookupMap::default();
    let mut boulder_heights = LookupMap::default();
    for placed in &plan.placements {
        let [px, py] = placed.origin;
        let key = sorted_keys[placed.index];
        let tile: &TileImage = &tiles[&key];
        if py.saturating_add(tile.height) > atlas_height
            || px.saturating_add(tile.width) > atlas_width
        {
            left_out += 1;
            continue;
        }
        blit_tile(&mut rgba, atlas_width, px, py, tile);
        blit_depth(&mut depth_buf, atlas_width, px, py, tile);
        let has_extra_relief = if let Some(columns) = tmp_relief(tile) {
            relief.insert(key, columns);
            true
        } else {
            false
        };
        if let Some(rh) = tmp_reef_heights(tile) {
            reef_heights.insert(key, rh);
        } else if let Some(bh) = tmp_boulder_heights(tile, has_extra_relief) {
            boulder_heights.insert(key, bh);
        }

        uv_map.insert(
            key,
            TileUV {
                uv_origin: [px as f32 / aw, py as f32 / ah],
                uv_size: [tile.width as f32 / aw, tile.height as f32 / ah],
                pixel_size: [tile.width as f32, tile.height as f32],
                draw_offset: [tile.offset_x as f32, tile.offset_y as f32],
            },
        );
    }

    log::info!(
        "Tile atlas: {}x{} px ({:.1} MB), {} tiles (shelf-packed)",
        atlas_width,
        atlas_height,
        (atlas_width as u64 * atlas_height as u64 * 4) as f64 / (1024.0 * 1024.0),
        uv_map.len()
    );

    let texture: BatchTexture =
        batch.create_encoded_texture_on_device(device, queue, &rgba, atlas_width, atlas_height);
    if left_out > 0 {
        log::error!(
            "Tile atlas: {left_out} tiles past the {atlas_width}x{atlas_height} px page this GPU allows are left out"
        );
    }
    let depth_texture_view =
        create_r8_texture(device, queue, &depth_buf, atlas_width, atlas_height);
    let zdepth_bind_group =
        batch.create_zdepth_bind_group_on_device(device, &texture.view, &depth_texture_view);
    log::info!(
        "Tile depth atlas: {}x{} R8 ({:.1} KB)",
        atlas_width,
        atlas_height,
        (atlas_width as u64 * atlas_height as u64) as f64 / 1024.0,
    );
    TileAtlas {
        texture,
        depth_texture_view,
        zdepth_bind_group,
        lookup: std::sync::Arc::new(TileAtlasLookup {
            uv_map,
            relief,
            reef_heights,
            boulder_heights,
        }),
    }
}

/// Create an R8Unorm GPU texture from a single-channel byte buffer.
fn create_r8_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    data: &[u8],
    width: u32,
    height: u32,
) -> wgpu::TextureView {
    use wgpu::util::DeviceExt;
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("Tile Depth Atlas R8"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        data,
    );
    texture.create_view(&Default::default())
}

/// Copy tile depth bytes (R8) into the depth atlas buffer at position (px, py).
fn blit_depth(depth_buf: &mut [u8], atlas_width: u32, px: u32, py: u32, tile: &TileImage) {
    for y in 0..tile.height {
        let src_start: usize = (y * tile.width) as usize;
        let src_end: usize = src_start + tile.width as usize;
        let dst_start: usize = ((py + y) * atlas_width + px) as usize;
        let dst_end: usize = dst_start + tile.width as usize;
        if src_end <= tile.depth.len() && dst_end <= depth_buf.len() {
            depth_buf[dst_start..dst_end].copy_from_slice(&tile.depth[src_start..src_end]);
        }
    }
}

/// Copy tile RGBA pixels into the atlas buffer at position (px, py).
fn blit_tile(rgba: &mut [u8], atlas_width: u32, px: u32, py: u32, tile: &TileImage) {
    for y in 0..tile.height {
        let src_start: usize = (y * tile.width * 4) as usize;
        let src_end: usize = src_start + (tile.width * 4) as usize;
        let dst_start: usize = (((py + y) * atlas_width + px) * 4) as usize;
        let dst_end: usize = dst_start + (tile.width * 4) as usize;
        if src_end <= tile.rgba.len() && dst_end <= rgba.len() {
            rgba[dst_start..dst_end].copy_from_slice(&tile.rgba[src_start..src_end]);
        }
    }
}

/// The order tiles enter the shared shelf plan. The plan sorts tallest first
/// and keeps input order between equal heights, so the whole key, variant
/// included, breaks those ties: the tile map's own order differs per run.
fn packing_order(keys: impl IntoIterator<Item = TileKey>) -> Vec<TileKey> {
    let mut keys: Vec<TileKey> = keys.into_iter().collect();
    keys.sort_by_key(|key| (key.tile_id, key.sub_tile, key.variant));
    keys
}

#[cfg(all(test, tests_render_s_z))]
mod tests {
    use super::*;

    #[test]
    fn tmp_cliff_uses_opaque_columns_above_the_diamond() {
        let mut tile = TileImage {
            width: 60, height: 90, offset_x: 0, offset_y: -60,
            rgba: vec![0; 60*90*4], depth: vec![0; 60*90],
        };
        assert!(tmp_relief(&tile).is_none());
        for x in 30..60 {
            let edge = (x-30)/2;
            for row in edge..edge+60 {
                let i = row*60+x;
                tile.rgba[i*4+3] = 255;
                tile.depth[i] = 29-edge as u8;
            }
        }
        let profile = tmp_relief(&tile).unwrap();
        assert_eq!(profile[..30], [0;30]);
        assert_eq!(profile[30..], [60;30]);
        tile.rgba[4*(50*60+30)+3] = 0;
        assert_eq!(tmp_relief(&tile).unwrap()[30], 9);
    }

    /// Variants of one sub-tile pack in variant order whatever order the tile
    /// map hands them over, so the atlas layout is the same on every run.
    #[test]
    fn variants_of_one_sub_tile_pack_in_variant_order() {
        let key = |tile_id, sub_tile, variant| TileKey {
            tile_id,
            sub_tile,
            variant,
        };
        assert_eq!(
            packing_order([key(4, 1, 2), key(4, 1, 0), key(3, 9, 1), key(4, 1, 1)]),
            [key(3, 9, 1), key(4, 1, 0), key(4, 1, 1), key(4, 1, 2)]
        );
    }
}
