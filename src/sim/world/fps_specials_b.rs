//! FPS special-unit adapters: track B (Yuri mind control, suicide units,
//! Crazy Ivan, Desolator, Terror Drone, Chrono Legionnaire and C4).
//!
//! The RTS command path reaches these mechanisms through the ordinary
//! weapon/mission owners (`capture_manager`, `bomb`, `combat::parasite`,
//! `temporal`, `c4_plant`, `deploy`). Standalone FPS input bypasses those
//! paths: `spawn_fps_bullet` resolves a warhead and applies damage directly,
//! so a MindControl / IvanBomb / Parasite / Temporal warhead is inert, and
//! `handle_fps_deploy` hard-codes the Chrono Legionnaire.
//!
//! This module is the one adapter the FPS entry points call. It classifies a
//! unit from its rules keys, routes left-click impact specials to the existing
//! owners, applies a `Suicide=` weapon's self-damage, plants C4 through
//! `c4_plant`, and teleports any `Teleporter=`/Teleport-locomotor unit through
//! `movement::teleport_movement` instead of the bespoke instant relocation.
//!
//! It owns no game state and reflects no decision the owners already make: it
//! only reproduces the FPS-specific entry (`FireAt` has no FPS caller) and the
//! `ToggleDeploy`/left-click dispatch. Native references live on the owners it
//! reaches; the entry points below cite the caller they stand in for.
//!
//! Wiring (the shared entry agent applies these; this module does not modify
//! `camera_3d.rs` or `world/mod.rs`):
//! - `camera_3d::handle_fps_deploy`: replace the `"CLEG"` branch with
//!   [`fps_deploy_action`]; `ChronoTeleport` calls [`fps_chrono_teleport_to`],
//!   every other arm keeps `Simulation::toggle_fps_deploy`.
//! - `camera_3d` held-key chrono step (`is_cleg`): replace with
//!   [`fps_unit_has_chrono_jump`].
//! - `camera_3d::handle_fps_fire`: call [`fps_click_action`] first; `PlantC4`
//!   calls [`Simulation::fps_plant_c4`], `Suicide` calls
//!   [`Simulation::fps_suicide_shot`] and consumes the click.
//! - `world::step_fps_bullets` entity-hit branch: call
//!   [`Simulation::fps_apply_special_hit`] before the ordinary damage arm and
//!   skip ordinary damage when it returns true. This generalizes the current
//!   Temporal-only branch.

#![allow(dead_code)]

use crate::map::entities::EntityCategory;
use crate::rules::locomotor_type::LocomotorKind;
use crate::rules::object_type::ObjectType;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::rules::warhead_type::WarheadType;
use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags, TargetKind};
use crate::sim::components::{DriveCoord, NavTargetRef};
use crate::sim::game_entity::GameEntity;
use crate::sim::intern::InternedId;
use crate::sim::mission::MissionId;
use crate::sim::mission::MissionType;
use crate::sim::projectile::{
    ProjectileCoord, ProjectileDetonation, ProjectileDetonationReason, ProjectilePayload,
    ProjectileTarget, SpecialDetonationAction, SpecialDetonationFlags, SpecialDetonationTarget,
    projectile_special_detonation_action,
};
use crate::sim::world::{FrameEffects, Simulation};

/// The left-click action an FPS-controlled unit takes when aiming at a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsClickAction {
    /// Ordinary projectile/weapon fire (no special arm).
    Fire,
    /// `Suicide=` weapon: the unit damages itself with `Strength` and the
    /// shot produces no bullet (`TechnoClass::FireAt 0x006FDDC0`).
    Suicide,
    /// `MindControl=` warhead: `CaptureManagerClass::CaptureUnit`.
    MindControl,
    /// `IvanBomb=` warhead: `BombListClass::Attach`.
    IvanBomb,
    /// `Parasite=` warhead: `ParasiteClass::AttachTo`.
    Parasite,
    /// `Temporal=` warhead: `TemporalClass::InitiateWarp`.
    Temporal,
    /// `C4=` infantryman over a `CanC4=` building: the Sabotage plant.
    PlantC4,
}

/// The deploy/`G` action an FPS-controlled unit takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsDeployAction {
    /// No deploy or teleport action.
    None,
    /// Infantry `Deployer=`/`DeployFire=` stance (`Simulation::toggle_fps_deploy`).
    InfantryDeploy,
    /// Unit `DeployFire=` arm, e.g. the Chaos Drone (`toggle_fps_deploy`).
    UnitDeployFire,
    /// Chrono teleport (`fps_chrono_teleport_to`).
    ChronoTeleport,
}

/// Immutable classification of one unit from rules keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpsSpecialProfile {
    /// The special arm selected by the currently effective weapon.
    pub click: FpsClickAction,
    /// The `G`/deploy route.
    pub deploy: FpsDeployAction,
    /// `Teleporter=` or a Teleport locomotor.
    pub chrono_teleport: bool,
    /// `C4=` (or an Ares rank ability), for target-dependent `PlantC4`.
    pub c4: bool,
}

/// `Teleporter=` (`TechnoType+0xCD4`) or a Teleport locomotor
/// (`{4A582747-9839-11d1-B709-00A024DDAFD1}`). Stock: `CLEG`, `CCOMAND`,
/// `CIVAN`, `CMIN`, `CMON`, `SMON`.
pub fn fps_unit_can_chrono_teleport(object: &ObjectType) -> bool {
    object.teleporter || object.locomotor == LocomotorKind::Teleport
}

