//! Shoreline admission for VERA's direct FPS vehicle drive.

use crate::map::resolved_terrain::ResolvedTerrainCell;
use crate::rules::{locomotor_type::SpeedType, terrain_rules::LandType};
use crate::util::lepton::LEPTONS_PER_CELL_I32;

// Half the existing FPS vehicle-to-vehicle minimum separation.
pub(super) const VEHICLE_BODY_RADIUS_LEPTONS: i32 = 88;

pub(super) fn shore_blocks_land_motion(cell: &ResolvedTerrainCell, speed_type: SpeedType) -> bool {
    cell.land_type == LandType::Water.as_index()
        || cell.base_land_type == LandType::Water.as_index()
        || (cell.land_type == LandType::Beach.as_index()
            && cell
                .speed_costs
                .cost_for_speed_type(speed_type)
                .is_none_or(|cost| f32::from_bits(cost.bits()) == 0.0))
}

pub(super) fn shore_admits_naval(cell: &ResolvedTerrainCell, speed_type: SpeedType) -> bool {
    cell.land_type == LandType::Water.as_index()
        || (speed_type == SpeedType::FloatBeach
            && cell.land_type == LandType::Beach.as_index()
            && cell
                .speed_costs
                .cost_for_speed_type(speed_type)
                .is_some_and(|cost| f32::from_bits(cost.bits()) != 0.0))
}

/// Test the hull along the movement segment, including diagonal movement.
/// Samples advance by at most one eighth of a tile along each axis, well
/// within the hull radius. A saved hull already overlapping a shore cell
/// can retreat or slide past it, provided it does not get closer to it.
pub(super) fn hull_clears_shore(
    from: [i32; 2],
    to: [i32; 2],
    blocked: impl Fn(i32, i32) -> bool,
) -> bool {
    const CELL: i32 = LEPTONS_PER_CELL_I32;
    const RADIUS: i32 = VEHICLE_BODY_RADIUS_LEPTONS;
    let delta = [
        i64::from(to[0]) - i64::from(from[0]),
        i64::from(to[1]) - i64::from(from[1]),
    ];
    let steps = delta[0]
        .unsigned_abs()
        .max(delta[1].unsigned_abs())
        .div_ceil((CELL / 8) as u64) as i64;

    for step in 1..=steps {
        let x = (i64::from(from[0]) + delta[0] * step / steps) as i32;
        let y = (i64::from(from[1]) + delta[1] * step / steps) as i32;
        for ry in (y - RADIUS).div_euclid(CELL)..=(y + RADIUS).div_euclid(CELL) {
            for rx in (x - RADIUS).div_euclid(CELL)..=(x + RADIUS).div_euclid(CELL) {
                let distance_squared = |[px, py]: [i32; 2]| {
                    let dx = i64::from(px - px.clamp(rx * CELL, (rx + 1) * CELL));
                    let dy = i64::from(py - py.clamp(ry * CELL, (ry + 1) * CELL));
                    dx * dx + dy * dy
                };
                let distance = distance_squared([x, y]);
                if distance < i64::from(RADIUS * RADIUS)
                    && distance < distance_squared(from)
                    && blocked(rx, ry)
                {
                    return false;
                }
            }
        }
    }
    true
}


// --- Direct-fire cover from the actual VXL renderer -------------------------
// One occupancy bit per voxel, shared between every instance of that limb.
// Never serialize client meshes or admit them to a network simulation.
use glam::{Mat4, Vec3};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct CoverGrid {
    cells: Arc<[u64]>,
    size: [usize; 3],
    inverse_scale: Vec3,
}

#[derive(Debug, Clone)]
pub struct CoverPart {
    grid: CoverGrid,
    world_to_grid: Mat4,
}

#[derive(Debug, Default)]
pub struct FpsCover {
    parts: std::collections::HashMap<u64, (Vec3, Vec<CoverPart>)>,
}

