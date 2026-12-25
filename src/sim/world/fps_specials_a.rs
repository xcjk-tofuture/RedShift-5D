//! FPS-mode simulation bridges for stream A's special units:
//! the Brute (`BRUTE`), the attack dogs (`DOG`/`ADOG`/`YDOG`/`YADOG`), the
//! freed slave (`SLAV`), and the three miners (`HARV`, `CMIN`, `SMIN` and its
//! deployed refinery).
//!
//! The standalone 3D FPS controller in `world/mod.rs` and
//! `app/input/camera_3d.rs` predates these units: it picks the primary weapon
//! unconditionally, hard-codes a dog bite as 4 damage against non-infantry,
//! misses the retail `BRUTE` spelling in its melee set, fires an invented
//! `SA` round from an unarmed Chrono/Slave Miner, and rejects every
//! `DeploysInto=`/`UndeploysInto=` structure. This module owns the missing
//! data-driven decisions so the shared FPS entry points can delegate to one
//! implementation instead of growing another name table.
//!
//! Native evidence for the decisions reproduced here:
//! - `TechnoClass::What_Weapon_Should_I_Use @ 0x006F3330` (weapon slot):
//!   the Brute's anti-infantry primary has zero Verses against heavy armor,
//!   so its secondary `Smash` is selected against tanks/buildings.
//! - `TechnoClass::GetFireError @ 0x006FC0B0`: `Natural=` refuses an
//!   `Unnatural=` target (T14, `0x006FC1B6`), which keeps dogs off Brutes.
//! - Warhead `Verses` (`WarheadTypeClass+0xA0`): a zero multiplier is the
//!   reason dogs cannot hurt vehicles or wood/steel structures.
//! - `UnitClass::Deploy @ 0x007393C0` and `BuildingClass::Mission_Selling`
//!   `0x00449CEA` (`UndeploysInto=`): `SMIN` <-> its refinery type.
//! - `UnitClass::Mission_Harvest` Teleporter arm (`0x0073EB3A`) and
//!   `FootClass::Find_Docking_Bay @ 0x004DEE50`: the Chrono Miner warps to
//!   an owned refinery's staging cell.
//! - `SlaveManagerClass::FreeSlaves @ 0x006B0AE0` (freed slaves survive with
//!   their type's `Primary=`; an enslaved slave stays owned by its manager).

use crate::map::entities::EntityCategory;
use crate::rules::object_type::ObjectType;
use crate::rules::ruleset::RuleSet;
use crate::sim::combat::combat_weapon;
use crate::sim::game_entity::GameEntity;
use crate::sim::world::{FrameEffects, Simulation};

/// Retail names for the Brute. `BRUT` is retained because the first FPS
/// melee table already spelled it that way; the shipped type is `BRUTE`.
pub const BRUTE_TYPE_NAMES: &[&str] = &["BRUTE", "BRUT"];

/// Retail attack-dog names (Allied, Soviet and Yuri variants).
pub const DOG_TYPE_NAMES: &[&str] = &["DOG", "ADOG", "YDOG", "YADOG"];

/// The stream-A units whose FPS behaviour differs from the generic path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsSpecial {
    Brute,
    Dog,
    Slave,
    WarMiner,
    ChronoMiner,
    SlaveMiner,
    Other,
}

/// Classify a type for the FPS bridges. Type keys win where gamemd itself
/// keys on the type (`Natural=`/`Unnatural=` for dogs/brutes and the
/// `Enslaves=`/`Teleporter=`/`Harvester=` keys for the miners); the name
/// lists only cover stock identities that have no dedicated boolean.
pub fn fps_special(object: &ObjectType, type_name: &str) -> FpsSpecial {
    let upper = type_name.to_ascii_uppercase();
    if DOG_TYPE_NAMES.iter().any(|name| upper == *name) {
        return FpsSpecial::Dog;
    }
    if BRUTE_TYPE_NAMES.iter().any(|name| upper == *name)
        || (object.category == crate::rules::object_type::ObjectCategory::Infantry
            && object.close_range
            && object.unnatural)
    {
        return FpsSpecial::Brute;
    }
    if upper == "SLAV" {
        return FpsSpecial::Slave;
    }
    if object.category == crate::rules::object_type::ObjectCategory::Vehicle
        && object.enslaves.is_some()
        && object.deploys_into.is_some()
    {
        return FpsSpecial::SlaveMiner;
    }
    if object.teleporter && object.harvester {
        return FpsSpecial::ChronoMiner;
    }
    if object.harvester {
        return FpsSpecial::WarMiner;
    }
    FpsSpecial::Other
}

/// A weapon slot the native selection ladder answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpsWeaponChoice {
    /// `0` = Primary, `1` = Secondary.
    pub slot: usize,
    pub weapon: String,
}

fn weapon_name_at<'r>(
    object: &'r ObjectType,
    rules: &'r RuleSet,
    veterancy: u16,
    index: i32,
) -> Option<&'r str> {
    combat_weapon::weapon_for_index(object, veterancy, index)
        .and_then(|record| record.weapon_id)
        .filter(|name| rules.weapon(name).is_some())
}