fn has_c4(entity: &GameEntity, object: &ObjectType, rules: &RuleSet) -> bool {
    if rules.ares_form() {
        crate::sim::combat::veterancy::holds_c4(entity.veterancy.rank_kind(), object)
    } else {
        object.c4
    }
}

/// The weapon the FPS fire path selects: the deployed secondary for an
/// infantryman in a deploy action, else the primary. Mirrors
/// `spawn_fps_bullet`'s `use_deployed_secondary`.
fn fps_click_weapon<'r>(
    entity: &GameEntity,
    object: &'r ObjectType,
    rules: &'r RuleSet,
) -> Option<&'r crate::rules::weapon_type::WeaponType> {
    let deployed = entity.category() == EntityCategory::Infantry
        && (entity.is_fully_deployed() || entity.infantry_deploy_doing());
    let name = if deployed {
        crate::sim::combat::combat_weapon::secondary_for_tier(object, entity.veterancy.rank())
            .or_else(|| object.weapon_at(crate::rules::object_type::WEAPON_SLOT_SECONDARY))
    } else {
        crate::sim::combat::combat_weapon::primary_for_tier(object, entity.veterancy.rank())
            .or_else(|| object.weapon_at(crate::rules::object_type::WEAPON_SLOT_PRIMARY))
    }?;
    rules.weapon(name)
}

fn click_special(
    weapon: Option<&crate::rules::weapon_type::WeaponType>,
    rules: &RuleSet,
) -> FpsClickAction {
    if weapon.is_some_and(|weapon| weapon.suicide) {
        return FpsClickAction::Suicide;
    }
    let Some(warhead) = weapon
        .and_then(|weapon| weapon.warhead.as_deref())
        .and_then(|name| rules.warhead(name))
    else {
        return FpsClickAction::Fire;
    };
    match projectile_special_detonation_action(
        SpecialDetonationFlags::of(warhead),
        SpecialDetonationTarget::default(),
    ) {
        SpecialDetonationAction::MindControl => FpsClickAction::MindControl,
        SpecialDetonationAction::IvanBomb => FpsClickAction::IvanBomb,
        SpecialDetonationAction::Parasite => FpsClickAction::Parasite,
        SpecialDetonationAction::Temporal => FpsClickAction::Temporal,
        _ => FpsClickAction::Fire,
    }
}

/// The `G` route for one live unit.
pub fn fps_deploy_action(sim: &Simulation, id: u64, rules: &RuleSet) -> FpsDeployAction {
    fps_special_profile(sim, id, rules).map_or(FpsDeployAction::None, |profile| profile.deploy)
}

/// Whether one live unit can use the FPS chrono-jump path.
pub fn fps_unit_has_chrono_jump(sim: &Simulation, id: u64, rules: &RuleSet) -> bool {
    fps_special_profile(sim, id, rules).is_some_and(|profile| profile.chrono_teleport)
}

/// Classify a live unit. `None` for a retired id or an unreadable type.
pub fn fps_special_profile(
    sim: &Simulation,
    id: u64,
    rules: &RuleSet,
) -> Option<FpsSpecialProfile> {
    let entity = sim.substrate.entities.get(id)?;
    let object = sim.object_type(entity.type_ref(), rules)?;
    let click = click_special(fps_click_weapon(entity, object, rules), rules);
    let chrono_teleport = fps_unit_can_chrono_teleport(object);
    let deploy = if chrono_teleport {
        FpsDeployAction::ChronoTeleport
    } else if entity.category() == EntityCategory::Infantry && object.deployer {
        FpsDeployAction::InfantryDeploy
    } else if matches!(
        entity.category(),
        EntityCategory::Unit | EntityCategory::Aircraft
    ) && object.deploy_fire
        && !object.is_simple_deployer
        && object.passengers < 1
    {
        FpsDeployAction::UnitDeployFire
    } else {
        FpsDeployAction::None
    };
    Some(FpsSpecialProfile {
        click,
        deploy,
        chrono_teleport,
        c4: has_c4(entity, object, rules),
    })
}

/// Whether `target` is a building C4 may be planted on: `CanC4=`, alive, not
/// dying/selling, not `InvisibleInGame=`, not invulnerable. The same gates as
/// `Command::PlantC4` (`world_commands.rs`, `InfantryExt::GetInfiltrateAction`).
pub fn fps_c4_target_admits(sim: &Simulation, saboteur: u64, target: u64, rules: &RuleSet) -> bool {
    let (Some(attacker), Some(building)) = (
        sim.substrate.entities.get(saboteur),
        sim.substrate.entities.get(target),
    ) else {
        return false;
    };
    if !attacker.lifecycle.object_alive() || attacker.lifecycle.in_limbo() {
        return false;
    }
    let (Some(attacker_type), Some(building_type)) = (
        sim.object_type(attacker.type_ref(), rules),
        sim.object_type(building.type_ref(), rules),
    ) else {
        return false;
    };
    if !has_c4(attacker, attacker_type, rules) {
        return false;
    }
    if building.category() != EntityCategory::Structure
        || !building.lifecycle.object_alive()
        || building.death.is_dying()
    {
        return false;
    }
    if !building_type.can_c4 || building_type.invisible_in_game {
        return false;
    }
    // A charge already ticking on this building cannot be re-planted; without
    // this the held-fire FPS path would repeat the Sabotage assignment every
    // shot interval.
    if building.building.pending_c4_detonation.pending().is_some() {
        return false;
    }
    if building.mission.effective().known() == Some(MissionType::Selling) {
        return false;
    }
    !crate::sim::superweapon::invulnerability::is_invulnerable(
        building.invulnerability.as_ref(),
        sim.session.binary_frame(),
    )
}

