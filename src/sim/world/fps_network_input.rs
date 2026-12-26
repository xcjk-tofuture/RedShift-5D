//! Lockstep FPS input: each controller has independent weapon & driving state.
//! World effects and bullets remain in the shared world and step once per tick.
use super::{FpsAircraftRtbState, FpsBullet, FrameEffects, Simulation};
use crate::rules::{overlay_types::OverlayTypeRegistry, ruleset::RuleSet};
use crate::sim::{command::FpsInput, intern::InternedId};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

type Motion = (f32, f32, u16);
type Aim = (u64, [f32; 3], [f32; 3], Option<[f32; 3]>, Option<u64>);

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct NetworkDrivers(BTreeMap<i8, Driver>);

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Driver {
    actor: u64,
    motion: Option<Motion>,
    turn_for_shot: bool,
    /// Actual XY displacement of this pilot during its last committed step.
    /// A retained Walk order or a blocked movement key is not a footstep.
    moved: bool,
    firing: bool,
    force: bool,
    cooldown: u16,
    /// Deployment persists across idle/locomotor callbacks until another G.
    infantry_deployed: bool,
    fire_frame: Option<u32>,
    // Refreshing aim and pulling the trigger are separate from weapon ROF.
    // A lost focus/release cannot cause a pilot to keep firing indefinitely.
    repeat: Option<(Option<u64>, [f32; 3], u32)>,
    teleport_at: u64,
    infantry_fire: Option<u64>,
    landed: bool,
    rtb: Option<FpsAircraftRtbState>,
    miner: Option<(u64, u64)>,
    magnet: Option<(u64, Option<u64>, [f32; 3])>,
    held: Option<u64>,
    magnet_cd: u8,
    passengers: Option<Aim>,
    recent: Option<(u64, u64)>,
}

impl NetworkDrivers {
    pub(super) fn moved(&self, actor: u64) -> bool {
        self.0.values().any(|d| d.actor == actor && d.moved)
    }

    pub(super) fn holding(&self, actor: u64) -> bool {
        self.0.values().any(|d| d.held == Some(actor))
    }
}

impl Driver {
    // Scope only the pilot-specific scratch slots of the existing direct-control
    // adapters. No client view, network source mapping or command queue changes.
    fn swap(&mut self, world: &mut Simulation) {
        use std::mem::swap;
        swap(&mut self.motion, &mut world.fps_direct_move);
        swap(&mut self.firing, &mut world.fps_firing_held);
        swap(&mut self.force, &mut world.fps_force_fire_held);
        swap(&mut self.cooldown, &mut world.fps_fire_cooldown_ticks);
        swap(
            &mut self.infantry_fire,
            &mut world.fps_pending_infantry_fire,
        );
        swap(&mut self.landed, &mut world.fps_air_landed);
        swap(&mut self.rtb, &mut world.fps_aircraft_rtb);
        swap(&mut self.miner, &mut world.fps_miner_auto_return);
        swap(&mut self.magnet, &mut world.fps_magnet_beam);
        swap(&mut self.held, &mut world.fps_magnet_held);
        swap(&mut self.magnet_cd, &mut world.fps_magnet_cooldown);
        swap(&mut self.passengers, &mut world.fps_open_topped_last_aim);
        swap(&mut self.recent, &mut world.fps_recent_target);
    }
}

impl Simulation {
    pub fn network_pilot_fire_frame(&self, source: i8) -> Option<u32> {
        self.network_drivers.0.get(&source)?.fire_frame
    }

    pub fn network_pilot_air_landed(&self, source: i8) -> bool {
        self.network_drivers
            .0
            .get(&source)
            .is_some_and(|d| d.landed)
    }

    pub(super) fn fps_damage_owner(&self, owner: InternedId) -> InternedId {
        if self.network_crew_active() {
            owner
        } else {
            self.session.current_house().unwrap_or(owner)
        }
    }

