//! Live SHP-atlas growth: the SHP sprites a match draws after map load,
//! rasterized on a worker thread so the frame that first shows a new object
//! type does not wait for its raster. Voxel pictures need no growth: the
//! unit atlas draws each one the first time a frame asks for it
//! ([`crate::render::unit_atlas::UnitAtlas::get`]).
//!
//! [`EntityAtlasGrowth::start`] checks coverage per object type, prepares the
//! missing keys on the calling thread, where Rules, ART and the asset manager
//! stay, and hands the raster to a worker. [`EntityAtlasGrowth::publish`]
//! completes a finished raster into the atlas it was prepared against. One
//! growth runs at a time; the atlas is checked again once it publishes.
//! Between those full checks, [`EntityAtlasCheck`] checks only the objects
//! whose look changed, and asks for a full check when one is not covered.
//!
//! Until a growth lands, the sprites it carries are missing from the picture,
//! so a new object type appears a few frames late. This is a
//! presentation-only difference, since gamemd has no atlas and draws from its
//! files on first use; the simulation never reads these atlases.

use std::sync::mpsc;

use crate::assets::asset_manager::AssetManager;
use crate::assets::pal_file::Palette;
use crate::map::houses::HouseColorMap;
use crate::render::batch::BatchRenderer;
use crate::render::sprite_atlas::{
    self, PreparedSpriteAtlas, ShpAtlasUpload, ShpRasterOutput, ShpRasterWork, SpriteAtlas,
};
use crate::render::unit_atlas::{self, UnitAtlas};
use crate::rules::ruleset::RuleSet;
use crate::sim::Touched;
use crate::sim::world::{ChangedLooks, Simulation};
use crate::util::time::Instant;

/// What a growth is prepared from: the world, its rules and files, and the
/// match's colours and theater.
pub(crate) struct GrowthSource<'a> {
    pub(crate) sim: &'a Simulation,
    pub(crate) rules: Option<&'a RuleSet>,
    pub(crate) asset_manager: &'a AssetManager,
    pub(crate) house_colors: &'a HouseColorMap,
    pub(crate) theater_name: &'a str,
    pub(crate) theater_ext: &'a str,
    /// The device's 2D texture limit, which bounds the SHP palette rows.
    pub(crate) max_texture_dimension_2d: u32,
}

/// The growth running for a match's SHP atlas.
#[derive(Default)]
pub(crate) struct EntityAtlasGrowth {
    /// Background mmap prefault pass warming cold MIX pages before
    /// `prepare_sprite_atlas` touches headers on the main thread.
    prefault: Option<mpsc::Receiver<()>>,
    /// Set once `prefault` finishes so the immediately following `start()`
    /// runs `prepare_sprite_atlas` directly without re-spawning a prefault.
    prefault_ready: bool,
    /// Cached `(theater_name, unit_palette, iso_palette)` so incremental
    /// refreshes don't re-read and re-log theater palettes every time.
    cached_palettes: Option<(String, Palette, Palette)>,
    sprite: Option<Growth<ShpRasterOutput, ShpAtlasUpload>>,
    /// Growths published so far. Each one draws sprites the previous picture
    /// lacked, so the redraw gate keys on it.
    published: u64,
}

/// One atlas's raster running on a worker, and the state it publishes with.
struct Growth<Output, Upload> {
    raster: mpsc::Receiver<Output>,
    upload: Upload,
    began: Instant,
    prepare_ms: f64,
}

fn elapsed_ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// What the entity atlases are still to be checked against: the objects whose
/// look changed since the last check ([`Simulation::take_looks`]), the
/// FoggedObject records stored since, and the house colours it used. A tick
/// that changes no look checks nothing; a death or a move changes none.
/// [`Self::finds_miss`] asks for [`EntityAtlasGrowth::start`]'s full check
/// only when a changed look is not covered, the colours changed, or a log
/// lost track (a fresh or restored world).
pub(crate) struct EntityAtlasCheck {
    entities: Touched,
    anims: Touched,
    /// The last FoggedObject record checked. Records never change once stored
    /// and their ids only grow, so the new ones lie above it.
    fogged_through: u64,
    /// The colours of the last check; `None` before the first.
    house_colors: Option<HouseColorMap>,
}

impl Default for EntityAtlasCheck {
    /// A new check knows nothing, so its first asks for the full one.
    fn default() -> Self {
        Self {
            entities: Touched::All,
            anims: Touched::All,
            fogged_through: 0,
            house_colors: None,
        }
    }
}

impl EntityAtlasCheck {
    /// Add a tick's changed looks to those still to check.
    pub(crate) fn note(&mut self, looks: ChangedLooks) {
        self.entities.absorb(looks.entities);
        self.anims.absorb(looks.anims);
    }