/// The target-dependent click action: C4 over an admissible building takes
/// priority over the unit's ordinary weapon; otherwise the profile's special.
pub fn fps_click_action(
    sim: &Simulation,
    id: u64,
    target: Option<u64>,
    rules: &RuleSet,
) -> FpsClickAction {
    let Some(profile) = fps_special_profile(sim, id, rules) else {
        return FpsClickAction::Fire;
    };
    if profile.c4 && target.is_some_and(|target| fps_c4_target_admits(sim, id, target, rules)) {
        return FpsClickAction::PlantC4;
    }
    profile.click
}

/// Build the `BulletClass::DetonateAtCoord` detonation an FPS bullet hit
/// represents. FPS bullets are not in the projectile store, so
/// `ProjectileStore::current_detonation` returns this request unchanged.
fn fps_detonation(
    shooter: u64,
    target: Option<u64>,
    warhead: InternedId,
    damage: i32,
    weapon: Option<InternedId>,
    impact_world: [f32; 3],
) -> ProjectileDetonation {
    let coord = ProjectileCoord::new(
        (impact_world[0] * 256.0).round() as i32,
        (impact_world[2] * 256.0).round() as i32,
        0,
    );
    ProjectileDetonation {
        projectile_id: 0,
        source_id: shooter,
        target: target.map_or(ProjectileTarget::None, ProjectileTarget::Entity),
        impact: coord,
        payload: ProjectilePayload::new(damage, warhead, None, false).with_installed_weapon(weapon),
        reason: ProjectileDetonationReason::ReachedTarget,
    }
}

