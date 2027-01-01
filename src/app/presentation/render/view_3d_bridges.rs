//! Bridge geometry follows the live deck footprint, independently of 2D view culling.

use glam::{Mat4, Vec3};

use crate::app::presentation::instances::bridges::cell_overlay_y_offset;
use crate::map::bridge_facts::{BRIDGE_FLAG_ANCHOR_SELF, BRIDGE_FLAG_DESTROYED_OR_RAMP};
use crate::map::resolved_terrain::{BridgeDirection, ResolvedTerrainCell, ResolvedTerrainGrid};
use crate::map::terrain::{ELEVATION_TO_WORLD, HEIGHT_STEP, TILE_HEIGHT, TILE_WIDTH};
use crate::render::overlay_atlas::OverlaySpriteEntry;
use crate::render::world_3d::{BillboardInstanceGpu, VXL_TO_WORLD_SCALE};
use crate::rules::overlay_types::is_bridge_overlay_index;
use crate::sim::bridge_state::ordinary::standing;
use crate::sim::bridge_state::ramp_repair::Family;
use crate::sim::bridge_state::{Axis, DamageState, cell_render_state};
use crate::sim::overlay_grid::OverlayGrid;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Deck {
    raised: bool,
    wood: bool,
    along_x: bool,
    level: i16,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct DeckCell {
    deck: Deck,
    along: u16,
    across: u16,
    damaged: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DeckSpan {
    deck: Deck,
    along: (u16, u16),
    across: (u16, u16),
    damaged: bool,
}

impl DeckSpan {
    pub(super) fn cell_bounds(self) -> ((u16, u16), (u16, u16)) {
        if self.deck.along_x {
            (self.along, self.across)
        } else {
            (self.across, self.along)
        }
    }

    pub(super) fn raised(self) -> bool {
        self.deck.raised
    }

    // One SHP body for each longitudinal row. Do not stretch a single
    // damaged sprite (or its lane markings) over the entire bridge.
    pub(super) fn sections(self) -> impl Iterator<Item = (Self, bool)> {
        (self.along.0..=self.along.1).map(move |along| {
            let section = Self {
                along: (along, along),
                ..self
            };
            let pier = self.raised()
                && along - self.along.0 >= 2
                && self.along.1 - along >= 2
                && along % 4 == 0;
            (section, pier)
        })
    }

    pub(super) fn native_panel<'a>(
        self,
        pier: bool,
        terrain: &ResolvedTerrainGrid,
        overlays: &OverlayGrid,
        names: &std::collections::BTreeMap<u8, String>,
        high: Option<&'a crate::render::bridge_atlas::BridgeAtlas>,
        low: Option<&'a crate::render::overlay_atlas::OverlayAtlas>,
    ) -> Option<(
        crate::render::world_3d::BridgePanel,
        &'a crate::render::batch::BatchTexture,
        Mat4,
    )> {
        use crate::app::presentation::instances::bridges::compute_bridge_body_shp_frame;
        use crate::render::overlay_atlas::OverlaySpriteKey;
        use crate::render::world_3d::BridgePanel;
        let raised = self.raised();
        let along = self.along.0;
        let wood = self.deck.wood;
        let width = if raised { 4.0 } else { 3.0 };
        let model = self.model_for(
            ([-0.5, -1.75, -width / 2.0], [0.5, 0.25, width / 2.0]),
            width,
        )?;
        (self.across.0..=self.across.1).find_map(|across| {
            let (x, z) = if self.deck.along_x {
                (along, across)
            } else {
                (across, along)
            };
            let cell = terrain.cell(x, z)?;
            if raised && cell.bridge_flags() & BRIDGE_FLAG_ANCHOR_SELF == 0 {
                return None;
            }
            let overlay = overlays.cell(x, z);
            let name = names.get(&overlay.overlay_id?)?;
            let state = overlay.overlay_data;
            let (art, texture, along_x) = if raised {
                let atlas = high?;
                let frame = compute_bridge_body_shp_frame(state, x, z);
                let art = *atlas.body_entry(name, u16::from(frame))?;
                // Only the standard canvases have the native isometric origins.
                if frame >= 18 || art.pixel_size != (if wood { [253., 242.] } else { [180., 180.] })
                {
                    return None;
                }
                (art, &atlas.texture, frame < 9)
            } else {
                let atlas = low?;
                // The two flanking low-bridge cells can carry empty frames
                // 0 and 2. Frame 1 owns the complete transverse deck.
                let lookup = |frame| atlas.get(&OverlaySpriteKey { name: name.clone(), frame });
                let art = *lookup(i32::from(state)).or_else(|| lookup(1))?;
                if art.pixel_size[0] < 90.0 || art.pixel_size[1] < 45.0 {
                    return None;
                }
                (art, &atlas.texture, self.deck.along_x)
            };
            Some((
                BridgePanel {
                    wood,
                    raised,
                    along_x,
                    pier,
                    art,
                },
                texture,
                model,
            ))
        })
    }

    pub(super) fn is_multi_cell(self) -> bool {
        self.along.1 > self.along.0
    }

    pub(super) fn asset_keys(self) -> (&'static str, Option<&'static str>) {
        if self.deck.wood {
            (
                "BRIDGE_WOOD_INTACT",
                self.damaged.then_some("BRIDGE_WOOD_DAMAGED"),
            )
        } else {
            (
                "BRIDGE_CONCRETE_INTACT",
                self.damaged.then_some("BRIDGE_CONCRETE_DAMAGED"),
            )
        }
    }

    pub(super) fn break_edges(self, terrain: &ResolvedTerrainGrid) -> [Option<Vec3>; 2] {
        if !self.deck.raised {
            return [None; 2];
        }
        [(self.along.0, -1), (self.along.1, 1)].map(|(end, direction)| {
            let neighbor = u16::try_from(i32::from(end) + direction).ok()?;
            let collapsed = (self.across.0..=self.across.1).any(|across| {
                let (rx, ry) = if self.deck.along_x {
                    (neighbor, across)
                } else {
                    (across, neighbor)
                };
                terrain.cell(rx, ry).is_some_and(|cell| {
                    !cell.bridge_facts.has_structural_bridge()
                        && cell.bridge_flags() & BRIDGE_FLAG_DESTROYED_OR_RAMP != 0
                })
            });
            let along = f32::from(end) + if direction > 0 { 1.0 } else { 0.0 };
            let across = (f32::from(self.across.0) + f32::from(self.across.1) + 1.0) * 0.5;
            let (x, z) = if self.deck.along_x {
                (along, across)
            } else {
                (across, along)
            };
            collapsed
                .then(|| Vec3::new(x, f32::from(self.deck.level) * ELEVATION_TO_WORLD + 0.12, z))
        })
    }

    pub(super) fn model(self, bounds: ([f32; 3], [f32; 3])) -> Option<Mat4> {
        self.model_for(bounds, if self.deck.wood { 2.0 } else { 3.16 })
    }

    fn model_for(self, (min, max): ([f32; 3], [f32; 3]), target_across: f32) -> Option<Mat4> {
        let size_x = max[0] - min[0];
        let size_z = max[2] - min[2];
        if !size_x.is_finite() || !size_z.is_finite() || size_x <= 0.0 || size_z <= 0.0 {
            return None;
        }

        let midpoint = |(min, max)| (f32::from(min) + f32::from(max) + 1.0) * 0.5;
        let extent = |(min, max)| f32::from(max - min) + 1.0;
        // Concrete deck GLB (`BRIDGE_CONCRETE_INTACT.glb`) places its inner asphalt
        // lanes inside ~95.3% of total Z width, with concrete railings outside that.
        // Scaling across width to 3.16 aligns the 3.0-cell asphalt surface directly
        // with the shore ramp road (`land=1`) while seating the railings along curbs.
        let across_width = extent(self.across).min(target_across);
        // High bridges stamp 4 structural across slots `[anchor-2 ..= anchor+1]`
        // around a 3-lane shore ramp road `[anchor-1, anchor, anchor+1]` whose true
        // centerline is `anchor + 0.5`. The 4-cell midpoint is `anchor`, shifted 0.5
        // cells toward `Forward2`; restore exact `+0.5` road alignment.
        let across_center = if self.deck.raised && self.across.1.saturating_sub(self.across.0) == 3
        {
            midpoint(self.across) + 0.5
        } else {
            midpoint(self.across)
        };
        let (cx, cz) = if self.deck.along_x {
            (midpoint(self.along), across_center)
        } else {
            (across_center, midpoint(self.along))
        };
        let yaw = if self.deck.along_x {
            0.0
        } else {
            std::f32::consts::FRAC_PI_2
        };
        // The supplied GLBs put the road surface at local Y=0. The small
        // offset keeps the road clear of coplanar terrain under low bridges.
        let y = f32::from(self.deck.level) * ELEVATION_TO_WORLD + 0.04;
        let authored_center = Vec3::new((min[0] + max[0]) * 0.5, 0.0, (min[2] + max[2]) * 0.5);
        Some(
            Mat4::from_translation(Vec3::new(cx, y, cz))
                * Mat4::from_rotation_y(yaw)
                * Mat4::from_scale(Vec3::new(
                    extent(self.along) / size_x,
                    1.0,
                    across_width / size_z,
                ))
                * Mat4::from_translation(-authored_center),
        )
    }
}

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn deck_cell_for(
    cell: &ResolvedTerrainCell,
    terrain: &ResolvedTerrainGrid,
    overlays: &OverlayGrid,
    names: &std::collections::BTreeMap<u8, String>,
) -> Option<DeckCell> {
    let coord = (cell.rx, cell.ry);
    let facts = &cell.bridge_facts;
    let (deck, damaged) = if facts.has_structural_bridge() {
        let anchor = if facts.raw_flags & BRIDGE_FLAG_ANCHOR_SELF != 0 {
            coord
        } else {
            facts.anchor?.anchor
        };
        let owner = terrain.cell(anchor.0, anchor.1)?;
        let overlay = overlays.cell(anchor.0, anchor.1);
        let id = overlay.overlay_id?;
        let name = names.get(&id)?;
        if !crate::render::bridge_atlas::is_high_bridge_body_identity(id, name) {
            return None;
        }
        let along_x = match BridgeDirection::from_overlay_id(id) {
            BridgeDirection::EastWest => true,
            BridgeDirection::NorthSouth => false,
            BridgeDirection::Low => return None,
        };
        let (state, _) = cell_render_state(overlay, owner.bridge_flags())?;
        (
            Deck {
                raised: true,
                wood: starts_with_ignore_ascii_case(name, "BRIDGEB") || matches!(id, 237 | 238),
                along_x,
                level: i16::from(owner.high_bridge_art_base_level() as i8) + 4,
            },
            !matches!(state, DamageState::Healthy { .. }),
        )
    } else {
        let overlay = overlays.cell(cell.rx, cell.ry);
        let id_u8 = overlay.overlay_id?;
        let name = names.get(&id_u8)?;
        let is_low_bridge_name = (starts_with_ignore_ascii_case(name, "LOBRDG")
            && !starts_with_ignore_ascii_case(name, "LOBRDGE"))
            || (starts_with_ignore_ascii_case(name, "LOBRDB")
                && !starts_with_ignore_ascii_case(name, "LOBRDGB"));
        if !is_low_bridge_name {
            return None;
        }
        let id = i32::from(id_u8);
        let wood = standing(id, Family::Low) || starts_with_ignore_ascii_case(name, "LOBRDG");
        if cell.slope_type != 0 || !(standing(id, Family::Low) || standing(id, Family::High)) {
            return None;
        }
        let (state, axis) = cell_render_state(overlay, facts.raw_flags)?;
        // Ordinary overlay axes are transverse to the deck.
        (
            Deck {
                raised: false,
                wood,
                along_x: axis == Axis::NS,
                level: i16::from(cell.level as i8),
            },
            !matches!(state, DamageState::Healthy { .. }),
        )
    };
    let (along, across) = if deck.along_x {
        coord
    } else {
        (coord.1, coord.0)
    };
    Some(DeckCell {
        deck,
        along,
        across,
        damaged,
    })
}

#[allow(dead_code)]
pub(super) fn deck_spans(
    terrain: &ResolvedTerrainGrid,
    overlays: &OverlayGrid,
    names: &std::collections::BTreeMap<u8, String>,
) -> Vec<DeckSpan> {
    let cells = terrain
        .iter()
        .filter_map(|cell| deck_cell_for(cell, terrain, overlays, names));
    merge_spans(cells.collect())
}

pub(super) fn deck_spans_for_cells(
    terrain: &ResolvedTerrainGrid,
    overlays: &OverlayGrid,
    names: &std::collections::BTreeMap<u8, String>,
    bridge_cells: &[(u16, u16)],
) -> Vec<DeckSpan> {
    let cells = bridge_cells
        .iter()
        .filter_map(|&(rx, ry)| terrain.cell(rx, ry))
        .filter_map(|cell| deck_cell_for(cell, terrain, overlays, names));
    merge_spans(cells.collect())
}

fn merge_spans(mut cells: Vec<DeckCell>) -> Vec<DeckSpan> {
    cells.sort_unstable();
    let mut rows: Vec<DeckSpan> = Vec::new();
    for DeckCell {
        deck,
        along,
        across,
        damaged,
    } in cells
    {
        if let Some(row) = rows.last_mut()
            && row.deck == deck
            && row.along.0 == along
            && row.across.1.checked_add(1) == Some(across)
        {
            row.across.1 = across;
            row.damaged |= damaged;
        } else {
            rows.push(DeckSpan {
                deck,
                along: (along, along),
                across: (across, across),
                damaged,
            });
        }
    }

    // Neighboring rows must share the same edges. A collapsed cell or a
    // separate deck at another elevation must never be filled by a bounding box.
    rows.sort_unstable_by_key(|row| (row.deck, row.across, row.along));
    let mut spans: Vec<DeckSpan> = Vec::new();
    for row in rows {
        if let Some(span) = spans.last_mut()
            && span.deck == row.deck
            && span.across == row.across
            && span.along.1.checked_add(1) == Some(row.along.0)
        {
            span.along.1 = row.along.1;
            span.damaged |= row.damaged;
        } else {
            spans.push(row);
        }
    }
    spans
}

pub(super) fn is_bridge_overlay(id: u8, name: Option<&str>) -> bool {
    // Prefer authoritative overlay name when available so mod-shifted indices
    // (e.g. fences, pallets, decor) are NEVER misclassified as bridges!
    if let Some(name) = name {
        return starts_with_ignore_ascii_case(name, "LOBRDG")
            || starts_with_ignore_ascii_case(name, "LOBRDB")
            || crate::render::bridge_atlas::is_high_bridge_body_name(name);
    }
    is_bridge_overlay_index(id)
}

pub(super) fn fallback_billboard(
    cell: &ResolvedTerrainCell,
    id: u8,
    state: u8,
    art: &OverlaySpriteEntry,
    deck_lift: f32,
    ground_y: f32,
    tint: [f32; 3],
) -> BillboardInstanceGpu {
    // Invert the native isometric X/Y offsets from the sprite's bottom center.
    // Billboard origin is the bottom edge, with axes parallel to the ground.
    let [width, height] = art.pixel_size;
    let sx = (art.offset_x + width * 0.5) / (TILE_WIDTH * 0.5);
    let sy = (art.offset_y
        + height
        + cell_overlay_y_offset(id, cell.bridge_flags(), state)
        + deck_lift * HEIGHT_STEP)
        / (TILE_HEIGHT * 0.5);
    BillboardInstanceGpu {
        anchor_world: [
            f32::from(cell.rx) + 0.5 + (sx + sy) * 0.5,
            ground_y + deck_lift * ELEVATION_TO_WORLD + 0.025,
            f32::from(cell.ry) + 0.5 + (sy - sx) * 0.5,
        ],
        size_world: [
            width * VXL_TO_WORLD_SCALE,
            height * (2.0 * VXL_TO_WORLD_SCALE),
        ],
        uv_origin: art.uv_origin,
        uv_size: art.uv_size,
        tint_alpha: [tint[0], tint[1], tint[2], 1.0],
        source_palette: 0,
        tilt_up_blend: -1.0,
    }
}

#[cfg(all(test, tests_app_presentation_render))]
mod tests {
    use super::*;

    #[test]
    fn bridge_spans_keep_a_missing_deck_row_open() {
        let deck = Deck {
            raised: true,
            wood: false,
            along_x: true,
            level: 4,
        };
        let cells = [5, 6, 8].into_iter().flat_map(|along| {
            (10..=12).map(move |across| DeckCell {
                deck,
                along,
                across,
                damaged: along == 6,
            })
        });
        let spans = merge_spans(cells.collect());
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].cell_bounds(), ((5, 6), (10, 12)));
        assert_eq!(spans[1].cell_bounds(), ((8, 8), (10, 12)));
        assert_eq!(spans[0].asset_keys().1, Some("BRIDGE_CONCRETE_DAMAGED"));
        assert_eq!(spans[1].asset_keys().1, None);
    }

    #[test]
    fn bridge_model_centers_authored_bounds_on_the_native_axis() {
        let span = DeckSpan {
            deck: Deck {
                raised: false,
                wood: true,
                along_x: false,
                level: 0,
            },
            along: (10, 17),
            across: (30, 32),
            damaged: false,
        };
        let model = span.model(([2.0, -3.0, 3.0], [10.0, 1.0, 6.0])).unwrap();
        let corner = model.transform_point3(Vec3::new(2.0, 0.0, 3.0));
        let opposite = model.transform_point3(Vec3::new(10.0, 0.0, 6.0));
        // Across spans 30..=32 (center 31.5), narrowed to wooden deck width 2.0 -> [30.5, 32.5].
        assert!(corner.abs_diff_eq(Vec3::new(30.5, 0.04, 18.0), 0.0001));
        assert!(opposite.abs_diff_eq(Vec3::new(32.5, 0.04, 10.0), 0.0001));
    }

    #[test]
    fn concrete_bridge_model_matches_road_width_inside_four_structural_cells() {
        let span = DeckSpan {
            deck: Deck {
                raised: true,
                wood: false,
                along_x: true,
                level: 4,
            },
            along: (20, 27),
            across: (40, 43),
            damaged: false,
        };
        let sections: Vec<_> = span.sections().collect();
        assert_eq!(sections.len(), 8);
        assert_eq!(sections.iter().filter(|(_, pier)| *pier).count(), 1);
        for (i, (section, _)) in sections.iter().enumerate() {
            let m = section.model_for(([-0.5, -1.75, -2.0], [0.5, 0.25, 2.0]), 4.0).unwrap();
            let start = m.transform_point3(Vec3::new(-0.5, 0.0, 0.0));
            let end = m.transform_point3(Vec3::new(0.5, 0.0, 0.0));
            assert_eq!((start.x, end.x), (20.0 + i as f32, 21.0 + i as f32));
            assert_eq!(start.z, 42.5);
        }
        let model = span.model(([-6.0, -1.0, -2.5], [6.0, 1.0, 2.5])).unwrap();
        let min_edge = model.transform_point3(Vec3::new(-6.0, 0.0, -2.5));
        let max_edge = model.transform_point3(Vec3::new(6.0, 0.0, 2.5));
        // 4 structural cells (40..=43 -> anchor 42 -> road center 42.5),
        // concrete width 3.16 -> [40.92, 44.08] matching the [41.0, 44.0] ramp road.
        assert!(min_edge.abs_diff_eq(
            Vec3::new(20.0, 4.0 * ELEVATION_TO_WORLD + 0.04, 40.92),
            0.001
        ));
        assert!(max_edge.abs_diff_eq(
            Vec3::new(28.0, 4.0 * ELEVATION_TO_WORLD + 0.04, 44.08),
            0.001
        ));
    }
}
