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