impl Simulation {
    /// Apply the `DetonateAtCoord` special arm a warhead selects to one FPS
    /// bullet hit. Returns true when the arm claimed the impact, so the caller
    /// must skip its ordinary damage arm (native: every special arm returns
    /// before `Apply_area_damage` at `0x00469AA4`).
    ///
    /// `weapon` installs the planting weapon for the Ares IvanBomb arm; stock
    /// ignores it.
    pub fn fps_apply_special_hit(
        &mut self,
        shooter: u64,
        target: Option<u64>,
        warhead_name: &str,
        damage: i32,
        weapon_name: Option<&str>,
        impact_world: [f32; 3],
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> bool {
        let Some(warhead) = rules.warhead(warhead_name) else {
            return false;
        };
        let target_is_unit = target
            .and_then(|id| self.substrate.entities.get(id))
            .is_some_and(|entity| entity.category() == EntityCategory::Unit);
        let action = projectile_special_detonation_action(
            SpecialDetonationFlags::of(warhead),
            SpecialDetonationTarget {
                is_unit: target_is_unit,
            },
        );
        let warhead_ref = self.interner.intern(warhead_name);
        // A stock IvanBomb ignores the weapon; the Ares arm needs the
        // planting weapon. Fall back to the shooter's primary when the FPS
        // caller has no weapon name.
        let auto_weapon = self.substrate.entities.get(shooter).and_then(|entity| {
            let object = self.object_type(entity.type_ref(), rules)?;
            crate::sim::combat::combat_weapon::primary_for_tier(object, entity.veterancy.rank())
                .map(str::to_owned)
        });
        let weapon_ref = weapon_name
            .map(|name| self.interner.intern(name))
            .or_else(|| auto_weapon.map(|name| self.interner.intern(&name)));
        let detonation = || {
            fps_detonation(
                shooter,
                target,
                warhead_ref,
                damage,
                weapon_ref,
                impact_world,
            )
        };
        match action {
            SpecialDetonationAction::MindControl => {
                if target.is_none() {
                    return true;
                }
                self.mind_control_detonation(detonation(), rules, registry, effects);
                true
            }
            SpecialDetonationAction::IvanBomb => {
                if rules.ares_form() {
                    self.ares_ivan_bomb_detonation(&detonation(), rules);
                } else {
                    self.bomb_attach(shooter, target, None, rules);
                }
                true
            }
            SpecialDetonationAction::Parasite => {
                self.parasite_attach(shooter, target, rules, effects);
                true
            }
            SpecialDetonationAction::Temporal => {
                let target = target.map_or(
                    crate::sim::temporal::TemporalShotTarget::None,
                    crate::sim::temporal::TemporalShotTarget::Object,
                );
                self.temporal_detonation(shooter, target, rules, registry, effects);
                true
            }
            // Locomotor (Magnetron) has its own FPS path; the remaining arms
            // are not used by the units in this track.
            _ => false,
        }
    }

    /// `TechnoClass::FireAt`'s Suicide arm (`0x006FDDC0`) for the FPS fire
    /// path: a `Suicide=` weapon damages its owner for `Strength` with the
    /// C4 warhead and launches no bullet. Returns true when the click was
    /// consumed.
    pub fn fps_suicide_shot(
        &mut self,
        shooter: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> bool {
        let Some((strength, suicide)) = self.substrate.entities.get(shooter).and_then(|entity| {
            let object = self.object_type(entity.type_ref(), rules)?;
            let weapon = fps_click_weapon(entity, object, rules);
            Some((object.strength, weapon.is_some_and(|weapon| weapon.suicide)))
        }) else {
            return false;
        };
        if !suicide {
            return false;
        }
        let c4 = self.interner.intern(&rules.bridge_warheads.c4_name);
        let event = EntityDamageEvent::direct_receiver(
            shooter,
            strength,
            0,
            RAD_NO_ATTACKER,
            None,
            c4,
            ReceiverCallFlags {
                ignore_defenses: true,
                arg6: false,
            },
        );
        self.commit_direct_damage_receiver(rules, registry, event, effects);
        true
    }

    /// Plant C4 on an admissible building from the FPS fire button, reusing
    /// `InfantryClass::Per_Cell_Process` (`c4_plant`). The plant happens on the
    /// building's own cell, as native `Can_Enter_Cell` admits a `C4=`
    /// infantryman there; from further away this refuses and the caller may
    /// fall back to `Command::PlantC4` for the walk-in.
    pub fn fps_plant_c4(
        &mut self,
        saboteur: u64,
        building: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> bool {
        if !fps_c4_target_admits(self, saboteur, building, rules) {
            return false;
        }
        let (infantry_cell, foundation) = {
            let Some(infantry) = self.substrate.entities.get(saboteur) else {
                return false;
            };
            let Some(kind) = self.substrate.entities.get(building) else {
                return false;
            };
            let Some(target_type) = self.object_type(kind.type_ref(), rules) else {
                return false;
            };
            (
                (infantry.position.rx(), infantry.position.ry()),
                (
                    kind.position.rx(),
                    kind.position.ry(),
                    target_type.foundation.dimensions(),
                ),
            )
        };
        let (bx, by, (fw, fh)) = foundation;
        if infantry_cell.0 < bx
            || infantry_cell.1 < by
            || infantry_cell.0 >= bx.saturating_add(fw.max(1))
            || infantry_cell.1 >= by.saturating_add(fh.max(1))
        {
            return false;
        }
        let frame = self.session.binary_frame();
        if self
            .substrate
            .mission_assign_exact(
                saboteur,
                MissionId::from_known(MissionType::Sabotage),
                frame,
            )
            .is_err()
        {
            return false;
        }
        if self
            .assign_destination_represented(
                saboteur,
                Some(NavTargetRef::object(building)),
                rules,
                registry,
                effects,
            )
            .is_err()
        {
            return false;
        }
        if self
            .infantry_per_cell_c4(saboteur, rules, registry, effects)
            .is_err()
        {
            return false;
        }
        self.substrate
            .entities
            .get(building)
            .is_some_and(|building| building.building.pending_c4_detonation.pending().is_some())
    }

    /// If an FPS-piloted Terror Drone (`DRON`) is currently inside a vehicle via
    /// [`FootParasite`], return that live host entity so the FPS camera can ride
    /// along instead of ejecting to Ghost spectator.
    pub fn fps_parasite_host(&self, drone_id: u64) -> Option<u64> {
        let drone = self.substrate.entities.get(drone_id)?;
        if !drone.lifecycle.object_alive() || !drone.lifecycle.in_limbo() {
            return None;
        }
        self.substrate.entities.values().find_map(|victim| {
            let vid = victim.stable_id();
            (vid != drone_id
                && victim.lifecycle.object_alive()
                && !victim.lifecycle.in_limbo()
                && victim.health.current() > 0
                && victim.parasite.eater() == Some(drone_id))
            .then_some(vid)
        })
    }

    /// Fire a `DeployFire=` infantryman's `AreaFire=` deploy weapon (e.g.
    /// Yuri's `PsiWave`, Yuri Prime's `SuperPsiWave`, or Desolator's
    /// `RadEruptionWeapon`) at its own cell through the existing
    /// `FireSubject`/`commit_fire_visit` owners.
    pub(crate) fn fps_fire_deploy_area_weapon(
        &mut self,
        id: u64,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) -> bool {
        let Some((weapon_index, at)) = self
            .substrate
            .entities
            .get(id)
            .filter(|e| {
                e.category() == EntityCategory::Infantry
                    && e.lifecycle.object_alive()
                    && !e.lifecycle.in_limbo()
            })
            .and_then(|actor| {
                let object = self.object_type(actor.type_ref(), rules)?;
                if !object.deployer || !object.deploy_fire {
                    return None;
                }
                let (idx, deployed) = crate::sim::combat::combat_weapon::deploy_weapon(
                    object,
                    actor.veterancy.rank(),
                );
                let (wname, _) = deployed?;
                let weapon = rules.weapon(wname)?;
                if !weapon.area_fire {
                    return None;
                }
                let at = self.own_map_cell(id)?;
                Some((idx, at))
            })
        else {
            return false;
        };
        let target = TargetKind::Cell(at.0, at.1);
        let Some(actor) = self.substrate.entities.get(id) else {
            return false;
        };
        let Some(object) = self.object_type(actor.type_ref(), rules) else {
            return false;
        };
        let error = crate::sim::combat::fire_error_world::FireSubject {
            world: self,
            rules,
            overlay_registry,
            fog: None,
            firer: actor,
            obj: object,
            target: Some(target),
            weapon_index,
        }
        .fire_error(true);
        if error != crate::sim::combat::fire_error::FireError::Ok {
            return false;
        }
        let _ = self.commit_fire_visit(
            crate::sim::combat::world_fire::FireVisit::Direct {
                id,
                target,
                weapon_index,
            },
            rules,
            overlay_registry,
            effects,
        );
        let _ = self.infantry_do_action(id, 29, false, rules, effects);
        true
    }

    /// Maintain the FPS-piloted deployed infantry's continuous `DeployFire=`
    /// radiation aura (`DESO`), since `dispatch_foot_mission` deliberately
    /// skips the piloted entity.
    pub(crate) fn step_fps_deployed_infantry(
        &mut self,
        rules: &RuleSet,
        overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
        effects: FrameEffects<'_>,
    ) {
        let Some(id) = self.fps_controlled_entity else {
            return;
        };
        let should_erupt = self
            .substrate
            .entities
            .get(id)
            .filter(|e| {
                e.category() == EntityCategory::Infantry
                    && e.lifecycle.object_alive()
                    && !e.lifecycle.in_limbo()
                    && e.infantry_deploy_doing()
            })
            .and_then(|actor| {
                let object = self.object_type(actor.type_ref(), rules)?;
                let is_desolator = if rules.ares_form() {
                    object.techno_combat().roles().is_desolator()
                } else {
                    object.immune_to_radiation
                };
                if !object.deployer || !object.deploy_fire || !is_desolator {
                    return None;
                }
                let (_, deployed) = crate::sim::combat::combat_weapon::deploy_weapon(
                    object,
                    actor.veterancy.rank(),
                );
                let (wname, _) = deployed?;
                let weapon = rules.weapon(wname)?;
                if !weapon.area_fire {
                    return None;
                }
                let at = self.own_map_cell(id)?;
                let below = self.radiation.site_at(at).is_none_or(|site| {
                    crate::sim::radiation::RadiationState::current_site_level(site)
                        < weapon.rad_level / 3
                });
                Some(below)
            })
            .unwrap_or(false);
        if should_erupt {
            let _ = self.fps_fire_deploy_area_weapon(id, rules, overlay_registry, effects);
        }
    }

    /// Resolve an FPS `G` teleport for any `Teleporter=`/Teleport-locomotor
    /// unit through the native Teleport state machine
    /// (`teleport_move_to`, which starts the relocation and its ChronoDelay).
    /// Returns the destination for the tracer.
    pub fn fps_chrono_teleport_to(
        &mut self,
        id: u64,
        target_wx: f32,
        target_wz: f32,
        rules: &RuleSet,
        effects: FrameEffects<'_>,
    ) -> Result<[f32; 3], &'static str> {
        let Some((object_ok, category)) = self
            .substrate
            .entities
            .get(id)
            .filter(|entity| {
                entity.lifecycle.object_alive()
                    && !entity.lifecycle.in_limbo()
                    && entity.health.current() > 0
            })
            .and_then(|entity| {
                Some((
                    fps_unit_can_chrono_teleport(self.object_type(entity.type_ref(), rules)?),
                    entity.category(),
                ))
            })
        else {
            return Err("当前单位已失效");
        };
        if !object_ok || category == EntityCategory::Structure {
            return Err("当前单位不支持超时空传送");
        }
        if !target_wx.is_finite() || !target_wz.is_finite() {
            return Err("无效的传送目标");
        }
        let rx = target_wx.floor() as i32;
        let ry = target_wz.floor() as i32;
        let (width, height, ground_y) = {
            let Some(terrain) = self.resolved_terrain.as_ref() else {
                return Err("地形未就绪");
            };
            if rx < 0
                || ry < 0
                || rx >= i32::from(terrain.width())
                || ry >= i32::from(terrain.height())
            {
                return Err("目标超出地图边界");
            }
            let Some(cell) = terrain.cell(rx as u16, ry as u16) else {
                return Err("无效目标格");
            };
            if matches!(
                cell.land_type,
                x if x == crate::rules::terrain_rules::LandType::Water as u8
                    || x == crate::rules::terrain_rules::LandType::Rock as u8
                    || x == crate::rules::terrain_rules::LandType::Wall as u8
            ) {
                return Err("目标格不可着陆");
            }
            (
                terrain.width(),
                terrain.height(),
                f32::from(cell.level as i8) * crate::map::terrain::ELEVATION_TO_WORLD,
            )
        };
        let _ = (width, height);
        let requested = DriveCoord {
            x: (target_wx * 256.0).round() as i32,
            y: (target_wz * 256.0).round() as i32,
            z: 0,
        };
        match self.teleport_move_to(id, requested, rules, false, None, effects) {
            Ok(true) => Ok([target_wx, ground_y + 0.35, target_wz]),
            Ok(false) => Err("当前状态无法超时空传送（冷却或不可达）"),
            Err(_) => Err("超时空传送解析失败"),
        }
    }
}

/// Convenience for callers that only have a type: whether the unit's rules
/// carry a `Suicide=` weapon (Terrorist / Demolition Truck).
pub fn fps_type_has_suicide_weapon(rules: &RuleSet, object: &ObjectType, rank: u16) -> bool {
    crate::sim::combat::combat_weapon::primary_for_tier(object, rank)
        .and_then(|name| rules.weapon(name))
        .is_some_and(|weapon| weapon.suicide)
}

/// The warhead name an FPS hit should hand to
/// [`Simulation::fps_apply_special_hit`], if any.
pub fn fps_warhead_of<'r>(
    rules: &'r RuleSet,
    weapon: Option<&crate::rules::weapon_type::WeaponType>,
) -> Option<&'r WarheadType> {
    weapon
        .and_then(|weapon| weapon.warhead.as_deref())
        .and_then(|name| rules.warhead(name))
}