    /// Ordinary Stop keeps the step already paid for. Direct steering can
    /// take a unit many cells away from that step, so on handoff release
    /// its old reservation and force the next path to start at the unit.
    pub(super) fn take_direct_steering(&mut self, actor: u64, rules: &RuleSet) {
        use crate::rules::locomotor_type::LocomotorKind;
        use crate::sim::movement::track_process::TrackFamily;
        let Some(unit) = self.substrate.entities.get(actor) else { return };
        if unit.lift.swap_active() || unit.active_tube().is_some() { return; }
        if let Some(loco) = unit.locomotor.as_ref() {
            let reserved = match loco.active_kind() {
                LocomotorKind::Walk | LocomotorKind::Mech => loco.step_head().is_some(),
                kind => TrackFamily::from_kind(kind).and_then(|f| loco.track_head(f)).is_some(),
            };
            if reserved {
                self.locomotor_mark_all_occupation_bits(actor, false, rules.ares_form());
            }
        }
        self.substrate.foot_clear_all_tarcom(actor);
        let hull = self.fps_hull_steering(actor);
        let now = self.session.binary_frame();
        if let Some(unit) = self.substrate.entities.get_mut(actor) {
            if hull {
                // Freeze an unfinished RTS turn at its current heading.
                let heading = unit.body_facing.current(now);
                unit.body_facing.set(heading, now);
            }
            unit.navigation.clear_nav_list();
            unit.navigation.stop_moving();
            unit.navigation.store_nav_com(None);
            unit.clear_live_path_head();
            let Some(loco) = unit.locomotor.as_mut() else { return };
            match loco.active_kind() {
                LocomotorKind::Walk | LocomotorKind::Mech => {
                    loco.set_step_head(None);
                    loco.stop_walk();
                }
                kind => {
                    if let Some(family) = TrackFamily::from_kind(kind)
                        && let Some(mut progress) = loco.track_progress(family)
                    {
                        loco.store_track_head(family, None);
                        loco.store_track_valid(family, false);
                        loco.store_track_destination(family, None);
                        progress.retire_selector();
                        loco.store_track_progress(family, progress);
                    }
                }
            }
        }
    }

    pub(super) fn begin_pilot_path(&mut self, actor: u64) {
        let Some(unit) = self.substrate.entities.get(actor) else { return };
        if !self.is_network_hero(actor) {
            if let Some(ai) = self.crew.operators.get_mut(&unit.owner()) {
                ai.reserve_walk(actor);
            }
            return;
        }
        self.crew.paths.insert(actor,
            crate::sim::movement::ground_pose::position_world_xy(&unit.position));
        if let Some(d) = self.network_drivers.0.values_mut().find(|d| d.actor == actor) {
            d.motion = None;
            d.turn_for_shot=false;
            d.moved = false;
            d.repeat = None;
            d.firing = false;
            d.force = false;
            d.infantry_fire = None;
            d.passengers = None;
            // Carry an unfinished FPS reload into the first native shot.
            let now = self.session.binary_frame() as i32;
            if d.cooldown > 0 && let Some(e) = self.substrate.entities.get_mut(actor)
                && i32::from(d.cooldown) > e.seldom.rearm_timer.remaining(now)
            {
                e.seldom.rearm_timer.start(now, i32::from(d.cooldown));
            }
        }
    }

    pub(super) fn end_pilot_path(&mut self, actor: u64) {
        self.crew.paths.remove(&actor);
        if let Some(d) = self.network_drivers.0.values_mut().find(|d| d.actor == actor) {
            d.motion = None;
            d.turn_for_shot=false;
            d.moved = false;
        }
        if let Some(unit) = self.substrate.entities.get(actor)
            && let Some(ai) = self.crew.operators.get_mut(&unit.owner())
        {
            ai.release_walk(actor);
        }
    }