/// Run `TechnoClass::What_Weapon_Should_I_Use @ 0x006F3330` for an FPS shot.
///
/// The shared `spawn_fps_bullet` currently takes `primary_for_tier`, which
/// makes the Brute fight tanks and buildings with its anti-infantry punch.
/// Feeding the aimed target here selects the retail slot (the Brute's
/// `Smash` against heavy armor). `None` means the type has no usable weapon
/// at all (stock `CMIN`, `SMIN`): the caller must not fire.
pub fn fps_select_weapon(
    sim: &Simulation,
    shooter_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
) -> Option<FpsWeaponChoice> {
    let shooter = sim.substrate.entities.get(shooter_id)?;
    if !shooter.is_object_alive() || shooter.in_limbo() || shooter.health.current() <= 0 {
        return None;
    }
    let object = sim.object_type(shooter.type_ref(), rules)?;
    let attacker = combat_weapon::attacker_facts(shooter, object);
    let target_facts = target_id.and_then(|tid| {
        let target = sim.substrate.entities.get(tid)?;
        if !target.is_object_alive() || target.in_limbo() {
            return None;
        }
        let target_object = sim.object_type(target.type_ref(), rules)?;
        let is_ally = target.owner() == shooter.owner()
            || sim.house_alliances.is_allied(
                &sim.interner,
                shooter.owner(),
                target.owner(),
            );
        Some(combat_weapon::techno_target_facts(
            target,
            target_object,
            sim.resolved_terrain.as_ref(),
            is_ally,
            rules,
            &sim.interner,
        ))
    });
    let index = combat_weapon::what_weapon_should_i_use(
        rules,
        object,
        &attacker,
        target_facts.as_ref(),
        |slot| weapon_name_at(object, rules, attacker.veterancy, slot).and_then(|n| rules.weapon(n)),
    );
    let weapon = weapon_name_at(object, rules, attacker.veterancy, index)?.to_owned();
    Some(FpsWeaponChoice {
        slot: usize::from(index == 1),
        weapon,
    })
}

/// The result of applying the stream-A fire gates before an FPS shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpsFireAdmission {
    /// Not a stream-A unit; the caller keeps the existing generic behaviour.
    NotSpecial,
    Allowed,
    /// The type has no `Primary=`/`Secondary=` weapon (stock Chrono/Slave
    /// Miner). Firing would otherwise invent a 28-damage `SA` round.
    NoWeapon,
    /// `Natural=` attacker against an `Unnatural=` target (dogs vs Brute).
    UnnaturalTarget,
    /// A dog bite against anything that is not infantry.
    NonInfantryTarget,
    /// This weapon's `Verses` gives the target armor a zero multiplier.
    NoArmorDamage,
}

/// Decide whether an FPS shot from a stream-A unit may damage `target_id`.
///
/// This mirrors the specific `GetFireError`/`SelectWeapon` gates that the
/// direct FPS fire path bypasses. Other units return [`FpsFireAdmission::NotSpecial`]
/// so their existing behaviour is untouched.
pub fn fps_fire_admission(
    sim: &Simulation,
    shooter_id: u64,
    target_id: Option<u64>,
    rules: &RuleSet,
) -> FpsFireAdmission {
    let Some(shooter) = sim.substrate.entities.get(shooter_id) else {
        return FpsFireAdmission::NotSpecial;
    };
    let Some(object) = sim.object_type(shooter.type_ref(), rules) else {
        return FpsFireAdmission::NotSpecial;
    };
    let type_name = sim.interner.resolve(shooter.type_ref());
    let special = fps_special(object, type_name);
    if special == FpsSpecial::Other {
        return FpsFireAdmission::NotSpecial;
    }
    let Some(choice) = fps_select_weapon(sim, shooter_id, target_id, rules) else {
        return FpsFireAdmission::NoWeapon;
    };
    let Some(target_id) = target_id else {
        return FpsFireAdmission::Allowed;
    };
    let Some(target) = sim.substrate.entities.get(target_id) else {
        return FpsFireAdmission::Allowed;
    };
    let Some(target_object) = sim.object_type(target.type_ref(), rules) else {
        return FpsFireAdmission::Allowed;
    };
    // T14 `0x006FC1B6`: a Natural attacker refuses an Unnatural target. This
    // is what keeps dogs from one-shotting a Brute (armor `none` would
    // otherwise pass the Verses test).
    if object.natural && target_object.unnatural {
        return FpsFireAdmission::UnnaturalTarget;
    }
    // A dog's reach is its bite: retail data cannot express "infantry only"
    // with versus alone for every modded armor, so keep the type rule.
    if special == FpsSpecial::Dog && target.category() != EntityCategory::Infantry {
        return FpsFireAdmission::NonInfantryTarget;
    }
    if matches!(special, FpsSpecial::Dog | FpsSpecial::Brute)
        && let Some(weapon) = rules.weapon(&choice.weapon)
    {
        let damages = rules
            .weapon_warhead(weapon)
            .is_some_and(|warhead| warhead.interaction(target_object.armor_id()).can_fire());
        if !damages {
            return FpsFireAdmission::NoArmorDamage;
        }
    }
    // A dog sees through a spy's disguise: the bite is admitted even while
    // the target still wears the borrowed identity. Detection itself
    // (clearing the disguise) is [`fps_dog_detect_spies_around`]'s job.
    if special == FpsSpecial::Dog
        && target
            .seldom.disguise
            .as_ref()
            .is_some_and(|disguise| disguise.is_disguised())
    {
        return FpsFireAdmission::Allowed;
    }
    FpsFireAdmission::Allowed
}

/// The melee shapes the FPS bullet path recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FpsMeleeKind {
    /// Brute smash (`Punch`/`Smash`, `InvisibleLow`/`Smashing`).
    BruteSmash,
    /// Attack-dog bite (`Jaw`, parasite warhead; the retail one-shot).
    DogBite,
    /// Terror Drone (kept so the existing melee arm does not regress).
    TerrorDrone,
    Contact,
}

/// Stock contact-only animations carry no visible travelling projectile.
pub fn contact_only(name: &str) -> bool {
    matches!(name, "MUMY" | "SLAV" | "DNOA" | "DNOB" | "ALL" | "JOSH" | "POLARB" | "SQD"
        | "DOG" | "ADOG" | "YDOG" | "YADOG" | "BRUT" | "BRUTE" | "DRON" | "WWLF")
}