impl CoverGrid {
    pub fn new(grid: &[u16], size: [usize; 3], scale: [f32; 3]) -> Option<Self> {
        let scale = Vec3::from_array(scale);
        if size.contains(&0) || size.iter().product::<usize>() != grid.len()
            || !scale.is_finite() || scale.min_element() <= 0.0
        {
            return None;
        }
        let mut cells = vec![0u64; grid.len().div_ceil(64)];
        for (word, chunk) in cells.iter_mut().zip(grid.chunks(64)) {
            for (i, &value) in chunk.iter().enumerate() {
                *word |= u64::from(value != 0) << i;
            }
        }
        Some(Self { cells: cells.into(), size, inverse_scale: scale.recip() })
    }

    pub fn part(&self, model: Mat4) -> Option<CoverPart> {
        if !model.is_finite() || model.determinant() == 0.0 { return None; }
        let world_to_grid = Mat4::from_scale(self.inverse_scale) * model.inverse();
        world_to_grid.is_finite().then(|| CoverPart { grid: self.clone(), world_to_grid })
    }
}

impl CoverPart {
    // Keep the parameter in the caller's units (world depth or segment
    // fraction). Normalizing the local direction breaks scaled models.
    fn intersect(&self, origin: Vec3, direction: Vec3, max_t: f32) -> Option<f32> {
        let p = self.world_to_grid.transform_point3(origin);
        let d = self.world_to_grid.transform_vector3(direction);
        let [sx, sy, sz] = self.grid.size;
        let size = [sx as i32, sy as i32, sz as i32];
        let mut enter = 0.0f32;
        let mut exit = max_t;
        for axis in 0..3 {
            let end = size[axis] as f32;
            if d[axis].abs() < 1e-7 {
                if p[axis] < 0.0 || p[axis] >= end { return None; }
            } else {
                let a = -p[axis] / d[axis];
                let b = (end - p[axis]) / d[axis];
                enter = enter.max(a.min(b));
                exit = exit.min(a.max(b));
            }
        }
        if enter > exit { return None; }
        let mut cell = [0i32; 3];
        let mut step = [0i32; 3];
        let mut next = [f32::INFINITY; 3];
        let mut stride = [f32::INFINITY; 3];
        for axis in 0..3 {
            let x = p[axis] + d[axis] * enter;
            let initial = if d[axis] < 0.0 { x.ceil() as i32 - 1 } else { x.floor() as i32 };
            cell[axis] = initial.clamp(0, size[axis] - 1);
            if d[axis].abs() >= 1e-7 {
                step[axis] = if d[axis] > 0.0 { 1 } else { -1 };
                let edge = cell[axis] + i32::from(step[axis] > 0);
                next[axis] = (edge as f32 - p[axis]) / d[axis];
                stride[axis] = d[axis].abs().recip();
            }
        }
        for _ in 0..=sx + sy + sz {
            let [x, y, z] = cell;
            let idx = (x as usize * sy + y as usize) * sz + z as usize;
            if self.grid.cells[idx / 64] & (1u64 << (idx % 64)) != 0 {
                return Some(enter);
            }
            let t = next[0].min(next[1]).min(next[2]);
            if t > exit || !t.is_finite() { break; }
            for axis in 0..3 {
                if next[axis] == t {
                    cell[axis] += step[axis];
                    if cell[axis] < 0 || cell[axis] >= size[axis] { return None; }
                    next[axis] += stride[axis];
                }
            }
            enter = enter.max(t);
        }
        None
    }
}


/// A sliding road barrier in cell units. The rigid leaf descends into the
/// sill; the frame never moves. Both orientations share the same geometry.
#[derive(Clone, Copy)]
pub struct GatePose {
    pub frame: Mat4,
    pub lift: f32,
}

impl GatePose {
    pub const HEIGHT: f32 = 0.99;
    pub fn new(
        center: Vec3,
        footprint: [u16; 2],
        stages: i32,
        body: Option<i32>,
        built: f32,
    ) -> Self {
        let [w, h] = footprint;
        let stages = stages.clamp(2, 256);
        // Damaged SHP banks have a separator frame between strips.
        let stage = body.unwrap_or(0).max(0) % (stages + 1);
        let fraction = (stage as f32 / (stages - 1) as f32).min(1.);
        let rotate = if h > w {
            std::f32::consts::FRAC_PI_2
        } else {
            0.
        };
        let length = f32::from(w.max(h).max(1));
        let frame = Mat4::from_translation(center)
            * Mat4::from_rotation_y(rotate)
            * Mat4::from_scale(Vec3::new(length / 3., built.clamp(0.03, 1.), 1.));
        Self {
            frame,
            lift: 1. - fraction,
        }
    }