    pub(super) fn retire_network_driver(&mut self, source: i8) {
        if let Some(actor) = self.network_pilot_actor(source) {
            self.crew.paths.remove(&actor);
        }
        if let Some(mut driver) = self.network_drivers.0.remove(&source) {
            if driver.cooldown > 0 {
                self.fps_parked_reloads.insert(
                    driver.actor,
                    self.session
                        .binary_frame()
                        .saturating_add(u32::from(driver.cooldown)),
                );
            }
            if driver.magnet.is_some() || driver.held.is_some() {
                driver.swap(self);
                self.set_fps_magnet_beam(None);
                driver.swap(self);
            }
            self.restore_rts_unit_control(driver.actor);
        }
    }

    fn with_driver(
        &mut self,
        source: i8,
        actor: u64,
        run: impl FnOnce(&mut Self, &mut Driver) -> bool,
    ) -> bool {
        if !self.network_crew_active()
            || !self.network_fps_source(source)
            || self.network_pilot_actor(source) != Some(actor)
        {
            return false;
        }
        let Some(owner) = self.command_sender_owner(source) else {
            return false;
        };
        if !self
            .substrate
            .entities
            .get(actor)
            .is_some_and(|e| e.owner() == owner && e.is_live_on_map() && !e.death.is_dying())
        {
            return false;
        }
        let mut driver = self.network_drivers.0.remove(&source).unwrap_or_else(|| {
            let now = self.session.binary_frame();
            let cooldown = self
                .fps_parked_reloads
                .remove(&actor)
                .map_or(0, |end| end.saturating_sub(now) as u16);
            let native = self.substrate.entities.get(actor)
                .map_or(0, |e| e.seldom.rearm_timer.remaining(now as i32));
            Driver {
                actor,
                cooldown: cooldown.max(native.clamp(0, u16::MAX as i32) as u16),
                infantry_deployed: self.substrate.entities.get(actor).is_some_and(|e|
                    e.category() == crate::map::entities::EntityCategory::Infantry && e.is_deployed()),
                ..Driver::default()
            }
        });
        debug_assert_eq!(driver.actor, actor);
        self.fps_controlled_entity = Some(actor);
        self.fps_viewer_house = Some(owner);
        driver.swap(self);
        let accepted = run(self, &mut driver);
        driver.swap(self);
        self.fps_controlled_entity = None;
        self.fps_viewer_house = None;
        self.fps_aim_world_hint = None;
        self.fps_fire_feedback = None;
        self.network_drivers.0.insert(source, driver);
        accepted
    }

    pub(super) fn step_network_drivers(
        &mut self,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        let now = self.session.binary_frame();
        self.fps_parked_reloads.retain(|_, end| *end > now);
        // Do not multiply timers or projectile speed by the number of pilots.
        // The source map is ordered, independent of who runs this client.
        let pilots: Vec<_> = self
            .fps_possessed_peers
            .iter()
            .map(|(&s, &id)| (s, id))
            .collect();
        for (source, actor) in pilots {
            self.with_driver(source, actor, |world, driver| {
                if let Some(previous) = world.crew.paths.get_mut(&actor) {
                    // One steering, firing and animation owner for each tick.
                    // The normal object pass ran the whole tactical mission.
                    if let Some(e) = world.substrate.entities.get(actor) {
                        let pos = crate::sim::movement::ground_pose::position_world_xy(&e.position);
                        driver.moved = std::mem::replace(previous, pos) != pos;
                        driver.infantry_deployed = e.category() == crate::map::entities::EntityCategory::Infantry
                            && e.is_deployed();
                        let left = e.seldom.rearm_timer.remaining(now as i32);
                        world.fps_fire_cooldown_ticks = left.clamp(0, u16::MAX as i32) as u16;
                    }
                    world.fps_magnet_cooldown = world.fps_magnet_cooldown.saturating_sub(1);
                    world.reveal_fps_surroundings_with_rules(Some(rules));
                    return true;
                }
                if driver.infantry_deployed && world.substrate.entities.get(actor).is_some_and(|e| {
                    !e.is_deployed() && !e.lift.swap_active() && !e.is_falling_down()
                        && e.infantry_sprite_pose().is_some_and(|(pose, _)| matches!(pose, -1..=4 | 6 | 8..=10))
                }) {
                    let _ = world.infantry_do_action(actor, 28, true, rules, effects);
                }
                let xy = |world: &Simulation| world.substrate.entities.get(actor).map(|e|
                    crate::sim::movement::ground_pose::position_world_xy(&e.position));
                let before = xy(world);
                world.step_pilot_motion(Some(rules), registry, effects, driver.turn_for_shot);
                driver.moved = before.zip(xy(world)).is_some_and(|(a, b)| a != b);
                world.step_fps_driver(rules, registry, effects, false, Some(driver.moved));
                if let Some((target, point, refreshed)) = driver.repeat {
                    let expiry = u32::from(world.crew_clock_hz()).div_ceil(10).max(5);
                    if now.wrapping_sub(refreshed) > expiry || !world.fps_firing_held {
                        driver.repeat = None;
                        world.fps_firing_held = false;
                        world.fps_force_fire_held = false;
                    } else if world.fps_fire_cooldown_ticks == 0 && driver.fire_frame != Some(now) {
                        let visible = target.filter(|&id| world.fps_viewer_house
                            .is_some_and(|owner| world.network_aim_target(id, owner)));
                        if (target == visible || !world.fps_uses_target_lock(actor, rules))
                            && world.network_fire(actor, visible, point, rules, effects)
                        {
                            driver.fire_frame = Some(now);
                        }
                    }
                }
                world.reveal_fps_surroundings_with_rules(Some(rules));
                true
            });
        }
        self.step_fps_bullets(rules, registry, effects);
    }