/// The melee shape for a type, if any. Recognises the retail `BRUTE` spelling
/// (the old FPS table only had `BRUT`, so Brutes fired a ranged slug).
pub fn fps_melee_kind(object: &ObjectType, type_name: &str) -> Option<FpsMeleeKind> {
    let upper = type_name.to_ascii_uppercase();
    if upper == "DRON" {
        return Some(FpsMeleeKind::TerrorDrone);
    }
    match fps_special(object, type_name) {
        FpsSpecial::Dog => Some(FpsMeleeKind::DogBite),
        FpsSpecial::Brute if matches!(upper.as_str(), "BRUTE" | "BRUT") => Some(FpsMeleeKind::BruteSmash),
        _ if contact_only(&upper) => Some(FpsMeleeKind::Contact),
        FpsSpecial::Brute => Some(FpsMeleeKind::BruteSmash),
        _ => None,
    }
}

/// Close-quarters reach in cells for the FPS bullet. Dogs lunge slightly
/// farther than the Brute (the existing FPS tuning; `Range=1.5` in retail).
pub fn fps_melee_reach_cells(kind: FpsMeleeKind, range_mult: f32) -> f32 {
    let base = if kind == FpsMeleeKind::DogBite {
        2.95
    } else {
        2.75
    };
    base * range_mult.clamp(0.8, 1.8)
}

/// Damage one melee hit applies, before the warhead's Verses.
///
/// A dog's bite is the retail infantry one-shot (220); against anything else
/// it does nothing, instead of the old unconditional 4. The Brute and drone
/// keep their weapon damage with the FPS floor.
pub fn fps_melee_hit_damage(
    kind: FpsMeleeKind,
    target_category: EntityCategory,
    weapon_damage: i32,
) -> i32 {
    match kind {
        FpsMeleeKind::DogBite => {
            if target_category == EntityCategory::Infantry {
                220
            } else {
                0
            }
        }
        FpsMeleeKind::Contact => weapon_damage,
        FpsMeleeKind::BruteSmash | FpsMeleeKind::TerrorDrone => weapon_damage.max(65),
    }
}

/// How an `SMIN`/its deployed refinery responds to the FPS `G` key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FpsDeploySpecial {
    /// An `SMIN`-class unit with `DeploysInto=` (the shared `is_mcv` path
    /// already converts it; the FPS camera needs the successor's id).
    UnitDeploysInto(String),
    /// A deployed miner building with `UndeploysInto=`; `toggle_fps_deploy`
    /// currently rejects every Structure, so this is the missing branch.
    BuildingUndeploysInto(String),
}

/// The stream-A deploy action for a type. `None` means the generic deploy
/// entry points already cover it, or the unit has no retail `D` action
/// (`HARV`, `CMIN`, the Brute, dogs and the slave).
pub fn fps_deploy_special(
    object: &ObjectType,
    category: EntityCategory,
    rules: &RuleSet,
) -> Option<FpsDeploySpecial> {
    match category {
        EntityCategory::Unit | EntityCategory::Aircraft if object.enslaves.is_some() => {
            let target = object.deploys_into.as_deref()?;
            rules.object(target)?;
            Some(FpsDeploySpecial::UnitDeploysInto(target.to_owned()))
        }
        EntityCategory::Structure => {
            let target = object.undeploys_into.as_deref()?;
            let unit = rules.object(target)?;
            // Only the deployed miner (SMIN <-> refinery) is in stream A;
            // a Construction Yard already has its own RTS path.
            (unit.resource_gatherer || unit.enslaves.is_some())
                .then(|| FpsDeploySpecial::BuildingUndeploysInto(target.to_owned()))
        }
        _ => None,
    }
}

/// Whether a building is the deployed form of a slave/war miner, which the
/// FPS camera may keep attached so `G` can pack it up again. Without this,
/// `is_valid_fps_entity` drops the camera the frame an `SMIN` deploys.
pub fn fps_is_deployed_miner_building(object: &ObjectType, rules: &RuleSet) -> bool {
    if object.category != crate::rules::object_type::ObjectCategory::Building {
        return false;
    }
    object
        .undeploys_into
        .as_deref()
        .and_then(|name| rules.object(name))
        .is_some_and(|unit| unit.resource_gatherer || unit.enslaves.is_some())
}

/// Whether a building is an armed attack/defense structure that the player may
/// possess with `E` (always third-person, stationary turret/emitter control).
pub fn fps_is_defense_structure(object: &ObjectType, rules: &RuleSet) -> bool {
    if object.category != crate::rules::object_type::ObjectCategory::Building
        || fps_is_deployed_miner_building(object, rules)
    {
        return false;
    }
    let has_offensive_weapon = (0..crate::rules::object_type::WEAPON_SLOT_COUNT).any(|slot| {
        object
            .weapon_at(slot)
            .or_else(|| object.elite_weapon_at(slot))
            .and_then(|name| rules.weapon(name))
            .is_some_and(|weapon| weapon.damage > 0)
    });
    if has_offensive_weapon {
        return true;
    }
    let is_explicit_defense = object.is_base_defense
        || object.has_turret
        || object.turret_anim_is_voxel
        || matches!(
            object.id.to_ascii_uppercase().as_str(),
            "GTGCAN"
                | "GAPILL"
                | "NASAM"
                | "ATESLA"
                | "NALASR"
                | "NAFLAK"
                | "TESLA"
                | "YAGGUN"
                | "YAPSYT"
        );
    if !is_explicit_defense {
        return false;
    }
    (0..crate::rules::object_type::WEAPON_SLOT_COUNT).any(|slot| {
        object
            .weapon_at(slot)
            .or_else(|| object.elite_weapon_at(slot))
            .and_then(|name| rules.weapon(name))
            .is_some_and(|weapon| weapon.damage != 0)
    })
}