    /// Whether the atlases may lack something `sim` now draws: a changed look
    /// or a new FoggedObject record they do not cover, or anything at all once
    /// a log lost track or the colours changed.
    pub(crate) fn finds_miss(
        &self,
        sim: &Simulation,
        rules: Option<&RuleSet>,
        sprite_atlas: Option<&SpriteAtlas>,
        unit_atlas: Option<&UnitAtlas>,
        house_colors: &HouseColorMap,
    ) -> bool {
        let (Touched::Ids(entities), Touched::Ids(anims)) = (&self.entities, &self.anims) else {
            return true;
        };
        if self.house_colors.as_ref() != Some(house_colors) {
            return true;
        }
        let objects: Vec<_> = entities
            .iter()
            .filter_map(|&id| sim.entities().get(id))
            .collect();
        let anims: Vec<_> = anims.iter().filter_map(|&id| sim.anim(id)).collect();
        let records = sim
            .fog()
            .fogged_objects()
            .range(self.fogged_through.saturating_add(1)..)
            .map(|(_, record)| record);
        !(sprite_atlas::atlas_covers_changes(
            sprite_atlas,
            &objects,
            &anims,
            records,
            sim.interner(),
            rules,
            house_colors,
        ) && unit_atlas::atlas_covers_objects(
            unit_atlas,
            objects.iter().copied(),
            rules,
            Some(sim.interner()),
        ))
    }

    /// The atlases were checked against all of `sim` in `house_colors`:
    /// nothing is left to check.
    pub(crate) fn checked(&mut self, sim: &Simulation, house_colors: &HouseColorMap) {
        for log in [&mut self.entities, &mut self.anims] {
            match log {
                Touched::Ids(ids) => ids.clear(),
                all => *all = Touched::Ids(Vec::new()),
            }
        }
        self.fogged_through = sim
            .fog()
            .fogged_objects()
            .last_key_value()
            .map_or(0, |(&id, _)| id);
        if self.house_colors.as_ref() != Some(house_colors) {
            self.house_colors = Some(house_colors.clone());
        }
    }
}

impl EntityAtlasGrowth {
    /// Start a growth, unless one is running, when the atlas lacks an object
    /// (type, house colour), an AnimClass colour remap, the harvest overlay
    /// or a FoggedObject frame the world now draws. The checks are per object
    /// type, never per sprite key, but walk the whole world: the tick asks
    /// for this only when [`EntityAtlasCheck`] finds a miss.
    pub(crate) fn start(&mut self, source: &GrowthSource, sprite_atlas: Option<&SpriteAtlas>) {
        let sim = source.sim;
        if self.sprite.is_some() || self.prefault.is_some() {
            return;
        }
        // Map load collects the same coverage (`prepare_presentation_manifest`).
        let coverage =
            sprite_atlas::EntityAtlasCoverage::collect(sim, source.rules, source.house_colors);
        if sprite_atlas::atlas_covers_world(
            sprite_atlas,
            sim.entities(),
            source.house_colors,
            &coverage.extra_types,
            &coverage.anim_remap_keys,
            Some(sim.interner()),
        ) && sprite_atlas::atlas_covers_sprite_keys(
            sprite_atlas,
            &coverage.frozen_keys,
            source.rules,
        ) {
            self.prefault_ready = false;
            return;
        }
        // On native incremental refreshes, warm cold MIX mmap pages on a
        // background worker first so `prepare_sprite_atlas` never stalls the
        // main thread on OS disk page-faults.
        #[cfg(not(all(feature = "wasm", target_arch = "wasm32", target_os = "unknown")))]
        if !self.prefault_ready
            && let Some(existing) = sprite_atlas
        {
            let sources = sprite_atlas::collect_growth_prefault_sources(
                sim.entities(),
                source.asset_manager,
                source.theater_ext,
                source.theater_name,
                source.rules,
                source.rules.map(|rules| rules.art()),
                source.house_colors,
                &coverage.extra_types,
                &coverage.frozen_keys,
                existing,
                Some(sim.interner()),
            );
            if !sources.is_empty() {
                let (tx, rx) = mpsc::channel();
                if std::thread::Builder::new()
                    .name("shp-atlas-prefault".into())
                    .spawn(move || {
                        let mut acc = 0u8;
                        for bytes in sources {
                            let slice: &[u8] = bytes.as_ref();
                            let mut off = 0usize;
                            while off < slice.len() {
                                acc = acc.wrapping_add(slice[off]);
                                off += 4096;
                            }
                            if let Some(&last) = slice.last() {
                                acc = acc.wrapping_add(last);
                            }
                        }
                        std::hint::black_box(acc);
                        let _ = tx.send(());
                    })
                    .is_ok()
                {
                    self.prefault = Some(rx);
                    return;
                }
            }
        }
        self.prefault_ready = false;

        // Growth pages must key on the palettes the load-time pages used.
        let palettes_hit = self
            .cached_palettes
            .as_ref()
            .is_some_and(|(name, _, _)| name.eq_ignore_ascii_case(source.theater_name));
        if !palettes_hit {
            let Some((palette, cell_palette)) =
                crate::map::theater::load_theater_unit_and_iso_palettes(
                    source.asset_manager,
                    source.theater_name,
                )
            else {
                log::warn!("Sprite atlas refresh skipped: theater palettes not found");
                return;
            };
            self.cached_palettes = Some((source.theater_name.to_string(), palette, cell_palette));
        }
        let (_, palette, cell_palette) = self
            .cached_palettes
            .as_ref()
            .expect("cached theater palettes populated above");
        log::info!("Refreshing the sprite atlas: new SHP object types or colour remaps");
        let began = Instant::now();
        let prepared = sprite_atlas::prepare_sprite_atlas(
            source.max_texture_dimension_2d,
            sim.entities(),
            source.asset_manager,
            palette,
            source.theater_ext,
            source.theater_name,
            source.rules,
            source.rules.map(|rules| rules.art()),
            source.house_colors,
            &coverage.extra_types,
            &coverage.anim_remap_keys,
            &coverage.cell_drawer_type_ids,
            &coverage.frozen_keys,
            Some(cell_palette),
            sprite_atlas,
            Some(sim.interner()),
        );
        match prepared {
            PreparedSpriteAtlas::Unchanged => {}
            PreparedSpriteAtlas::Abandoned(failure) => {
                log::warn!("{failure}; keeping the previous valid sprite atlas");
            }
            PreparedSpriteAtlas::Raster(work, upload) => self.grow_sprites(work, upload, began),
        }
    }