    pub(super) fn network_aim_target(&self, id: u64, owner: InternedId) -> bool {
        let Some(e) = self
            .substrate
            .entities
            .get(id)
            .filter(|e| e.is_live_on_map())
        else {
            return false;
        };
        if e.owner() == owner {
            return true;
        }
        let (x, y) = (e.position.rx(), e.position.ry());
        let opts = self.session.game_options();
        let visible = if opts.fog_of_war {
            self.fog.is_cell_visible(owner, x, y)
        } else {
            !opts.shroud || self.fog.is_cell_revealed(owner, x, y)
        };
        visible
            && !self.fog.is_cell_gap_covered(owner, x, y)
            && e.cloak.as_deref().is_none_or(|c| c.state() != 2)
    }

    pub(super) fn apply_network_input(
        &mut self,
        source: i8,
        actor: u64,
        input: FpsInput,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        self.with_driver(source, actor, |world, driver| {
            let Some(unit) = world.substrate.entities.get(actor) else {
                return false;
            };
            // A carried-over refinery can pack up again; an armed defense
            // building may aim and fire while remaining stationary. Possession
            // never grants arbitrary structure movement or deploy commands.
            if unit.category() == crate::map::entities::EntityCategory::Structure {
                let is_defense = !unit.in_construction_bstate()
                    && world
                        .object_type(unit.type_ref(), rules)
                        .is_some_and(|o| super::fps_specials_a::fps_is_defense_structure(o, rules));
                let allowed = if is_defense {
                    matches!(
                        input,
                        FpsInput::Move { .. }
                            | FpsInput::AimMove { .. }
                            | FpsInput::Fire { .. }
                            | FpsInput::HoldFire { .. }
                            | FpsInput::ReleaseFire
                    )
                } else {
                    matches!(input, FpsInput::Deploy | FpsInput::ReleaseFire)
                };
                if !allowed {
                    return false;
                }
            }
            if world.network_tactical_move(actor)
                && !matches!(input, FpsInput::Move { .. } | FpsInput::AimMove { .. } | FpsInput::ReleaseFire)
            {
                return false;
            }
            let owner = unit.owner();
            let kind = world.interner.resolve(unit.type_ref()).to_ascii_uppercase();
            let continuous = matches!(input, FpsInput::HoldFire { .. });
            let target = match input {
                FpsInput::Fire { target, .. } | FpsInput::HoldFire { target, .. }
                | FpsInput::Interact { target, .. }
                | FpsInput::Special { target } => target,
                _ => None,
            };
            let invalid_target = target.is_some_and(|id| !world.network_aim_target(id, owner));
            let input = if invalid_target {
                // A unit may die or leave vision while a shot is in transit.
                // Drop the stale reference, never look up its new position.
                match input {
                    FpsInput::Fire { point, force, .. } | FpsInput::HoldFire { point, force, .. }
                        if !matches!(kind.as_str(), "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI")
                            && !world.fps_uses_target_lock(actor, rules) =>
                    {
                        FpsInput::Fire { target: None, point, force }
                    }
                    _ => return false,
                }
            } else {
                input
            };
            match input {
                FpsInput::Move { x, z, facing } | FpsInput::AimMove{x,z,facing} => {
                    driver.turn_for_shot=matches!(input,FpsInput::AimMove{..});
                    if world.crew.paths.remove(&actor).is_some() {
                        world.assign_null_destination(actor, rules, registry, effects);
                        let _ = world.assign_target_represented(actor, None, rules, effects);
                        world.open_topped_passengers_take_target(actor, None, rules, effects);
                        crate::sim::spawn_manager::clear_all_spawn_targets(world, actor, rules, effects);
                        world.take_direct_steering(actor, rules);
                    }
                    if x == 0.0 && z == 0.0 {
                        driver.moved = false;
                    }
                    world.set_fps_direct_move(Some((x, z, facing)));
                    true
                }
                FpsInput::Fire { target, point, force } | FpsInput::HoldFire { target, point, force } => {
                    if matches!(
                        kind.as_str(),
                        "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI"
                    ) {
                        return super::fps_units_allied::fps_engineer_disarm(
                            world, actor, target, rules,
                        )
                        .is_some();
                    }
                    if kind == "SPY" {
                        if !target
                            .and_then(|id| world.substrate.entities.get(id))
                            .is_some_and(|e| {
                                e.category() == crate::map::entities::EntityCategory::Infantry
                            })
                        {
                            return false;
                        }
                        return world
                            .fps_handle_interact_f(
                                actor, target, None, false, rules, registry, effects,
                            )
                            .consumed;
                    }
                    // The lockstep path bypasses camera_3d's local Sabotage
                    // dispatch. Resolve the same building click on every peer
                    // and stop any retained rifle burst before arming the fuse.
                    if matches!(kind.as_str(), "CCOMAND" | "GHOST" | "SEAL")
                        && let Some(building) = target
                        && super::fps_specials_b::fps_c4_target_admits(world, actor, building, rules)
                    {
                        driver.repeat = None;
                        world.fps_firing_held = false;
                        world.fps_force_fire_held = false;
                        return world.fps_plant_c4(actor, building, rules, registry, effects);
                    }
                    world.fps_firing_held = true;
                    world.fps_force_fire_held = force;
                    if kind == "TELE" {
                        world.set_fps_magnet_beam(Some((actor, target, point)));
                        return true;
                    }
                    driver.repeat = (continuous && !world.fps_uses_target_lock(actor, rules))
                        .then_some((target, point, world.session.binary_frame()));
                    if world.fps_fire_cooldown_ticks > 0 && continuous {
                        return true;
                    }
                    if world.network_fire(actor, target, point, rules, effects) {
                        driver.fire_frame = Some(world.session.binary_frame());
                        true
                    } else {
                        false
                    }
                }
                FpsInput::Interact {
                    target,
                    cell,
                    force,
                } => {
                    if cell.is_some_and(|(x, y)| {
                        x >= world.session.map_width() || y >= world.session.map_height()
                    }) {
                        return false;
                    }
                    // A passenger pickup must never take away another player's actor.
                    if target.is_some_and(|id| world.is_network_hero(id))
                        && rules.object(&kind).is_some_and(|t| t.passengers > 0)
                    {
                        return false;
                    }
                    let result = world.fps_handle_interact_f(
                        actor, target, cell, force, rules, registry, effects,
                    );
                    if !result.consumed && kind == "SCHP" {
                        world.set_fps_air_landed(!world.fps_air_landed);
                        return true;
                    }
                    result.consumed
                }
                FpsInput::Deploy => {
                    driver.repeat = None;
                    world.fps_firing_held = false;
                    world.fps_force_fire_held = false;
                    match kind.as_str() {
                        "YURI" | "YURIPR" => {
                            super::fps_units_sov_yuri::fps_yuri_psi_shockwave(
                                world, actor, false, rules, registry, effects,
                            );
                            true
                        }
                        "CAOS" => {
                            super::fps_units_sov_yuri::fps_chaos_drone_gas(world, actor, false, rules);
                            true
                        }
                        _ => {
                            let infantry = unit.category() == crate::map::entities::EntityCategory::Infantry;
                            let Ok(deployed) = world.toggle_fps_deploy(rules, registry) else { return false; };
                            driver.infantry_deployed = infantry && deployed;
                            true
                        }
                    }
                }
                FpsInput::Special { target } => {
                    world
                        .fps_handle_special_r(actor, target, rules, registry, effects)
                        .consumed
                }
                FpsInput::ReleaseFire => {
                    driver.repeat = None;
                    world.fps_firing_held = false;
                    world.fps_force_fire_held = false;
                    world.set_fps_magnet_beam(None);
                    true
                }
                FpsInput::Teleport { point } => {
                    if world.session.tick() < driver.teleport_at {
                        return false;
                    }
                    let delta = (point[0] - f32::from(unit.position.rx()))
                        .hypot(point[2] - f32::from(unit.position.ry()));
                    if world
                        .fps_chrono_teleport_to(actor, point[0], point[2], rules, effects)
                        .is_err()
                    {
                        return false;
                    }
                    let seconds = super::fps_specials_b::fps_chrono_walk_cooldown_secs(delta);
                    driver.teleport_at = world
                        .session
                        .tick()
                        .saturating_add((seconds * 15.).ceil() as u64);
                    true
                }
            }
        })
    }