    pub(super) fn first_hit(self, origin: Vec3, dir: Vec3, max_t: f32) -> Option<f32> {
        self.cover()
            .iter()
            .filter_map(|part| part.intersect(origin, dir, max_t))
            .min_by(f32::total_cmp)
    }

    pub fn cover(self) -> Vec<crate::sim::world::CoverPart> {
        static UNIT: std::sync::OnceLock<crate::sim::world::CoverGrid> = std::sync::OnceLock::new();
        let block =
            UNIT.get_or_init(|| crate::sim::world::CoverGrid::new(&[1], [1; 3], [1.; 3]).unwrap());
        let mut parts = Vec::with_capacity(3);
        let mut add = |min, size| {
            if let Some(piece) =
                block.part(self.frame * Mat4::from_translation(min) * Mat4::from_scale(size))
            {
                parts.push(piece);
            }
        };
        for x in [-1.50, 1.10] {
            add(
                Vec3::new(x, 0., -0.245),
                Vec3::new(0.40, Self::HEIGHT, 0.49),
            );
        }
        if self.lift > 0. {
            add(
                Vec3::new(-1.1, 0., -0.092),
                Vec3::new(2.20, 0.78 * self.lift + 0.025, 0.184),
            );
        }
        parts
    }
}

impl FpsCover {
    pub fn insert(&mut self, id: u64, anchor: Vec3, parts: Vec<CoverPart>) {
        if !parts.is_empty() { self.parts.insert(id, (anchor, parts)); }
    }

    /// Called only after the broad box was hit. An absent mesh keeps the box.
    /// A ray through empty voxels continues to the next candidate.
    pub fn refine(&self, id: u64, origin: Vec3, dir: Vec3, max_t: f32, box_t: f32,
        live_anchor: Option<Vec3>) -> Option<f32> {
        let Some((drawn, parts)) = self.parts.get(&id) else { return Some(box_t) };
        let p = live_anchor.map_or(origin, |now| origin + (*drawn - now));
        parts.iter().filter_map(|part| part.intersect(p, dir, max_t)).min_by(f32::total_cmp)
    }
}

#[cfg(test)]
mod cover_tests {
    use super::*;

    #[test]
    fn the_visible_gap_between_parts_does_not_intercept() {
        let mut cells = vec![0; 5 * 3 * 9];
        for x in 0..5 {
            for z in 0..9 {
                if x == 2 || z == 8 || z == 0 { cells[(x * 3 + 1) * 9 + z] = 1; }
            }
        }
        let grid = CoverGrid::new(&cells, [5, 3, 9], [0.2, 0.3, 0.25]).unwrap();
        let model = Mat4::from_translation(Vec3::new(3., 0., 5.))
            * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let part = grid.part(model).unwrap();
        let cast = |x: f32, h: f32| part.intersect(Vec3::new(3. + x, h, 1.), Vec3::Z * 6., 1.);
        assert!(cast(0.1, 1.0).is_none());
        assert!(cast(0.5, 1.0).is_some());
        assert!(cast(0.1, 2.1).is_some());
        assert!(cast(0.5, 2.3).is_none());
        assert!(part.intersect(Vec3::new(3.5, 1., 8.), Vec3::NEG_Z, 1.).is_none());
        assert!(part.intersect(Vec3::new(3.5, 1., 8.), Vec3::NEG_Z, 6.).is_some());
    }

    #[test]
    fn a_rotated_car_blocks_the_cabin_but_not_air_over_the_hood() {
        let grid = CoverGrid::new(&[1, 0, 1, 1, 1, 0], [3, 1, 2], [0.4, 0.5, 0.25]).unwrap();
        let pose = Mat4::from_rotation_y(0.75) * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let car = grid.part(pose).unwrap();
        let cast = |x, z| car.intersect(pose.transform_point3(Vec3::new(x, -2., z)),
            pose.transform_vector3(Vec3::Y), 5.);
        assert!(cast(0.15, 0.36).is_none());
        assert!((cast(0.6, 0.36).unwrap() - 2.).abs() < 0.001);
        assert!(cast(0.15, 0.15).is_some());
    }
}