/// Freed slaves are infantry with their type's `Primary=`, so the FPS fire
/// path works once the manager has released them. An enslaved slave stays
/// bound to its master's harvest cycle and must not be taken over.
pub fn fps_slave_can_be_possessed(entity: &GameEntity) -> bool {
    entity.seldom.slave.owner().is_none()
}

/// FPS direct movement is for mobile units; a deployed-miner structure is
/// attached only so `G` can undeploy it.
pub fn fps_direct_drive_allowed(category: EntityCategory) -> bool {
    category != EntityCategory::Structure
}

/// Types the FPS chrono key may warp: the Chrono Legionnaire special case
/// already in the camera, plus any `Teleporter=` miner (`CMIN`).
pub fn fps_chrono_capable(object: &ObjectType, type_name: &str) -> bool {
    object.teleporter || type_name.eq_ignore_ascii_case("CLEG")
}

/// The staging cell a Chrono Miner warps to: the nearest owned refinery
/// from its `Dock=` list (`Find_Docking_Bay @ 0x004DEE50`) and that
/// refinery's `QueueingCell=`-seeded passable cell (`Mission_Harvest` state 2,
/// `0x0073EB3A..0x0073EE68`). `None` when the type is not a Teleporter
/// harvester or the house owns no matching refinery.
///
/// The hold's fullness is deliberately not a gate: an FPS pilot may bring a
/// partial (or empty) Chrono Miner home whenever it wants. The caller
/// performs the actual position change through
/// `Simulation::fps_chrono_teleport_to`, the single owner of the FPS chrono
/// jump; this function only resolves the destination.
pub fn fps_chrono_return_destination(
    sim: &mut Simulation,
    id: u64,
    rules: &RuleSet,
) -> Option<(u16, u16)> {
    let dock_types = {
        let entity = sim.substrate.entities.get(id)?;
        if !entity.is_object_alive() || entity.in_limbo() || entity.health.current() <= 0 {
            return None;
        }
        let object = sim.object_type(entity.type_ref(), rules)?;
        if !object.teleporter || !object.harvester {
            return None;
        }
        object.dock.clone()
    };
    if dock_types.is_empty() {
        return None;
    }
    let bay = crate::sim::miner::miner_system::find_docking_bay(
        sim,
        rules,
        id,
        &dock_types,
        false,
        false,
        &mut FrameEffects::default(),
    )?;
    crate::sim::miner::miner_system::refinery_staging_cell(sim, rules, bay)
}

/// One FPS `F`-key harvest step for a `HARV`/`CMIN`. The pilot stands on (or
/// next to) a Tiberium cell: scan the miner's own cell and its eight
/// neighbours in a fixed order, cut one density level through the production
/// `UnitClass::Harvest_Ore_Tick @ 0x0073D450` kernel ([`extract_bale`]), and
/// store the bale in the miner's hold.
///
/// Returns `Ok((gained, stored))` where `gained` is the credit value of the
/// bale just cut and `stored` is the hold's total credit value afterwards, or
/// a Chinese user-facing message when the hold is full or no adjacent cell
/// carries ore.
pub fn fps_harvest_ore_step(
    sim: &mut Simulation,
    miner_id: u64,
    rules: &RuleSet,
    overlay_registry: Option<&crate::rules::overlay_types::OverlayTypeRegistry>,
    _effects: &mut FrameEffects<'_>,
) -> Result<(i32, i32), &'static str> {
    let cell = {
        let entity = sim
            .substrate
            .entities
            .get(miner_id)
            .filter(|entity| {
                entity.is_object_alive() && !entity.in_limbo() && entity.health.current() > 0
            })
            .ok_or("当前单位已失效")?;
        let object = sim
            .object_type(entity.type_ref(), rules)
            .ok_or("当前单位类型不可读")?;
        if !object.harvester {
            return Err("当前单位不是采矿车");
        }
        let miner = entity.miner.as_ref().ok_or("当前单位不是采矿车")?;
        if miner.is_full() {
            return Err("矿石舱已满，请先返回精炼厂卸矿");
        }
        (entity.position.rx(), entity.position.ry())
    };

    // Deterministic scan: own cell first, then the eight neighbours clockwise.
    // The native harvest tick cuts one level at a time, so the first hit wins.
    const OFFSETS: [(i32, i32); 25] = [
        (0, 0),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
        (2, 0),
        (2, 1),
        (2, 2),
        (1, 2),
        (0, 2),
        (-1, 2),
        (-2, 2),
        (-2, 1),
        (-2, 0),
        (-2, -1),
        (-2, -2),
        (-1, -2),
        (0, -2),
        (1, -2),
        (2, -2),
        (2, -1),
    ];
    for (dx, dy) in OFFSETS {
        let cx = i32::from(cell.0) + dx;
        let cy = i32::from(cell.1) + dy;
        if cx < 0 || cy < 0 || cx > i32::from(u16::MAX) || cy > i32::from(u16::MAX) {
            continue;
        }
        let candidate = (cx as u16, cy as u16);
        if !crate::sim::miner::ore_scan::cell_is_tiberium_land(sim, overlay_registry, candidate) {
            continue;
        }
        let bale = crate::sim::miner::extract_bale(
            &sim.terrain_objects,
            &sim.ore_growth_config,
            &mut sim.ore_growth_state,
            &sim.session,
            &mut sim.scenario_rng,
            &sim.substrate,
            &mut sim.resolved_terrain,
            &mut sim.overlay_grid,
            &mut sim.dirty_cells,
            rules,
            overlay_registry,
            candidate,
        )
        .map_err(|_| "矿石图像无效，无法采集")?;
        let Some(bale) = bale else {
            continue;
        };
        let stored = {
            let entity = sim
                .substrate
                .entities
                .get_mut(miner_id)
                .ok_or("当前单位已失效")?;
            let miner = entity.miner.as_deref_mut().ok_or("当前单位不是采矿车")?;
            miner.add_bales(bale, 1);
            miner
                .cargo()
                .iter()
                .map(|bale| i32::from(bale.value))
                .sum::<i32>()
        };
        return Ok((i32::from(bale.value), stored));
    }
    Err("附近没有可采集的矿石")
}