    /// Hand a prepared SHP raster to a worker as the sprite atlas's growth.
    fn grow_sprites(&mut self, work: ShpRasterWork, upload: ShpAtlasUpload, began: Instant) {
        match work.spawn() {
            Ok(raster) => {
                self.sprite = Some(Growth {
                    raster,
                    upload,
                    began,
                    prepare_ms: elapsed_ms(began),
                });
            }
            Err(err) => log::error!("Sprite atlas growth not started: {err}"),
        }
    }

    /// Test hook: a sprite growth from a raster the test prepared.
    #[cfg(test)]
    pub(crate) fn grow_sprites_for_test(&mut self, work: ShpRasterWork, upload: ShpAtlasUpload) {
        self.grow_sprites(work, upload, Instant::now());
    }

    /// Complete a finished growth into the atlas it was prepared against;
    /// `wait` blocks for a running one. Whether it published: the caller then
    /// starts the growth the world still needs. A growth that leaves its
    /// atlas as it was, such as an abandoned SHP refresh, is not published;
    /// the sim tick's next refresh retries it, so a waiting publish never
    /// restarts it for ever.
    pub(crate) fn publish(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: &BatchRenderer,
        sprite_atlas: &mut Option<SpriteAtlas>,
        wait: bool,
    ) -> bool {
        if let Some(rx) = &self.prefault {
            let done = if wait {
                rx.recv().map_err(|_| mpsc::TryRecvError::Disconnected)
            } else {
                rx.try_recv()
            };
            match done {
                Ok(()) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.prefault = None;
                    self.prefault_ready = true;
                    // Ask the caller (`publish_entity_atlas_growth`) to invoke
                    // `refresh_entity_atlases` now that the pages are warm.
                    return true;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
            }
        }
        let published = self.published;
        if let Some((growth, output)) = finished(&mut self.sprite, wait)
            && growth.publish("Sprite", output, |upload, output| {
                upload.finish(device, queue, batch, output, sprite_atlas)
            })
        {
            self.published += 1;
        }
        self.published != published
    }

    /// Drop the running growth unpublished. Called wherever the atlas it was
    /// prepared against is freed or replaced.
    pub(crate) fn cancel(&mut self) {
        self.prefault = None;
        self.prefault_ready = false;
        self.cached_palettes = None;
        self.sprite = None;
    }

    pub(crate) fn published(&self) -> u64 {
        self.published
    }

    #[cfg(test)]
    pub(crate) fn running(&self) -> bool {
        self.sprite.is_some() || self.prefault.is_some()
    }
}

/// Take `growth` once its raster has finished; `wait` blocks for it.
fn finished<Output, Upload>(
    growth: &mut Option<Growth<Output, Upload>>,
    wait: bool,
) -> Option<(Growth<Output, Upload>, Output)> {
    let raster = &growth.as_ref()?.raster;
    let output = if wait {
        raster.recv().map_err(|_| mpsc::TryRecvError::Disconnected)
    } else {
        raster.try_recv()
    };
    match output {
        Ok(output) => Some((growth.take()?, output)),
        Err(mpsc::TryRecvError::Empty) => None,
        // A raster that panics on its worker ends the match, as the
        // synchronous refresh did.
        Err(mpsc::TryRecvError::Disconnected) => {
            panic!("an entity atlas raster worker ended without its output")
        }
    }
}

impl<Output, Upload> Growth<Output, Upload> {
    /// Complete `output` through `finish`, which says whether it changed the
    /// atlas, and log the calling thread's share.
    fn publish(
        self,
        atlas: &str,
        output: Output,
        finish: impl FnOnce(Upload, Output) -> bool,
    ) -> bool {
        let publishing = Instant::now();
        let published = finish(self.upload, output);
        log::info!(
            "{atlas} atlas growth {} {:.1} ms after it began; main thread: \
             {:.1} ms preparing, {:.1} ms publishing",
            if published {
                "published"
            } else {
                "changed nothing"
            },
            elapsed_ms(self.began),
            self.prepare_ms,
            elapsed_ms(publishing),
        );
        published
    }
}