    /// Reconstruct the muzzle from canonical map coordinates and Rules FLH.
    /// No camera-specific offset or packet-supplied ray origin enters physics.
    fn network_fire(
        &mut self,
        actor: u64,
        target: Option<u64>,
        aim: [f32; 3],
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some(unit) = self.substrate.entities.get(actor) else {
            return false;
        };
        let kind = self.interner.resolve(unit.type_ref());
        let Some(obj) = rules.object(kind) else {
            return false;
        };
        let index = if kind.eq_ignore_ascii_case("BSUB") {
            i32::from(self.fps_boomer_uses_cruise(actor, target, aim, rules))
        } else if obj.gunner {
            unit.current_weapon_number().max(0)
        } else {
            i32::from(unit.is_deployed() && obj.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY).is_some())
        };
        let raw = crate::sim::combat::fire_coord::fire_coordinate(
            self,
            rules,
            &crate::sim::combat::fire_coord::FireSource::of_entity(unit),
            obj,
            index,
            0,
            crate::rules::flh::Flh::default(),
        )
        .coord;
        let location = crate::sim::movement::ground_pose::object_location(
            unit,
            self.resolved_terrain.as_ref(),
        );
        let elevation = crate::map::terrain::ELEVATION_TO_WORLD
            / crate::util::lepton::GROUND_LEVEL_HEIGHT_LEPTONS as f32;
        let start = glam::Vec3::new(
            raw.x as f32 / 256.,
            (raw.z as f32 * elevation).max(location.z as f32 * elevation + 0.15),
            raw.y as f32 / 256.,
        );
        let dest = target
            .filter(|_| self.fps_uses_target_lock(actor, rules))
            .and_then(|id| self.fps_guidance_point(id, rules))
            .unwrap_or(aim);
        let mut direction = glam::Vec3::from_array(dest) - start;
        if kind == "ZEP" {
            direction = glam::Vec3::NEG_Y;
        }
        let Some(direction) = direction.try_normalize() else {
            return false;
        };
        self.set_fps_aim_world_hint(Some(dest));
        let Some(report) = self.spawn_fps_bullet_with_target(
            actor,
            target,
            start.to_array(),
            direction.to_array(),
            rules,
            [1., 0.85, 0.45],
            false,
        ) else {
            return false;
        };
        // Direct play hears the returned Report in the input handler. In
        // lockstep only a committed shot may emit it, once on each peer.
        self.pilot_report_at(&report, start.to_array(), rules);
        effects.flush_sound(self, rules);
        true
    }

    /// Same positional channel as TechnoClass::FireAt (0x006FF38F).
    /// The local listener applies distance, panning and shroud at playback.
    pub(super) fn pilot_report_at(&mut self, report: &str, origin: [f32; 3], rules: &RuleSet) {
        if report.is_empty() { return; }
        let p = Self::world_xyz_to_proj_coord(origin);
        self.sound_events.emit(super::SimSoundEvent::voc_at_world_coord(
            rules.sound_name(report),
            crate::sim::anim_class::AnimWorldCoord { x: p.x, y: p.y, z: p.z },
        ));
    }
}