/// FPS docking hand-off: when `miner_id` stands on or beside one of its own
/// `Dock=` refineries, pay every stored bale to the refinery owner through
/// [`crate::sim::miner::pay_refinery_owner`] and leave the hold empty.
/// Returns the base credit value paid, or `None` when the miner is not at a
/// refinery or is already empty.
///
/// The empty replacement keeps the chassis and capacity (the same
/// `MinerKind`/`Storage=` the constructor would install); only the hold and
/// its latches reset, which is what a completed unload means for an FPS
/// pilot that never entered the mission's docking state machine.
pub fn fps_unload_miner_if_at_refinery(
    sim: &mut Simulation,
    miner_id: u64,
    rules: &RuleSet,
) -> Option<i32> {
    let (cell, dock_types, miner_owner, kind, storage) = {
        let entity = sim.substrate.entities.get(miner_id).filter(|entity| {
            entity.is_object_alive() && !entity.in_limbo() && entity.health.current() > 0
        })?;
        let object = sim.object_type(entity.type_ref(), rules)?;
        let kind = crate::sim::miner::miner_kind_for_object(object)?;
        let miner = entity.miner.as_ref()?;
        if miner.cargo().is_empty() {
            return None;
        }
        (
            (entity.position.rx(), entity.position.ry()),
            object.dock.clone(),
            entity.owner(),
            kind,
            object.storage.max(0) as u16,
        )
    };
    if dock_types.is_empty() {
        return None;
    }
    let (mx, my) = (i32::from(cell.0), i32::from(cell.1));
    // A refinery's foundation is the building's own footprint; a unit cannot
    // stand on it, so count the ring one cell around the footprint as
    // "docked" for the FPS hand-off.
    let mut bay: Option<u64> = None;
    for building in sim.substrate.entities.values() {
        if !building.is_object_alive()
            || building.in_limbo()
            || building.owner() != miner_owner
            || building.category() != EntityCategory::Structure
        {
            continue;
        }
        let Some(building_object) = sim.object_type(building.type_ref(), rules) else {
            continue;
        };
        if !dock_types
            .iter()
            .any(|dock| dock.eq_ignore_ascii_case(&building_object.id))
        {
            continue;
        }
        let (fw, fh) = building_object.foundation.dimensions();
        let bx = i32::from(building.position.rx());
        let by = i32::from(building.position.ry());
        let within = mx >= bx.saturating_sub(1)
            && my >= by.saturating_sub(1)
            && mx <= bx.saturating_add(i32::from(fw))
            && my <= by.saturating_add(i32::from(fh));
        if within && bay.is_none_or(|current| building.stable_id() < current) {
            bay = Some(building.stable_id());
        }
    }
    let bay = bay?;

    let mut cargo: Vec<crate::sim::miner::CargoBale> = sim
        .substrate
        .entities
        .get(miner_id)
        .and_then(|entity| entity.miner.as_ref())
        .map(|miner| miner.cargo().to_vec())
        .unwrap_or_default();
    let mut credits = 0_i32;
    while let Some((slot, bales)) = crate::sim::miner::drain_first_slot(&mut cargo) {
        if let Some(tiberium) = rules.tiberium_types.get(slot) {
            credits = credits.saturating_add(tiberium.value.saturating_mul(bales));
        }
        crate::sim::miner::pay_refinery_owner(sim, rules, bay, slot, bales);
    }
    if let Some(entity) = sim.substrate.entities.get_mut(miner_id) {
        entity.miner = Some(Box::new(crate::sim::miner::Miner::new(
            kind,
            &crate::sim::miner::MinerConfig::default(),
            storage,
        )));
    }
    Some(credits)
}

/// An Attack Dog (`DOG`/`ADOG`/`YDOG`/`YADOG`) sniffs out enemy disguised
/// infantry around itself. Every enemy `DisguiseRuntime` within
/// `radius_cells` (cell-space Euclidean distance) is cleared, which is what
/// lets the FPS bite admit the target. Returns how many disguises dropped.
///
/// Only infantry wear a disguise that a dog can detect; a Mirage Tank's
/// disguise is not touched.
pub fn fps_dog_detect_spies_around(
    sim: &mut Simulation,
    dog_id: u64,
    radius_cells: f32,
) -> usize {
    let Some(dog) = sim.substrate.entities.get(dog_id) else {
        return 0;
    };
    let type_name = sim.interner.resolve(dog.type_ref()).to_ascii_uppercase();
    if !DOG_TYPE_NAMES.iter().any(|name| type_name == *name) {
        return 0;
    }
    let owner = dog.owner();
    let (dog_x, dog_y) = (
        f32::from(dog.position.rx()),
        f32::from(dog.position.ry()),
    );
    let radius = radius_cells.max(0.0);
    let radius_sq = radius * radius;
    let mut cleared = Vec::new();
    for entity in sim.substrate.entities.values() {
        if entity.stable_id() == dog_id
            || entity.category() != EntityCategory::Infantry
            || !entity.is_object_alive()
            || entity.in_limbo()
        {
            continue;
        }
        let Some(disguise) = entity.seldom.disguise.as_ref() else {
            continue;
        };
        if !disguise.is_disguised() {
            continue;
        }
        let other = entity.owner();
        if other == owner || sim.house_alliances.is_allied(&sim.interner, owner, other) {
            continue;
        }
        let dx = f32::from(entity.position.rx()) - dog_x;
        let dy = f32::from(entity.position.ry()) - dog_y;
        if dx * dx + dy * dy <= radius_sq {
            cleared.push(entity.stable_id());
        }
    }
    for id in &cleared {
        if let Some(entity) = sim.substrate.entities.get_mut(*id)
            && let Some(disguise) = entity.seldom.disguise.as_mut()
        {
            disguise.clear_unit();
        }
    }
    cleared.len()
}