/// `TargetKind` for an FPS entity hit, retained for callers that only have a
/// stable id.
pub fn fps_entity_target(id: u64) -> TargetKind {
    TargetKind::Entity(id)
}

#[cfg(all(test, tests_sim_world_c_o))]
mod tests {
    use super::*;
    use crate::rules::art_data::ArtRegistry;
    use crate::rules::infantry_sequence::NATIVE_SEQUENCE_NAMES;
    use crate::rules::ini_parser::IniFile;
    use crate::sim::arena_fixture::rival_arena;

    const INI: &str = "\
[General]
AICaptureNormal=75,5,5,15
AICaptureWounded=15,40,40,5
AICaptureLowPower=15,5,75,5
AICaptureLowMoney=15,75,5,5
AICaptureLowMoneyMark=2000
AICaptureWoundedMark=.25
[CombatDamage]
C4Warhead=Super
OverloadCount=3,6,10,50
OverloadDamage=0,50,100,500
OverloadFrames=30,60,60,60
[AudioVisual]
YuriMindControlSound=YuriMindControl
MindClearedSound=MindCleared
[Radiation]
RadLevelFactor=0.2
RadColor=0,255,0
RadSiteWarhead=RadSite
[InfantryTypes]
0=YURI
1=IVAN
2=DESO
3=DRON
4=CLEG
5=SEAL
6=CIVAN
7=CCOMAND
8=TERROR
[VehicleTypes]
0=MIND
1=HTNK
2=DTRUCK
[BuildingTypes]
0=LAB
[Warheads]
0=Controller
1=Super
2=IvanWH
3=RadBeamWH
4=RadEruptionWH
5=ParasiteWH
6=TemporalWH
7=SA
8=RadSite
9=PsiPulse
[Projectiles]
0=Invisible
[YURI]
Strength=100
Speed=4
Sight=6
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Deployer=yes
DeployFire=yes
UndeployDelay=150
Primary=MindControl
Secondary=PsiWave
[IVAN]
Strength=100
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=IvanBombGun
[CIVAN]
Strength=100
Speed=4
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
Primary=IvanBombGun
[DESO]
Strength=200
Speed=4
Sight=6
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Deployer=yes
DeployFire=yes
DeployFireWeapon=1
ImmuneToRadiation=yes
Primary=RadBeamWeapon
Secondary=RadEruptionWeapon
[DRON]
Strength=100
Speed=8
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
Primary=DroneJump
[CLEG]
Strength=100
Speed=4
Sight=6
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
Primary=NeutronRifle
[SEAL]
Strength=125
Speed=4
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
C4=yes
Primary=MP5
[CCOMAND]
Strength=125
Speed=4
Locomotor={4A582747-9839-11d1-B709-00A024DDAFD1}
C4=yes
Primary=MP5
[TERROR]
Strength=75
Speed=6
Explodes=yes
Locomotor={4A582744-9839-11D1-B709-00A024DDAFD1}
Primary=TerrorBomb
[MIND]
Strength=500
Speed=4
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
Primary=MultipleMindControlTank
[HTNK]
Strength=400
Armor=heavy
Speed=4
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
[DTRUCK]
Strength=200
Speed=4
Explodes=yes
Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}
Primary=TerrorBomb
[LAB]
Strength=1000
Armor=heavy
Foundation=2x2
CanC4=yes
[MindControl]
Damage=1
ROF=200
Range=7
Speed=100
Projectile=Invisible
Warhead=Controller
[PsiWave]
Damage=250
ROF=50
Range=1
AreaFire=yes
Projectile=Invisible
Warhead=PsiPulse
[MultipleMindControlTank]
Damage=3
ROF=10
Range=6
Speed=100
InfiniteMindControl=yes
Projectile=Invisible
Warhead=Controller
[TerrorBomb]
Damage=100
ROF=100
Range=1
Speed=100
Suicide=yes
Projectile=Invisible
Warhead=Super
[IvanBombGun]
Damage=0
ROF=100
Range=3
Projectile=Invisible
Warhead=IvanWH
[RadBeamWeapon]
Damage=50
ROF=100
Range=6
Projectile=Invisible
Warhead=RadBeamWH
RadLevel=50
[RadEruptionWeapon]
Damage=1
ROF=100
Range=10
AreaFire=yes
Projectile=Invisible
Warhead=RadEruptionWH
RadLevel=500
[DroneJump]
Damage=50
ROF=100
Range=1
Projectile=Invisible
Warhead=ParasiteWH
[NeutronRifle]
Damage=1
ROF=100
Range=8
Projectile=Invisible
Warhead=TemporalWH
[MP5]
Damage=20
ROF=20
Range=6
Projectile=Invisible
Warhead=SA
[Invisible]
Inviso=yes
[Controller]
MindControl=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[IvanWH]
IvanBomb=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RadBeamWH]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RadEruptionWH]
Radiation=yes
CellSpread=10
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[PsiPulse]
CellSpread=3
PercentAtMax=.85
PsychicDamage=yes
AffectsAllies=no
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[ParasiteWH]
Parasite=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[TemporalWH]
Temporal=yes
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[SA]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[Super]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[RadSite]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
";

    fn rules() -> RuleSet {
        let ini = crate::sim::arena_fixture::clear_ground_ini(INI);
        let mut art_text = String::new();
        for name in [
            "YURI", "IVAN", "CIVAN", "DESO", "DRON", "CLEG", "SEAL", "CCOMAND", "TERROR",
        ] {
            art_text.push_str(&format!("[{name}]\nSequence=Seq\n"));
        }
        art_text.push_str("[Seq]\n");
        for name in NATIVE_SEQUENCE_NAMES {
            art_text.push_str(&format!("{name}=100,1,6\n"));
        }
        let art = IniFile::from_str(&art_text);
        let mut rules = RuleSet::from_ini_with_fixed_art_for_test(&ini, &art)
            .expect("synthetic special-unit rules");
        rules.install_art_data(ArtRegistry::from_ini(&art));
        rules
    }

    fn scene(rules: &RuleSet) -> Simulation {
        let mut sim = rival_arena(rules, 7);
        sim.resolve_type_handles(rules);
        sim
    }

    fn spawn(
        sim: &mut Simulation,
        rules: &RuleSet,
        kind: &str,
        owner: &str,
        rx: u16,
        ry: u16,
    ) -> u64 {
        sim.spawn_object(kind, owner, rx, ry, 0, rules)
            .unwrap_or_else(|| panic!("spawn {kind}"))
    }

    fn hit(
        sim: &mut Simulation,
        rules: &RuleSet,
        shooter: u64,
        target: u64,
        warhead: &str,
        weapon: Option<&str>,
    ) -> bool {
        sim.fps_apply_special_hit(
            shooter,
            Some(target),
            warhead,
            1,
            weapon,
            [target as f32, 0.0, 0.0],
            rules,
            None,
            FrameEffects::default(),
        )
    }

    #[test]
    fn profiles_classify_every_track_b_unit_from_rules() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 5, 5);
        let mind = spawn(&mut sim, &rules, "MIND", "Americans", 7, 5);
        let ivan = spawn(&mut sim, &rules, "IVAN", "Americans", 9, 5);
        let civan = spawn(&mut sim, &rules, "CIVAN", "Americans", 11, 5);
        let deso = spawn(&mut sim, &rules, "DESO", "Americans", 13, 5);
        let dron = spawn(&mut sim, &rules, "DRON", "Americans", 15, 5);
        let cleg = spawn(&mut sim, &rules, "CLEG", "Americans", 17, 5);
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 19, 5);
        let ccomand = spawn(&mut sim, &rules, "CCOMAND", "Americans", 21, 5);
        let terror = spawn(&mut sim, &rules, "TERROR", "Americans", 23, 5);
        let dtruck = spawn(&mut sim, &rules, "DTRUCK", "Americans", 25, 5);

        let p = |id| fps_special_profile(&sim, id, &rules).expect("profile");
        assert_eq!(p(yuri).click, FpsClickAction::MindControl);
        assert_eq!(p(yuri).deploy, FpsDeployAction::InfantryDeploy);
        assert!(!p(yuri).chrono_teleport);
        assert_eq!(p(mind).click, FpsClickAction::MindControl);
        assert_eq!(p(mind).deploy, FpsDeployAction::None);
        assert_eq!(p(ivan).click, FpsClickAction::IvanBomb);
        assert!(!p(ivan).chrono_teleport);
        assert_eq!(p(civan).click, FpsClickAction::IvanBomb);
        assert_eq!(p(civan).deploy, FpsDeployAction::ChronoTeleport);
        assert!(p(civan).chrono_teleport);
        assert_eq!(p(deso).click, FpsClickAction::Fire);
        assert_eq!(p(deso).deploy, FpsDeployAction::InfantryDeploy);
        assert_eq!(p(dron).click, FpsClickAction::Parasite);
        assert_eq!(p(cleg).click, FpsClickAction::Temporal);
        assert_eq!(p(cleg).deploy, FpsDeployAction::ChronoTeleport);
        assert_eq!(p(seal).click, FpsClickAction::Fire);
        assert!(p(seal).c4);
        assert_eq!(p(ccomand).deploy, FpsDeployAction::ChronoTeleport);
        assert!(p(ccomand).c4);
        assert_eq!(p(terror).click, FpsClickAction::Suicide);
        assert_eq!(p(terror).deploy, FpsDeployAction::None);
        assert_eq!(p(dtruck).click, FpsClickAction::Suicide);
        assert_eq!(p(dtruck).deploy, FpsDeployAction::None);
    }

    #[test]
    fn mind_control_hit_reaches_the_capture_owner() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            yuri,
            tank,
            "Controller",
            Some("MindControl")
        ));
        let victim = sim.substrate.entities.get(tank).unwrap();
        assert_eq!(victim.mind_control.controller(), Some(yuri));
        assert_eq!(
            sim.interner.resolve(victim.owner()),
            "Americans",
            "the victim changes house"
        );
    }

    #[test]
    fn ivan_bomb_hit_attaches_through_the_bomb_owner() {
        let rules = rules();
        let mut sim = scene(&rules);
        let ivan = spawn(&mut sim, &rules, "IVAN", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            ivan,
            tank,
            "IvanWH",
            Some("IvanBombGun")
        ));
        assert!(sim.bomb_carriers().contains(&tank));
        assert!(sim.substrate.entities.get(tank).unwrap().bomb.is_some());
    }

    #[test]
    fn parasite_hit_attaches_the_terror_drone() {
        let rules = rules();
        let mut sim = scene(&rules);
        let drone = spawn(&mut sim, &rules, "DRON", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            drone,
            tank,
            "ParasiteWH",
            Some("DroneJump")
        ));
        assert_eq!(
            sim.substrate.entities.get(tank).unwrap().parasite.eater(),
            Some(drone)
        );
        if sim
            .substrate
            .entities
            .get(drone)
            .unwrap()
            .lifecycle
            .in_limbo()
        {
            assert_eq!(sim.fps_parasite_host(drone), Some(tank));
        }
    }

    #[test]
    fn temporal_hit_starts_the_warp_on_the_target() {
        let rules = rules();
        let mut sim = scene(&rules);
        let cleg = spawn(&mut sim, &rules, "CLEG", "Americans", 10, 10);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 11, 10);
        assert!(hit(
            &mut sim,
            &rules,
            cleg,
            tank,
            "TemporalWH",
            Some("NeutronRifle")
        ));
        assert_eq!(
            sim.substrate
                .entities
                .get(cleg)
                .unwrap()
                .temporal
                .warp_target(),
            Some(tank)
        );
    }

    #[test]
    fn suicide_weapon_damages_its_owner_and_consumes_the_shot() {
        let rules = rules();
        let mut sim = scene(&rules);
        let terror = spawn(&mut sim, &rules, "TERROR", "Americans", 10, 10);
        let before = sim.substrate.entities.get(terror).unwrap().health.current();
        assert!(sim.fps_suicide_shot(terror, &rules, None, FrameEffects::default()));
        let entity = sim.substrate.entities.get(terror).unwrap();
        assert!(entity.health.current() < before || !entity.lifecycle.object_alive());
    }

    #[test]
    fn c4_target_admission_requires_a_c4_man_and_a_can_c4_building() {
        let rules = rules();
        let mut sim = scene(&rules);
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 5, 5);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 6, 5);
        let tank = spawn(&mut sim, &rules, "HTNK", "Russians", 8, 8);
        assert!(fps_c4_target_admits(&sim, seal, lab, &rules));
        assert!(!fps_c4_target_admits(&sim, seal, tank, &rules));
        assert_eq!(
            fps_click_action(&sim, seal, Some(tank), &rules),
            FpsClickAction::Fire,
            "a vehicle is not a stock C4 target"
        );
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 3, 3);
        assert!(!fps_c4_target_admits(&sim, yuri, lab, &rules));
    }

    #[test]
    fn c4_plant_uses_the_existing_arrival_owner() {
        let rules = rules();
        let mut sim = scene(&rules);
        let lab = spawn(&mut sim, &rules, "LAB", "Russians", 6, 6);
        let seal = spawn(&mut sim, &rules, "SEAL", "Americans", 7, 6);
        sim.substrate
            .entities
            .get_mut(seal)
            .unwrap()
            .position
            .put_world_xy([6 * 256 + 128, 6 * 256 + 128]);
        assert!(
            sim.fps_plant_c4(seal, lab, &rules, None, FrameEffects::default()),
            "standing on the foundation plants the charge"
        );
        assert!(
            sim.substrate
                .entities
                .get(lab)
                .unwrap()
                .building
                .pending_c4_detonation
                .pending()
                .is_some()
        );
    }

    #[test]
    fn deployed_desolator_radiates_and_undeploy_stops_the_stance() {
        let rules = rules();
        let mut sim = scene(&rules);
        let deso = spawn(&mut sim, &rules, "DESO", "Americans", 10, 10);
        sim.take_fps_unit_control(deso, &rules);
        assert_eq!(
            sim.toggle_fps_deploy(&rules, Some(&rules.overlay_registry())),
            Ok(true)
        );
        assert!(
            sim.substrate
                .entities
                .get(deso)
                .unwrap()
                .infantry_deploy_doing()
        );
        // Deployed Guard521320's desolator arm fires weapon 1 at the own cell
        // when the site is below a third of its RadLevel. Drive real frames so
        // the deploy sequence, Guard dispatch and radiation decay all run.
        for _ in 0..30 {
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        assert!(
            sim.radiation.cell_level((10, 10)) > 0.0,
            "deployed DESO creates its radiation field"
        );
        assert_eq!(
            sim.toggle_fps_deploy(&rules, Some(&rules.overlay_registry())),
            Ok(false)
        );
        assert!(
            !sim.substrate
                .entities
                .get(deso)
                .unwrap()
                .infantry_deploy_doing()
        );
    }

    /// `G` on a piloted Yuri enters the retail deployed stance and fires its
    /// `DeployFireWeapon` (`PsiWave` / `SuperPsiWave`) psychic shockwave at
    /// nearby enemies without any manual target selection.
    #[test]
    fn deployed_yuri_fires_its_psi_wave_from_the_deployed_stance() {
        let rules = rules();
        let mut sim = scene(&rules);
        let yuri = spawn(&mut sim, &rules, "YURI", "Americans", 10, 10);
        let foe = spawn(&mut sim, &rules, "SEAL", "Russians", 11, 10);
        let before = sim.substrate.entities.get(foe).unwrap().health.current();
        sim.take_fps_unit_control(yuri, &rules);
        assert_eq!(
            sim.toggle_fps_deploy(&rules, Some(&rules.overlay_registry())),
            Ok(true)
        );
        assert!(
            sim.substrate
                .entities
                .get(yuri)
                .unwrap()
                .infantry_deploy_doing()
        );
        for _ in 0..10 {
            sim.advance_tick(&[], Some(&rules), None, None, 15);
        }
        let after = sim.substrate.entities.get(foe);
        assert!(
            after.is_none_or(|e| !e.lifecycle.object_alive() || e.health.current() < before),
            "deployed YURI's PsiWave must strike nearby enemies"
        );
    }
}