fn xyz(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

fn hash_round(b: &FpsBullet, h: &mut impl Hasher) {
    (
        b.shooter_id,
        b.shooter_house,
        b.shooter_owner,
        b.logical_shooter_owner,
        xyz(b.start_pos),
        xyz(b.pos),
        xyz(b.vel),
        &b.projectile_name,
        b.damage,
        b.warhead_id,
        &b.warhead_name,
    )
        .hash(h);
    (
        b.is_beam,
        b.is_sonic,
        b.is_electric,
        b.is_prism,
        b.is_dog_bite,
        b.melee_kind.map(|m| m as u8),
        b.is_repair,
        b.is_explosive,
        b.force_fire,
    )
        .hash(h);
    (
        b.cell_spread.to_bits(),
        b.gravity.to_bits(),
        b.ticks_left,
        b.max_range_sq.to_bits(),
        b.target_id,
        b.target_pos.map(xyz),
        b.homing_turn_rad.to_bits(),
        b.climb_ticks,
        b.cruise_speed.to_bits(),
        b.age_ticks,
        b.proximity_fuse.to_bits(),
    )
        .hash(h);
}

impl Simulation {
    // All keys in the following maps are simulation IDs or wire source slots.
    // Presentation-only impact queues and client view state stay out.
    pub(super) fn network_inputs_hash(&self) -> u64 {
        let mut h = crate::util::state_hasher::StateHasher::new();
        for (&source, d) in &self.network_drivers.0 {
            (
                source,
                d.actor,
                d.moved,
                d.motion.map(|(x, z, f)| (x.to_bits(), z.to_bits(), f)),
                d.firing,
                d.force,
                d.cooldown,
                d.infantry_deployed,
                d.teleport_at,
                d.infantry_fire,
                d.landed,
                d.miner,
            )
                .hash(&mut h);
            if d.turn_for_shot { 1u8.hash(&mut h); }
            d.repeat.map(|(target, point, frame)| (target, xyz(point), frame)).hash(&mut h);
            d.rtb
                .map(|r| {
                    (
                        r.aircraft_id,
                        r.airfield_id,
                        r.target_cell,
                        r.target_xy,
                        r.reload_cooldown_ticks,
                        r.reload_interval_ticks,
                    )
                })
                .hash(&mut h);
            d.magnet.map(|(c, t, p)| (c, t, xyz(p))).hash(&mut h);
            (d.held, d.magnet_cd, d.recent).hash(&mut h);
            d.passengers
                .map(|(a, b, c, d, e)| (a, xyz(b), xyz(c), d.map(xyz), e))
                .hash(&mut h);
        }
        self.fps_parked_reloads.hash(&mut h);
        self.fps_magnet_falling.hash(&mut h);
        self.fps_magnet_casters.hash(&mut h);
        self.fps_passenger_cooldowns.hash(&mut h);
        let state = &self.fps_sov_yuri_state;
        for (id, m) in &state.boris_mode {
            (*id, *m as u8).hash(&mut h);
        }
        state.pending_boris.hash(&mut h);
        state.mastermind_overload_tick.hash(&mut h);
        state.disk_hover_tick.hash(&mut h);
        for v in &state.virus_clouds {
            (
                v.owner,
                v.owner_id,
                v.rx,
                v.ry,
                v.damage,
                v.radius_cells.to_bits(),
                v.ticks_left,
                v.tick_interval,
                v.tick_accum,
                v.force_fire,
                v.warhead,
            )
                .hash(&mut h);
        }
        (self.fps_bullets.len() as u64, self.fps_salvos.len() as u64).hash(&mut h);
        for b in &self.fps_bullets {
            hash_round(b, &mut h);
        }
        for s in &self.fps_salvos {
            (s.delay, s.facing, xyz(s.center.to_array())).hash(&mut h);
            for b in &s.rounds {
                hash_round(b, &mut h);
            }
        }
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use crate::sim::command::FpsInput;

    #[test]
    fn committed_network_round_emits_one_positioned_report_even_when_fire_is_retried() {
        use crate::sim::world::{FrameEffects, SimSoundEvent};
        let (mut sim, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
            "[InfantryTypes]\n0=SOLDIER\n[SOLDIER]\nStrength=100\nSpeed=5\nPrimary=Rifle\n\
             [Rifle]\nDamage=10\nROF=15\nRange=6\nProjectile=Invisible\nWarhead=SA\nReport=RifleShot\n\
             [Warheads]\n0=SA\n[SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [Projectiles]\n0=Invisible\n[Invisible]\nInviso=yes\n",
        );
        let owner = sim.interner.intern("Americans");
        sim.houses.register(crate::sim::house_state::HouseState::new(owner, 0, None, true, 0, 10));
        let actor = sim.spawn_object("SOLDIER", owner, 15, 15, 0, &rules).unwrap();
        let mut effects = FrameEffects::empty();
        let aim = [17.5, 0.1, 15.5];
        assert!(sim.network_fire(actor, None, aim, &rules, &mut effects));
        assert!(!sim.network_fire(actor, None, aim, &rules, &mut effects));
        let reports = sim.sound_events().iter().filter(|event| matches!(event,
            SimSoundEvent::VocAt { sound_id, rx: 15, ry: 15, .. }
                if sound_id.name_in(&rules) == "RifleShot"
        ));
        assert_eq!(reports.count(), 1);
    }

    #[test]
    fn pilot_input_roundtrip_and_canonical_payload() {
        let target = Some(1u64 << 39);
        let point = [12.25, 1.5, 400.125];
        for input in [
            FpsInput::AimMove{x:0.,z:0.,facing:0x8000},
            FpsInput::Move {
                x: -0.5,
                z: 0.5,
                facing: 0xface,
            },
            FpsInput::Fire {
                target,
                point,
                force: true,
            },
            FpsInput::Interact {
                target,
                cell: Some((400, 503)),
                force: false,
            },
            FpsInput::Deploy,
            FpsInput::HoldFire { target, point, force: false },
            FpsInput::Special { target },
            FpsInput::ReleaseFire,
            FpsInput::Teleport { point },
        ] {
            let mut record = input.encode(7, 913, 129).unwrap();
            assert_eq!(FpsInput::decode(&record), Some((129, input)));
            record.payload_mut()[1] |= 0x80;
            assert!(FpsInput::decode(&record).is_none());
        }
        assert!(
            FpsInput::Move {
                x: 1.,
                z: 1.,
                facing: 1
            }
            .encode(7, 99, 1)
            .is_none()
        );
        assert!(
            FpsInput::Fire {
                target,
                point: [f32::NAN; 3],
                force: false
            }
            .encode(7, 99, 1)
            .is_none()
        );
    }
}