#[cfg(all(test, tests_sim_world_c_o))]
mod tests {
    use super::*;
    use crate::sim::house_state::HouseState;

    /// Retail-shaped synthetic data: the Brute's anti-infantry primary has
    /// zero Verses against heavy armor, while `Smash` covers it; the dog jaw
    /// uses the retail `ParasiteDog` versus row; the miners reproduce the
    /// stock `DeploysInto=`/`UndeploysInto=` pair.
    const STREAM_A_RULES: &str = "\
[InfantryTypes]
0=BRUTE
1=DOG
2=SLAV
3=GI
[VehicleTypes]
0=MTNK
1=CMIN
2=HARV
3=SMIN
[BuildingTypes]
0=YAREFN
[BRUTE]
Strength=300
Armor=none
Speed=4
Primary=Punch
Secondary=Smash
ElitePrimary=SmashE
CloseRange=yes
Unnatural=yes
[DOG]
Strength=100
Armor=none
Speed=6
Primary=Jaw
Natural=yes
DetectDisguise=yes
[SLAV]
Strength=125
Armor=none
Speed=4
Storage=4
Primary=SHOVEL
[GI]
Strength=125
Armor=none
Speed=4
Primary=M60
[MTNK]
Strength=300
Armor=heavy
Speed=6
[CMIN]
Strength=1000
Armor=heavy
Speed=4
Harvester=yes
Teleporter=yes
Storage=1
Dock=YAREFN
Primary=none
Secondary=<none>
[HARV]
Strength=1000
Armor=heavy
Speed=4
Harvester=yes
Primary=M60
[SMIN]
Strength=2000
Armor=heavy
Speed=3
DeploysInto=YAREFN
Enslaves=SLAV
SlavesNumber=1
[YAREFN]
Strength=2000
Armor=wood
Foundation=1x1
DockUnload=yes
UndeploysInto=SMIN
Enslaves=SLAV
SlavesNumber=1
[Punch]
Damage=25
ROF=20
Range=1.5
Warhead=PunchWH
[Smash]
Damage=100
ROF=60
Range=1.5
Warhead=SmashWH
[SmashE]
Damage=145
ROF=60
Range=1.5
Warhead=SmashWH
[M60]
Damage=15
ROF=20
Range=5
Warhead=SA
[Jaw]
Damage=100
ROF=10
Range=1.5
Warhead=DogJaw
[SHOVEL]
Damage=25
ROF=20
Range=1.5
Warhead=SA
[Warheads]
2=PunchWH
3=SmashWH
4=DogJaw
[PunchWH]
Verses=100%,100%,100%,0%,0%,0%,0%,0%,0%,0%,0%
[SmashWH]
Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%
[DogJaw]
Verses=100%,100%,100%,0%,0%,0%,0%,0%,0%,0%,0%
Parasite=yes
";

    fn fixture() -> (Simulation, RuleSet) {
        let (mut sim, rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(STREAM_A_RULES);
        let owner = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(owner, 0, None, true, 0, 10));
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(enemy, 0, None, true, 0, 10));
        sim.session.set_current_house_for_test(Some(owner));
        (sim, rules)
    }

    #[test]
    fn brute_switches_to_smash_against_armor_and_keeps_punch_for_foot() {
        let (mut sim, rules) = fixture();
        let brute = sim
            .spawn_object("BRUTE", "Americans", 10, 10, 0, &rules)
            .expect("spawn BRUTE");
        let tank = sim
            .spawn_object("MTNK", "Russians", 11, 10, 0, &rules)
            .expect("spawn MTNK");
        assert_eq!(
            fps_select_weapon(&sim, brute, Some(tank), &rules),
            Some(FpsWeaponChoice {
                slot: 1,
                weapon: "Smash".to_string(),
            })
        );
        let gi = sim
            .spawn_object("GI", "Russians", 10, 12, 0, &rules)
            .expect("spawn GI");
        assert_eq!(
            fps_select_weapon(&sim, brute, Some(gi), &rules),
            Some(FpsWeaponChoice {
                slot: 0,
                weapon: "Punch".to_string(),
            })
        );
    }

    #[test]
    fn dogs_refuse_unnatural_brutes_vehicles_and_accept_infantry() {
        let (mut sim, rules) = fixture();
        let dog = sim
            .spawn_object("DOG", "Americans", 10, 10, 0, &rules)
            .expect("spawn DOG");
        let brute = sim
            .spawn_object("BRUTE", "Russians", 11, 10, 0, &rules)
            .expect("spawn BRUTE");
        assert_eq!(
            fps_fire_admission(&sim, dog, Some(brute), &rules),
            FpsFireAdmission::UnnaturalTarget
        );
        let tank = sim
            .spawn_object("MTNK", "Russians", 10, 12, 0, &rules)
            .expect("spawn MTNK");
        assert_eq!(
            fps_fire_admission(&sim, dog, Some(tank), &rules),
            FpsFireAdmission::NonInfantryTarget
        );
        let gi = sim
            .spawn_object("GI", "Russians", 12, 10, 0, &rules)
            .expect("spawn GI");
        assert_eq!(
            fps_fire_admission(&sim, dog, Some(gi), &rules),
            FpsFireAdmission::Allowed
        );
    }

    #[test]
    fn dog_bite_is_lethal_only_to_infantry() {
        assert_eq!(
            fps_melee_hit_damage(FpsMeleeKind::DogBite, EntityCategory::Infantry, 100),
            220
        );
        assert_eq!(
            fps_melee_hit_damage(FpsMeleeKind::DogBite, EntityCategory::Unit, 100),
            0
        );
        assert_eq!(
            fps_melee_hit_damage(FpsMeleeKind::BruteSmash, EntityCategory::Unit, 40),
            65
        );
    }

    #[test]
    fn unarmed_miners_have_no_fps_weapon_and_the_war_miner_keeps_its_gun() {
        let (mut sim, rules) = fixture();
        let cmin = sim
            .spawn_object("CMIN", "Americans", 10, 10, 0, &rules)
            .expect("spawn CMIN");
        assert_eq!(fps_select_weapon(&sim, cmin, None, &rules), None);
        assert_eq!(
            fps_fire_admission(&sim, cmin, None, &rules),
            FpsFireAdmission::NoWeapon
        );
        let harv = sim
            .spawn_object("HARV", "Americans", 12, 10, 0, &rules)
            .expect("spawn HARV");
        assert_eq!(
            fps_select_weapon(&sim, harv, None, &rules),
            Some(FpsWeaponChoice {
                slot: 0,
                weapon: "M60".to_string(),
            })
        );
    }

    #[test]
    fn slave_miner_deploys_into_its_refinery_and_the_refinery_packs_back() {
        let (_sim, rules) = fixture();
        let smin = rules.object("SMIN").expect("SMIN");
        assert_eq!(
            fps_deploy_special(smin, EntityCategory::Unit, &rules),
            Some(FpsDeploySpecial::UnitDeploysInto("YAREFN".to_string()))
        );
        let refinery = rules.object("YAREFN").expect("YAREFN");
        assert_eq!(
            fps_deploy_special(refinery, EntityCategory::Structure, &rules),
            Some(FpsDeploySpecial::BuildingUndeploysInto(
                "SMIN".to_string()
            ))
        );
        assert!(fps_is_deployed_miner_building(refinery, &rules));
        // HARV and CMIN have no DeploysInto= at all.
        for name in ["HARV", "CMIN"] {
            let object = rules.object(name).expect(name);
            assert_eq!(fps_deploy_special(object, EntityCategory::Unit, &rules), None);
        }
        assert!(!fps_direct_drive_allowed(EntityCategory::Structure));
        assert!(fps_direct_drive_allowed(EntityCategory::Unit));
    }

    #[test]
    fn only_a_freed_slave_is_possessable_and_only_a_teleporter_miner_warps() {
        let (_sim, rules) = fixture();
        let mut slave = GameEntity::test_default_of_category(
            1,
            "SLAV",
            "Americans",
            3,
            4,
            EntityCategory::Infantry,
        );
        slave.seldom.slave = crate::sim::slave_manager::SlaveLink::for_test(Some(9), Vec::new());
        assert!(!fps_slave_can_be_possessed(&slave));
        slave.seldom.slave = crate::sim::slave_manager::SlaveLink::for_test(None, Vec::new());
        assert!(fps_slave_can_be_possessed(&slave));

        let cmin = rules.object("CMIN").expect("CMIN");
        assert!(fps_chrono_capable(cmin, "CMIN"));
        let harv = rules.object("HARV").expect("HARV");
        assert!(!fps_chrono_capable(harv, "HARV"));
    }

    #[test]
    fn a_chrono_miner_returns_to_an_owned_refinery_even_when_not_full() {
        let (mut sim, rules) = fixture();
        let cmin = sim
            .spawn_object("CMIN", "Americans", 10, 10, 0, &rules)
            .expect("spawn CMIN");
        assert!(
            sim.substrate.entities.get(cmin).unwrap().miner.is_some(),
            "stock CMIN carries a Miner component"
        );
        // Empty hold: an FPS pilot may still go home.
        assert_eq!(fps_chrono_return_destination(&mut sim, cmin, &rules), None);
        let _refinery = sim
            .spawn_object("YAREFN", "Americans", 14, 10, 0, &rules)
            .expect("spawn YAREFN");
        assert!(sim.rebuild_dynamic_navigation(&rules));
        let destination = fps_chrono_return_destination(&mut sim, cmin, &rules);
        assert!(
            destination.is_some(),
            "an empty Chrono Miner still resolves its owned refinery's staging cell"
        );
    }

    fn harvest_fixture() -> (Simulation, RuleSet) {
        let text = format!(
            "{STREAM_A_RULES}{}",
            crate::sim::tiberium::test_support::tiberium_rules_text()
        );
        let (mut sim, rules, _registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(&text);
        let owner = sim.interner.intern("Americans");
        sim.houses
            .register(HouseState::new(owner, 0, None, true, 0, 10));
        let enemy = sim.interner.intern("Russians");
        sim.houses
            .register(HouseState::new(enemy, 0, None, true, 0, 10));
        sim.session.set_current_house_for_test(Some(owner));
        (sim, rules)
    }

    #[test]
    fn fps_harvest_step_cuts_one_adjacent_tiberium_level_and_reports_full() {
        use crate::sim::tiberium::test_support::{
            bales_at, overlay_registry_with_land, place_tiberium_on_map,
        };
        let (mut sim, rules) = harvest_fixture();
        let registry = overlay_registry_with_land();
        let cmin = sim
            .spawn_object("CMIN", "Americans", 10, 10, 0, &rules)
            .expect("spawn CMIN");
        place_tiberium_on_map(&mut sim, (11, 10), crate::sim::miner::ResourceType::Ore, 4);
        assert_eq!(bales_at(&sim, 11, 10), 4);

        let (gained, stored) = fps_harvest_ore_step(
            &mut sim,
            cmin,
            &rules,
            Some(registry),
            &mut FrameEffects::default(),
        )
        .expect("adjacent ore is harvested");
        assert_eq!(gained, 25, "Riparius Value=25");
        assert_eq!(stored, 25);
        assert_eq!(bales_at(&sim, 11, 10), 3, "one density level was cut");
        // STREAM_A's CMIN has Storage=1, so the hold is now full.
        let error = fps_harvest_ore_step(
            &mut sim,
            cmin,
            &rules,
            Some(registry),
            &mut FrameEffects::default(),
        )
        .expect_err("a full hold refuses the next cut");
        assert!(error.contains("矿石舱已满"), "user-facing error: {error}");
    }

    #[test]
    fn fps_harvest_step_reports_when_no_ore_is_nearby() {
        use crate::sim::tiberium::test_support::overlay_registry_with_land;
        let (mut sim, rules) = harvest_fixture();
        let cmin = sim
            .spawn_object("CMIN", "Americans", 16, 16, 0, &rules)
            .expect("spawn CMIN");
        let error = fps_harvest_ore_step(
            &mut sim,
            cmin,
            &rules,
            Some(overlay_registry_with_land()),
            &mut FrameEffects::default(),
        )
        .expect_err("no ore nearby");
        assert!(error.contains("附近没有可采集的矿石"), "error: {error}");
    }

    #[test]
    fn fps_unload_pays_a_docked_refinery_and_empties_the_hold() {
        use crate::rules::tiberium_type::TiberiumTypeId;
        use crate::sim::miner::{CargoBale, ResourceType};
        let (mut sim, rules) = harvest_fixture();
        let owner = sim.interner.get("Americans").expect("owner house");
        let cmin = sim
            .spawn_object("CMIN", "Americans", 10, 10, 0, &rules)
            .expect("spawn CMIN");
        let _refinery = sim
            .spawn_object("YAREFN", "Americans", 11, 10, 0, &rules)
            .expect("spawn YAREFN");
        let bale = CargoBale::of_type(TiberiumTypeId(0), ResourceType::Ore, &rules)
            .expect("Riparius bale");
        sim.substrate
            .entities
            .get_mut(cmin)
            .unwrap()
            .miner
            .as_mut()
            .unwrap()
            .set_cargo_for_test(vec![bale, bale]);
        let before = crate::sim::credit_income::available_money(&sim.houses, owner);
        let paid = fps_unload_miner_if_at_refinery(&mut sim, cmin, &rules)
            .expect("a docked miner unloads");
        assert_eq!(paid, 50, "two Riparius bales at Value=25");
        assert_eq!(
            crate::sim::credit_income::available_money(&sim.houses, owner),
            before + 50
        );
        assert!(
            sim.substrate
                .entities
                .get(cmin)
                .unwrap()
                .miner
                .as_ref()
                .unwrap()
                .cargo()
                .is_empty(),
            "the hold empties"
        );

        let far = sim
            .spawn_object("CMIN", "Americans", 17, 16, 0, &rules)
            .expect("spawn far CMIN");
        sim.substrate
            .entities
            .get_mut(far)
            .unwrap()
            .miner
            .as_mut()
            .unwrap()
            .set_cargo_for_test(vec![bale]);
        assert_eq!(
            fps_unload_miner_if_at_refinery(&mut sim, far, &rules),
            None,
            "a miner away from its refinery does not unload"
        );
    }

    #[test]
    fn dogs_sniff_out_enemy_disguised_infantry_in_range() {
        let (mut sim, rules) = fixture();
        let dog = sim
            .spawn_object("DOG", "Americans", 10, 10, 0, &rules)
            .expect("spawn DOG");
        let near = sim
            .spawn_object("GI", "Russians", 11, 10, 0, &rules)
            .expect("spawn near GI");
        let far = sim
            .spawn_object("GI", "Russians", 17, 16, 0, &rules)
            .expect("spawn far GI");
        let friendly = sim
            .spawn_object("GI", "Americans", 10, 11, 0, &rules)
            .expect("spawn friendly GI");
        for id in [near, far, friendly] {
            let entity = sim.substrate.entities.get_mut(id).unwrap();
            entity.seldom.disguise = Some(crate::sim::cloak_disguise::DisguiseRuntime::new(0));
            entity.seldom.disguise.as_mut().unwrap().acquire(0, None, None);
        }
        assert_eq!(
            fps_fire_admission(&sim, dog, Some(near), &rules),
            FpsFireAdmission::Allowed,
            "a dog bite admits a disguised enemy spy"
        );
        assert_eq!(
            fps_dog_detect_spies_around(&mut sim, dog, 3.0),
            1,
            "only the enemy infantry inside the radius loses its disguise"
        );
        assert!(
            !sim.substrate
                .entities
                .get(near)
                .unwrap()
                .seldom.disguise
                .as_ref()
                .unwrap()
                .is_disguised()
        );
        assert!(
            sim.substrate
                .entities
                .get(far)
                .unwrap()
                .seldom.disguise
                .as_ref()
                .unwrap()
                .is_disguised(),
            "out of range stays disguised"
        );
        assert!(
            sim.substrate
                .entities
                .get(friendly)
                .unwrap()
                .seldom.disguise
                .as_ref()
                .unwrap()
                .is_disguised(),
            "allies are never sniffed"
        );
    }
}