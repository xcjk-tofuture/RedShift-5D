//! Regression tests for FPS occupancy sync, airborne takeoff/retirement cleanup,
//! and Magnetron wave anchor consistency.

use super::*;
use crate::map::entities::EntityCategory;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::terrain_rules::LandType;
use crate::sim::movement::locomotor::MovementLayer;
use crate::util::lepton::LEPTONS_PER_CELL_I32;

fn has_occupancy_id(sim: &Simulation, id: u64) -> bool {
    let w = sim
        .resolved_terrain
        .as_ref()
        .map_or(64, |t| t.width());
    let h = sim
        .resolved_terrain
        .as_ref()
        .map_or(64, |t| t.height());
    for ry in 0..h {
        for rx in 0..w {
            if let Some(occ) = sim.substrate.occupancy.get(rx, ry)
                && occ.occupants.iter().any(|o| o.entity_id == id)
            {
                return true;
            }
        }
    }
    false
}

const FPS_SHORE_RULES: &str = r#"
[VehicleTypes]
0=MTNK
1=HOVR
2=FAST
3=SUB
4=BSUB

[SUB]
Strength=400
Naval=yes
Speed=5
SpeedType=Float
MovementZone=Water
Locomotor={2BEA74E1-7CCA-11d3-BE14-00104B62A16C}
Primary=Torpedo

[BSUB]
Strength=800
Naval=yes
Speed=5
SpeedType=Float
MovementZone=Water
Locomotor={2BEA74E1-7CCA-11d3-BE14-00104B62A16C}
Primary=Torpedo

[Torpedo]
Damage=100
ROF=80
Range=8
Projectile=TestTorp
Warhead=SA

[TestTorp]
Level=yes

[MTNK]
Strength=300
Speed=6
SpeedType=Track
MovementZone=Normal
Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}

[HOVR]
Strength=300
Speed=6
SpeedType=Hover
MovementZone=Amphibious
Locomotor={4A582742-9839-11d1-B709-00A024DDAFD1}

[FAST]
Strength=300
Speed=100
SpeedType=Track
MovementZone=Normal
Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}

[Beach]
Foot=0%
Track=0%
Wheel=0%
Hover=75%

[Water]
Foot=0%
Track=0%
Wheel=0%
Hover=100%
Float=100%
"#;

fn fps_shore_fixture() -> (Simulation, RuleSet, OverlayTypeRegistry) {
    let (mut sim, rules, registry) =
        crate::sim::world::entry_test_fixture::fixture_with_rules(FPS_SHORE_RULES);
    let owner = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        owner, 0, None, true, 0, 10,
    ));
    (sim, rules, registry)
}

fn set_fps_shore_cell(sim: &mut Simulation, rules: &RuleSet, rx: u16, ry: u16, land: LandType) {
    let semantics = rules
        .terrain_rules
        .semantics_for_land_type(land.as_index())
        .unwrap();
    let cell = sim
        .resolved_terrain
        .as_mut()
        .unwrap()
        .cell_mut_for_test(rx, ry)
        .unwrap();
    cell.land_type = land.as_index();
    cell.base_land_type = land.as_index();
    cell.speed_costs = semantics.speed_costs;
    cell.base_speed_costs = semantics.speed_costs;
}

#[test]
fn fps_elite_tesla_hits_launch_two_real_fragments_from_the_victim() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else {
        return;
    };
    let rules = &retail.rules;
    for kind in ["SHK", "TTNK"] {
        for elite in [false, true] {
            let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
            sim.intern_rule_type_ids(rules);
            sim.resolve_type_handles(rules);
            let source = sim.spawn_object(kind, "Americans", 13, 16, 64, rules).unwrap();
            let victim = sim.spawn_object("MTNK", "Russians", 16, 16, 0, rules).unwrap();
            let left = sim.spawn_object("MTNK", "Russians", 16, 15, 0, rules).unwrap();
            let right = sim.spawn_object("MTNK", "Russians", 16, 17, 0, rules).unwrap();
            sim.spawn_object("MTNK", "Americans", 17, 16, 0, rules).unwrap();
            if elite {
                sim.substrate.entities.get_mut(source).unwrap().veterancy.set_elite();
            }
            sim.set_fps_controlled_entity(Some(source));
            sim.spawn_fps_bullet_with_target(
                source, Some(victim), [13.5, 0.45, 16.5], [1.0, 0.0, 0.0],
                rules, [1.0; 3], true,
            ).unwrap();
            sim.step_fps_bullets(rules, Some(rules.overlay_registry()), &mut FrameEffects::default());
            let children = sim.projectiles().iter().filter(|(_, p)| p.source_id() == source)
                .map(|(_, p)| p).collect::<Vec<_>>();
            assert_eq!(children.len(), if elite { 2 } else { 0 }, "{kind}");
            if elite {
                for target in [left, right] {
                    assert!(children.iter().any(|p| {
                        p.target() == crate::sim::projectile::ProjectileTarget::Entity(target)
                            && p.launch_origin().x / 256 == 16
                            && p.launch_origin().y / 256 == 16
                    }));
                }
            }
        }
    }
}

#[test]
fn fps_ifv_keeps_the_selected_gunner_weapon_in_flight() {
    let (mut sim, rules, _) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=FV\n[FV]\nStrength=200\nSpeed=6\nGunner=yes\nPassengers=1\nSizeLimit=2\n\
         TurretCount=4\nWeaponCount=17\nWeapon8=CRNuke\nWeapon17=CRMissileLauncher\nWeapon1=HoverMissile\nWeapon2=RepairBullet\n\
         Weapon3=CRM60\nWeapon4=CRFlakGuyGun\nWeapon5=CRMP5\nWeapon6=AWPE\nWeapon7=CRElectricBolt\n\
         [InfantryTypes]\n2=E1\n[E1]\nStrength=100\nSpeed=4\nSize=1\nIFVMode=2\n\
         [HoverMissile]\nDamage=25\nROF=20\nRange=6\nProjectile=AAHeatSeeker2\nWarhead=SA\n\
         [CRM60]\nDamage=25\nROF=20\nRange=6\nProjectile=InvisibleLow\nWarhead=SA\n\
         [CRElectricBolt]\nDamage=60\nROF=20\nRange=6\nProjectile=InvisibleLow\nIsElectricBolt=yes\nWarhead=SA\n\
         [CRMissileLauncher]\nDamage=30\nROF=20\nRange=6\nProjectile=AAHeatSeeker2\nWarhead=SA\nBurst=2\n\
         [CRNuke]\nDamage=200\nROF=15\nWarhead=SA\nRadLevel=500\nSuicide=yes\n\
         [AWPE]\nDamage=125\nRange=10\nWarhead=SA\nProjectile=InvisibleLow\n\
         [CRFlakGuyGun]\nDamage=25\nRange=6\nProjectile=FlakTProj\nWarhead=SA\n\
         [CRMP5]\nDamage=125\nRange=6\nProjectile=InvisibleLow\nWarhead=SA\n\
         [RepairBullet]\nDamage=-50\nRange=4\nProjectile=InvisibleLow\nWarhead=SA\n\
         [Projectiles]\n0=InvisibleLow\n1=AAHeatSeeker2\n2=FlakTProj\n[InvisibleLow]\nInviso=yes\n\
         [AAHeatSeeker2]\nROT=60\n[FlakTProj]\nFlakScatter=yes\n",
    );
    let owner = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(owner, 0, None, true, 0, 10));
    let fv = sim.spawn_object("FV", owner, 10, 10, 0, &rules).unwrap();
    let gi = sim.spawn_object("E1", owner, 11, 10, 0, &rules).unwrap();
    assert_eq!(sim.fps_gunner_shot(fv, &rules), Some(GunnerShot::Missile));
    assert!(crate::sim::passenger::board_passenger(&mut sim, &rules, gi, fv,
        crate::sim::passenger::BoardingArm::InfantryTransport, None, &mut FrameEffects::default()));
    sim.set_fps_controlled_entity(Some(fv));
    assert!(sim.spawn_fps_bullet(fv, [10.5,0.5,10.5], [1.,0.,0.], &rules, [1.;3], true).is_some());
    assert_eq!(sim.fps_bullets.len(), 1);
    let rifle = sim.fps_bullets.pop().unwrap();
    assert_eq!(rifle.projectile_name, "InvisibleLow");
    assert!(!rifle.is_beam && !rifle.is_explosive && rifle.homing_turn_rad == 0.);
    for (slot, kind) in [(1, GunnerShot::Repair), (3, GunnerShot::Flak),
        (4, GunnerShot::Rifle), (5, GunnerShot::Sniper), (6, GunnerShot::Tesla), (0, GunnerShot::Missile)] {
        sim.substrate.entities.get_mut(fv).unwrap().set_gunner_weapon(slot, rules.object("FV").unwrap(), rules.ares());
        assert_eq!(sim.fps_gunner_shot(fv, &rules), Some(kind));
    }
    assert_eq!(rifle.gunner, Some(GunnerShot::Rifle));
    sim.substrate.entities.get_mut(fv).unwrap().set_gunner_weapon(16, rules.object("FV").unwrap(), rules.ares());
    sim.fps_fire_cooldown_ticks = 0;
    assert!(sim.spawn_fps_bullet(fv, [10.5,0.5,10.5], [1.,0.,0.], &rules, [1.;3], false).is_some());
    assert_eq!(sim.fps_bullets.len(), 2);
    assert!(sim.fps_bullets.iter().all(|b| b.gunner == Some(GunnerShot::Missile) && b.damage == 30));
    sim.substrate.entities.get_mut(fv).unwrap().set_gunner_weapon(7, rules.object("FV").unwrap(), rules.ares());
    assert_eq!(sim.fps_gunner_shot(fv, &rules), Some(GunnerShot::Heavy));
    assert_eq!(fps_specials_b::fps_click_action(&sim, fv, None, &rules), fps_specials_b::FpsClickAction::Suicide);
}

#[test]
fn fps_racks_use_distinct_ports_and_elite_followup_without_an_extra_trigger() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else { return };
    let rules = &retail.rules;
    for kind in ["FV", "BSUB"] {
        for elite in [false, true] {
            let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
            sim.intern_rule_type_ids(rules);
            sim.resolve_type_handles(rules);
            if kind == "BSUB" {
                for x in 10..=20 {
                    set_fps_shore_cell(&mut sim, rules, x, 16, LandType::Water);
                }
            }
            let id = sim.spawn_object(kind, "Americans", 10, 16, 64, rules).unwrap();
            if elite {
                sim.substrate.entities.get_mut(id).unwrap().veterancy.set_elite();
            }
            sim.set_fps_controlled_entity(Some(id));
            sim.set_fps_aim_world_hint(Some([16.5, 0.2, 16.5]));
            sim.spawn_fps_bullet_with_ports(
                id, None, [10.5, 0.7, 16.3], [1.0, 0.0, 0.0], rules, [1.0; 3], false,
                Some([10.5, 0.7, 16.7]),
            ).unwrap();
            assert_eq!(sim.fps_bullets.len(), 2, "{kind}");
            assert_eq!(sim.fps_bullets[0].start_pos[2], 16.3);
            assert_eq!(sim.fps_bullets[1].start_pos[2], 16.7);
            assert!(sim.fps_bullets[0].vel[2] > 0. && sim.fps_bullets[1].vel[2] < 0.);
            if kind == "FV" {
                assert_eq!(sim.fps_bullets[0].damage, if elite { 116 } else { 25 });
            }
            for _ in 0..2 {
                sim.step_fps_bullets(rules, Some(rules.overlay_registry()), &mut FrameEffects::default());
            }
            assert_eq!(sim.fps_bullets.len(), if kind == "FV" && elite { 4 } else { 2 }, "{kind} elite={elite}");
            assert!(sim.fps_salvos.is_empty());
        }
    }
}

#[test]
fn boomer_switches_by_hit_each_shot_and_a_shoreline_hull_wins_over_land() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else { return };
    let rules = &retail.rules;
    let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
    sim.intern_rule_type_ids(rules);
    sim.resolve_type_handles(rules);
    // The synthetic map has no theater WaterSet. Separate its default
    // tile 0 from water tiles so the retail land-targeting check sees land.
    sim.resolved_terrain.as_mut().unwrap().set_projectile_water_set_base(1000);
    for x in 10..=16 {
        set_fps_shore_cell(&mut sim, rules, x, 16, LandType::Water);
    }
    let id = sim.spawn_object("BSUB", "Americans", 10, 16, 64, rules).unwrap();
    let ship = sim.spawn_object("DEST", "Russians", 16, 16, 0, rules).unwrap();
    sim.set_fps_controlled_entity(Some(id));
    let land = [21.5, 0.0, 16.5];
    let sea = [14.5, 0.0, 16.5];
    assert!(!sim.fps_boomer_uses_cruise(id, Some(ship), land, rules));
    assert!(sim.fps_boomer_uses_cruise(id, None, land, rules));
    // The lent-frame HUD can query the same tiles without touching the actor store.
    assert!(!sim.fps_boomer_land_cell(14, 16));
    assert!(sim.fps_boomer_land_cell(21, 16));
    assert!(!sim.fps_handle_special_r(id, None, rules, None, &mut FrameEffects::default()).consumed);
    for (point, expected) in [(sea, 2), (land, 2), (sea, 4)] {
        sim.fps_fire_cooldown_ticks = 0;
        sim.set_fps_aim_world_hint(Some(point));
        sim.spawn_fps_bullet_with_target(
            id, None, [10.5, 0.5, 16.5], [1.0, -0.1, 0.0], rules, [1.0; 3], false,
        ).expect("ready Boomer shot");
        assert_eq!(sim.fps_bullets.len(), expected);
        assert!(sim.fps_bullets.iter().all(|b| b.projectile_name == "TORP"));
    }
    let rack = sim.substrate.entities.get(id).unwrap().spawn_manager.as_ref().unwrap();
    assert!(rack.count_docked_spawns() < rack.slots().len());
}

#[test]
fn fps_missile_tracks_a_moving_low_hitbox_through_terminal_flight() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else { return };
    let rules = &retail.rules;
    let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
    sim.intern_rule_type_ids(rules);
    sim.resolve_type_handles(rules);
    let id = sim.spawn_object("FV", "Americans", 10, 16, 64, rules).unwrap();
    let dog = sim.spawn_object("DOG", "Russians", 14, 16, 0, rules).unwrap();
    let original_hp = sim.substrate.entities.get(dog).unwrap().health.current();
    sim.update_fps_entity_local_bounds(&[(dog, [-0.15, 0.02, -0.15], [0.15, 0.21, 0.15])]);
    sim.set_fps_controlled_entity(Some(id));
    sim.spawn_fps_bullet_with_target(
        id, Some(dog), [10.5, 0.7, 16.5], [1.0, 0.0, 0.0], rules, [1.0; 3], false,
    ).unwrap();
    for tick in 0..18 {
        sim.substrate.entities.get_mut(dog).unwrap().position
            .put_world_xy([14 * 256 + 128, 16 * 256 + 128 + tick * 20]);
        sim.step_fps_bullets(rules, Some(rules.overlay_registry()), &mut FrameEffects::default());
        if sim.fps_impact_events.iter().any(|ev| ev.target_id == Some(dog)) {
            let damage: i32 = sim.fps_impact_events.iter()
                .filter(|ev| ev.target_id == Some(dog)).map(|ev| ev.damage_dealt).sum();
            assert_eq!(sim.substrate.entities.get(dog).unwrap().health.current(), original_hp - damage);
            return;
        }
    }
    panic!("locked missile failed to intersect the moving dog's bounds");
}

#[test]
fn changing_pilots_keeps_each_submarines_own_reload() {
    let (mut sim, rules, _) = fps_shore_fixture();
    for x in 10..=11 {
        set_fps_shore_cell(&mut sim, &rules, x, 15, LandType::Water);
    }
    let sub = sim.spawn_object("SUB", "Americans", 10, 15, 0, &rules).unwrap();
    let boomer = sim.spawn_object("BSUB", "Americans", 11, 15, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(sub));
    sim.fps_fire_cooldown_ticks = 80;
    sim.set_fps_controlled_entity(None);
    sim.set_fps_controlled_entity(Some(boomer));
    assert_eq!(sim.fps_fire_cooldown_ticks, 0);
    sim.fps_fire_cooldown_ticks = 40;
    sim.set_fps_controlled_entity(Some(sub));
    assert_eq!(sim.fps_fire_cooldown_ticks, 80);
    sim.set_fps_controlled_entity(Some(boomer));
    assert_eq!(sim.fps_fire_cooldown_ticks, 40);
}

#[test]
fn fps_torpedoes_cross_open_water_but_stop_at_the_first_shore() {
    for (kind, muzzle_y, shore) in [
        ("SUB", -0.2, false),
        ("BSUB", 1.2, false),
        ("SUB", 0.0, true),
    ] {
        let (_, rules, registry) = fps_shore_fixture();
        let mut sim = crate::sim::arena_fixture::rival_arena(&rules, 31);
        sim.intern_rule_type_ids(&rules);
        sim.resolve_type_handles(&rules);
        // Flood the whole channel and rebuild navigation before placing ships.
        crate::sim::arena_fixture::flood(&mut sim, &rules, 32,
            (10..=19).filter(|&x| !shore || x != 14)
                .flat_map(|x| (14..=16).map(move |y| (x,y))));
        sim.resolved_terrain.as_mut().unwrap().set_projectile_water_set_base(1000);
        let sub = sim
            .spawn_object_with_overlay_registry(kind, "Americans", 10, 15, 0, &rules, &registry)
            .unwrap();
        let target = sim
            .spawn_object_with_overlay_registry("SUB", "Russians", 18, 15, 0, &rules, &registry)
            .unwrap();
        sim.set_fps_combat_scales(100, 100);
        sim.set_fps_aim_world_hint(Some([18.5, 0.0, 15.5]));
        sim.spawn_fps_bullet_with_target(
            sub,
            Some(target),
            [10.5, muzzle_y, 15.5],
            [1.0, -0.3, 0.0],
            &rules,
            [1.0; 3],
            false,
        )
        .expect("fire at a distant ship");
        for _ in 0..8 {
            sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        }
        let impact = sim.fps_impact_events.last().expect("ship or shore");
        if shore {
            assert!((14.0..15.0).contains(&impact.hit_pos[0]));
            assert_eq!(
                sim.substrate.entities.get(target).unwrap().health.current(),
                400
            );
        } else {
            assert_eq!(impact.target_id, Some(target), "{kind} at {:?}, ship {:?}",
                impact.hit_pos, crate::sim::movement::ground_pose::position_world_xy(
                    &sim.entities().get(target).unwrap().position));
            assert!(impact.damage_dealt > 0);
        }
    }
}

// These collision fixtures drive toward obstacles east of the spawn.
fn drive_east(sim: &mut Simulation, speed: f32) {
    let id = sim.fps_controlled_entity.unwrap();
    let frame = sim.session.binary_frame();
    sim.substrate.entities.get_mut(id).unwrap().body_facing.snap(0x4000, frame);
    sim.set_fps_direct_move(Some((speed, 0.0, 0x4000)));
}

#[test]
fn fps_solo_hull_modes_preserve_manual_turns_and_scale_travel() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let id = sim.spawn_object("MTNK", "Americans", 12, 12, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(id));
    let step = |s: &mut Simulation, forward: f32, right: f32| {
        s.set_fps_direct_move(Some((right, -forward, 0)));
        s.step_fps_direct_control(Some(&rules), Some(&registry));
        let unit = s.entities().get(id).unwrap();
        (unit.body_facing.current(0), crate::sim::movement::ground_pose::position_world_xy(&unit.position))
    };
    sim.substrate.entities.get_mut(id).unwrap().body_facing.snap(0x4000, 0);
    let (idle, start) = step(&mut sim, 0., 0.);
    let (normal, _) = step(&mut sim, 0., 1.);
    sim.substrate.entities.get_mut(id).unwrap().body_facing.snap(idle, 0);
    sim.set_fps_drive_options(100, 200, 0, 200, 1);
    let (straight, moved) = step(&mut sim, 1., 0.);
    assert_eq!(straight, idle, "traditional W follows the hull, not the north-facing camera");
    assert_eq!(moved, [start[0] + 30, start[1]]);
    sim.set_fps_drive_options(100, 100, 0, 200, 2);
    let (turned, at) = step(&mut sim, 0., 1.);
    assert_eq!(turned - idle, 2 * (normal - idle), "D wins over mouse aim");
    assert_eq!(at, moved);
    assert_eq!(step(&mut sim, 0., 0.), (idle, moved), "mouse steers even at rest");
    sim.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
    assert_eq!(step(&mut sim, 0., 0.), (idle, moved), "local steering must not enter lockstep");
}

#[test]
fn fps_solo_car_requires_throttle_and_directional_mode_accepts_strafe() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let id = sim.spawn_object("MTNK", "Americans", 12, 12, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(id));
    sim.substrate.entities.get_mut(id).unwrap().body_facing.snap(0, 0);
    let step = |s: &mut Simulation, mode, forward: f32| {
        s.set_fps_drive_options(100, 100, 0, 100, mode);
        s.set_fps_direct_move(Some((0.7, -forward, 0)));
        s.step_fps_direct_control(Some(&rules), Some(&registry));
        let tank = s.entities().get(id).unwrap();
        (tank.body_facing.current(0), crate::sim::movement::ground_pose::position_world_xy(&tank.position))
    };
    let parked = crate::sim::movement::ground_pose::position_world_xy(
        &sim.entities().get(id).unwrap().position,
    );
    let (idle, start) = step(&mut sim, 3, 0.);
    assert_eq!(start, parked);
    assert_eq!(idle, 0);
    let (right, forward) = step(&mut sim, 3, 0.7);
    assert!(right > 0 && right < 0x4000);
    let (reversed, before) = step(&mut sim, 3, -0.7);
    assert_eq!(reversed, idle);
    let (_, after) = step(&mut sim, 4, 0.);
    assert!(after[0] > before[0] && after[1] == before[1]);
    // The forward and reverse steps travel at different headings.
    assert!(forward[1] < start[1] && before[1] > forward[1]);
}

#[test]
fn fps_solo_damage_is_limited_to_the_controlled_actor_and_offline_play() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let pilot = sim.spawn_object("MTNK", "Americans", 12, 12, 0, &rules).unwrap();
    let enemy = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        enemy, 1, None, false, 0, 20,
    ));
    let target = sim.spawn_object("MTNK", "Russians", 16, 12, 0, &rules).unwrap();
    let warhead = sim.interner.intern("SA");
    let hit = |s: &mut Simulation, from: u64, to: u64| {
        let hp = s.entities().get(to).unwrap().health.current();
        s.apply_fps_entity_damage(to, 40, from, None, warhead, &rules, Some(&registry), &mut FrameEffects::default());
        hp - s.entities().get(to).unwrap().health.current()
    };
    sim.set_fps_drive_options(200, 100, 50, 100, 0);
    sim.set_fps_controlled_entity(Some(pilot));
    assert_eq!(hit(&mut sim, pilot, target), 80);
    assert_eq!(hit(&mut sim, target, pilot), 20);
    sim.set_fps_controlled_entity(None);
    assert_eq!(hit(&mut sim, pilot, target), 40);
    sim.set_fps_controlled_entity(Some(pilot));
    sim.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
    assert_eq!(hit(&mut sim, pilot, target), 40);
    assert_eq!(hit(&mut sim, target, pilot), 40);
}

#[test]
fn fps_drive_reverses_along_the_tracks_and_pivots_without_strafing() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let tank = sim.spawn_object("MTNK", "Americans", 12, 12, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(tank));
    assert!(sim.fps_hull_steering(tank));
    sim.substrate.entities.get_mut(tank).unwrap().body_facing.snap(0x4000, 0);
    let xy = |s: &Simulation| crate::sim::movement::ground_pose::position_world_xy(
        &s.entities().get(tank).unwrap().position);
    let before = xy(&sim);
    // Looking west, hull east: S drives west without turning the nose around.
    sim.set_fps_direct_move(Some((1., 0., 0xc000)));
    sim.step_fps_direct_control(Some(&rules), Some(&registry));
    let after = xy(&sim);
    assert!(after[0] < before[0]);
    assert_eq!(after[1], before[1]);
    assert_eq!(sim.entities().get(tank).unwrap().body_facing.current(0), 0x4000);
    // D rotates about the centre.
    sim.set_fps_direct_move(Some((1., 0., 0)));
    for _ in 0..8 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }
    assert_eq!(xy(&sim), after);
    assert!(sim.entities().get(tank).unwrap().body_facing.current(0) > 0x4000);
    // During a reversing turn the centre moves only along the new hull axis.
    sim.set_fps_direct_move(Some((-0.707, 0.707, 0)));
    sim.step_fps_direct_control(Some(&rules), Some(&registry));
    let [x, z] = xy(&sim);
    let [hx, hz] = Simulation::fps_hull_axis(sim.entities().get(tank).unwrap().body_facing.current(0));
    let (dx, dz) = ((x - after[0]) as f32, (z - after[1]) as f32);
    assert!(dx * hx + dz * hz < 0.);
    assert!((dx * hz - dz * hx).abs() < 1.);
}

#[test]
fn fps_w_tracks_aim_without_strafing_and_s_keeps_the_hull() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let tank = sim.spawn_object("MTNK", "Americans", 12, 12, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(tank));
    let unit = sim.substrate.entities.get_mut(tank).unwrap();
    unit.body_facing.snap(0x4000, 0);
    unit.barrel_facing = Some(crate::sim::movement::FacingClass::new(0x4000, 8));
    let xy = |s: &Simulation| crate::sim::movement::ground_pose::position_world_xy(
        &s.entities().get(tank).unwrap().position);
    let heading = |sim: &Simulation| sim.entities().get(tank).unwrap()
        .body_facing.current(sim.session.binary_frame());
    let drive = |sim: &mut Simulation, frame, aim, throttle| {
        sim.session.set_binary_frame_for_test(frame);
        let [x, z] = Simulation::fps_hull_axis(aim);
        sim.set_fps_direct_move(Some((x * throttle, z * throttle, aim)));
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    };
    let start = xy(&sim);
    drive(&mut sim, 0, 0xc000, 0.);
    assert_eq!(heading(&sim), 0x4000);
    assert_eq!(xy(&sim), start);
    drive(&mut sim, 1, 0xc000, 1.);
    assert_ne!(heading(&sim), 0x4000);
    assert_eq!(xy(&sim), start, "do not drive away while turning around");
    for frame in 2..52 {
        let before = xy(&sim);
        drive(&mut sim, frame, 0xc000, 1.);
        let after = xy(&sim);
        let [x, z] = Simulation::fps_hull_axis(heading(&sim));
        let dx = (after[0] - before[0]) as f32;
        let dz = (after[1] - before[1]) as f32;
        assert!((dx*z - dz*x).abs() < 1.);
    }
    assert_eq!(heading(&sim), 0xc000);
    let before = xy(&sim);
    assert!(before[0] < start[0]);
    drive(&mut sim, 52, 0, -1.);
    assert_eq!(heading(&sim), 0xc000);
    assert!(xy(&sim)[0] > before[0]);
    assert_eq!(sim.entities().get(tank).unwrap().barrel_facing.as_ref().unwrap().destination(), 0);
    drive(&mut sim, 53, 0x4000, 0.);
    assert_eq!(heading(&sim), 0xc000);
    // Facing west, looking north: W+A must turn left despite the reticle
    // being to the right. Releasing A immediately restores mouse steering.
    sim.set_fps_direct_move(Some((-0.707, -0.707, 0)));
    sim.step_fps_direct_control(Some(&rules), Some(&registry));
    let manual = heading(&sim);
    assert!(manual < 0xc000);
    drive(&mut sim, 54, 0, 1.);
    assert!(heading(&sim) > manual);
}

#[test]
fn fps_fixed_gun_turns_for_fire_and_drives_on_the_new_heading() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let tank = sim.spawn_object("MTNK", "Americans", 12, 12, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(tank));
    let unit=sim.substrate.entities.get_mut(tank).unwrap();
    unit.body_facing.snap(0,0);
    unit.barrel_facing=None;
    let xy=|s:&Simulation|crate::sim::movement::ground_pose::position_world_xy(&s.entities().get(tank).unwrap().position);
    let heading=|s:&Simulation|s.entities().get(tank).unwrap().body_facing.current(s.session.binary_frame());
    let origin=xy(&sim);
    sim.set_fps_direct_move(Some((0.,0.,0x4000)));
    sim.step_fps_direct_control(Some(&rules),Some(&registry));
    assert_eq!(heading(&sim),0);
    sim.set_fps_firing_held(true);
    sim.step_fps_direct_control(Some(&rules),Some(&registry));
    assert!((1..0x4000).contains(&heading(&sim)));
    for _ in 0..32 {sim.step_fps_direct_control(Some(&rules),Some(&registry));}
    assert_eq!(heading(&sim),0x4000);
    assert_eq!(xy(&sim),origin);
    // A moving trigger uses the same turn and forward axis, including reverse.
    sim.set_fps_direct_move(Some((0.,-1.,0)));
    sim.step_fps_direct_control(Some(&rules),Some(&registry));
    let h=heading(&sim);
    assert!(h>0 && h<0x4000);
    let [x,z]=Simulation::fps_hull_axis(h);
    let pos=xy(&sim);
    assert!(((pos[0]-origin[0]) as f32*z-(pos[1]-origin[1]) as f32*x).abs()<1.);
    sim.set_fps_firing_held(false);
    sim.set_fps_direct_move(Some((0.,0.,0x8000)));
    sim.step_fps_direct_control(Some(&rules),Some(&registry));
    assert_eq!(heading(&sim),h);
    // Network turn intent alone does not fire and takes the short arc through zero.
    sim.substrate.entities.get_mut(tank).unwrap().body_facing.snap(0xff00,0);
    sim.set_fps_direct_move(Some((0.,0.,0x0100)));
    sim.step_pilot_motion(Some(&rules),Some(&registry),&mut FrameEffects::default(),true);
    assert_eq!(heading(&sim),0x0100);
    assert!(sim.fps_bullets.is_empty());
    sim.set_fps_firing_held(true);
    sim.set_fps_direct_move(Some((-1.,0.,0)));
    sim.step_fps_direct_control(Some(&rules),Some(&registry));
    let step=u16::from(fps_body_rot_from(rules.object("MTNK")))*224;
    assert_eq!(heading(&sim),0x0100u16.wrapping_sub(step));
}

#[test]
fn fps_hover_movement_preserves_the_locomotor_height() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    let hover = sim.spawn_object("HOVR", "Americans", 10, 10, 0, &rules).unwrap();
    sim.set_fps_controlled_entity(Some(hover));
    sim.set_fps_direct_move(Some((1.0, 0.0, 0)));
    for height in [42, 51, 37] {
        let entity = sim.substrate.entities.get_mut(hover).unwrap();
        entity.position.put_z(height);
        let before = crate::sim::movement::ground_pose::position_world_xy(&entity.position);
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
        let pos = &sim.substrate.entities.get(hover).unwrap().position;
        assert_ne!(crate::sim::movement::ground_pose::position_world_xy(pos), before);
        assert_eq!(pos.exact_z_leptons(), Some(height));
    }
}

#[test]
fn fps_tank_stops_with_its_hull_on_land_and_hovercraft_crosses_the_shore() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    for ry in 14..=18 {
        set_fps_shore_cell(&mut sim, &rules, 16, ry, LandType::Beach);
        set_fps_shore_cell(&mut sim, &rules, 17, ry, LandType::Water);
    }
    let tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 15, 15, 0, &rules, &registry)
        .expect("spawn tank");
    let hover = sim
        .spawn_object_with_overlay_registry("HOVR", "Americans", 15, 17, 0, &rules, &registry)
        .expect("spawn hovercraft");
    for id in [tank, hover] {
        sim.set_fps_controlled_entity(Some(id));
        drive_east(&mut sim, 1.0);
        for _ in 0..32 {
            sim.step_fps_direct_control(Some(&rules), Some(&registry));
        }
    }
    let xy = |id| {
        crate::sim::movement::ground_pose::position_world_xy(
            &sim.substrate.entities.get(id).unwrap().position,
        )
    };
    let shore_x = 16 * LEPTONS_PER_CELL_I32;
    assert!(
        (shore_x - 128..=shore_x - 64).contains(&xy(tank)[0]),
        "the tank hull must stop before the first impassable beach cell"
    );
    assert!(xy(hover)[0] >= 17 * LEPTONS_PER_CELL_I32);
}

#[test]
fn fps_tank_cannot_skip_a_water_cell_between_dry_endpoints() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    set_fps_shore_cell(&mut sim, &rules, 16, 15, LandType::Water);
    let tank = sim
        .spawn_object_with_overlay_registry("FAST", "Americans", 15, 15, 0, &rules, &registry)
        .expect("spawn tank");
    let start = [
        16 * LEPTONS_PER_CELL_I32 - 88,
        15 * LEPTONS_PER_CELL_I32 + 128,
    ];
    sim.substrate
        .entities
        .get_mut(tank)
        .unwrap()
        .position
        .put_world_xy(start);
    // Sprint's 1.35 multiplier at INI Speed=100 can cover a whole water
    // cell in one step, while both the start and endpoint sit on land.
    sim.set_fps_controlled_entity(Some(tank));
    drive_east(&mut sim, 1.35);
    sim.step_fps_direct_control(Some(&rules), Some(&registry));
    let position = &sim.substrate.entities.get(tank).unwrap().position;
    assert_eq!(
        crate::sim::movement::ground_pose::position_world_xy(position),
        start,
    );
}

#[test]
fn fps_tank_only_crosses_water_on_a_reachable_bridge_deck() {
    let (mut sim, rules, registry) = fps_shore_fixture();
    // Test open water with a high anchor not reachable from ground level,
    // a collapsed ordinary bridge, and a standing ordinary bridge.
    for (ry, overlay, can_cross) in [(14, 24, false), (16, 100, false), (18, 74, true)] {
        set_fps_shore_cell(&mut sim, &rules, 16, ry, LandType::Water);
        sim.overlay_grid
            .as_mut()
            .unwrap()
            .place_overlay(16, ry, overlay, 0);
        let tank = sim
            .spawn_object_with_overlay_registry("MTNK", "Americans", 15, ry, 0, &rules, &registry)
            .expect("spawn tank");
        sim.set_fps_controlled_entity(Some(tank));
        drive_east(&mut sim, 1.0);
        for _ in 0..32 {
            sim.step_fps_direct_control(Some(&rules), Some(&registry));
        }
        let position = &sim.substrate.entities.get(tank).unwrap().position;
        assert_eq!(position.rx() > 15, can_cross, "bridge overlay {overlay}");
    }
}

#[test]
fn airborne_fps_flight_and_destruction_leaves_zero_stale_occupancy() {
    let (mut sim, rules, registry) =
        crate::sim::world::entry_test_fixture::fixture_with_rules("");
    let owner = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        owner, 0, None, true, 0, 10,
    ));
    sim.session.set_current_house_for_test(Some(owner));
    sim.session.set_game_mode(
        crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(true),
    );
    sim.session.game_options_mut_for_test().short_game = false;

    let orca = sim
        .spawn_object_with_overlay_registry("HORNET", "Americans", 15, 15, 0, &rules, &registry)
        .expect("spawn HORNET");
    sim.set_fps_controlled_entity(Some(orca));
    sim.set_fps_direct_move(Some((1.0, 0.0, 0)));

    for _ in 0..24 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }

    assert!(
        !has_occupancy_id(&sim, orca),
        "airborne aircraft must never leave ground occupancy entries behind while flying"
    );
    assert!(sim
        .substrate
        .occupancy
        .validate_memberships(&sim.substrate.entities)
        .is_ok());

    sim.uninit_with_rules(orca, &rules);
    sim.finalize_and_remove_common(orca, UninitContext::new(&rules), 1);

    assert!(sim.substrate.entities.get(orca).is_none());
    assert!(
        !has_occupancy_id(&sim, orca),
        "retired airborne aircraft must have zero occupancy blockers"
    );
    assert!(sim
        .substrate
        .occupancy
        .validate_memberships(&sim.substrate.entities)
        .is_ok());
}

#[test]
fn retiring_entity_with_desynced_occupancy_clears_blocker() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=200\nSpeed=6\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
    );
    let owner = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        owner, 0, None, true, 0, 10,
    ));
    sim.session.set_current_house_for_test(Some(owner));
    sim.session.set_game_mode(
        crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(true),
    );
    sim.session.game_options_mut_for_test().short_game = false;

    let tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 16, 16, 0, &rules, &registry)
        .expect("spawn MTNK");
    // Simulate a layer/cell_marked desync where an extra Bridge occupancy entry existed
    // while `cell_marked` was cleared before retirement.
    sim.substrate.occupancy.add(
        16,
        16,
        tank,
        MovementLayer::Bridge,
        None,
        crate::sim::occupancy::CellListInsertion::from_category(EntityCategory::Unit),
    );
    if let Some(ent) = sim.substrate.entities.get_mut(tank) {
        let _ = ent.lifecycle.admit_mark_up();
    }

    sim.uninit_with_rules(tank, &rules);
    sim.finalize_and_remove_common(tank, UninitContext::new(&rules), 1);

    assert!(sim.substrate.entities.get(tank).is_none());
    assert!(!has_occupancy_id(&sim, tank));
    assert!(sim
        .substrate
        .occupancy
        .validate_memberships(&sim.substrate.entities)
        .is_ok());
}

#[test]
fn fps_aircraft_vertical_bomb_does_not_overwrite_body_facing() {
    let (mut sim, rules, registry) =
        crate::sim::world::entry_test_fixture::fixture_with_rules("");
    let owner = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        owner, 0, None, true, 0, 10,
    ));
    sim.session.set_current_house_for_test(Some(owner));
    sim.session.set_game_mode(
        crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(true),
    );
    sim.session.game_options_mut_for_test().short_game = false;

    let zep = sim
        .spawn_object_with_overlay_registry("HORNET", "Americans", 15, 15, 0, &rules, &registry)
        .expect("spawn HORNET");
    let frame = sim.session.binary_frame();
    if let Some(ent) = sim.substrate.entities.get_mut(zep) {
        ent.body_facing.set_rot(127);
        ent.body_facing.set(0x8000, frame);
    }
    let before = sim
        .substrate
        .entities
        .get(zep)
        .unwrap()
        .body_facing
        .current(frame);

    let _ = sim.spawn_fps_bullet(
        zep,
        [15.5, 4.0, 15.5],
        [0.0, -1.0, 0.0],
        &rules,
        [1.0, 0.7, 0.2],
        false,
    );

    let after = sim
        .substrate
        .entities
        .get(zep)
        .unwrap()
        .body_facing
        .current(frame);
    assert_eq!(before, after, "vertical bomb drop must not snap aircraft facing");
}

#[test]
fn ground_yuri_cannot_mind_control_jumpjet_or_airborne_aircraft_only_landed() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[InfantryTypes]\n0=YURI\n1=JUMPJET\n[YURI]\nStrength=100\nSpeed=4\nLocomotor={4A582744-9839-11D1-B709-00A024DDAFD1}\nPrimary=MindControl\n[MindControl]\nDamage=1\nRange=5\nWarhead=ControlWH\nProjectile=Invisible\n[ControlWH]\nMindControl=yes\nVerses=100%,100%,100%,100%,100%\n[JUMPJET]\nStrength=125\nSpeed=6\nJumpjet=yes\nLocomotor={92612C46-F71F-11d1-AC9F-006008055BB5}\n[HORNET]\nStrength=150\nSpeed=12\nLocomotor={4A582746-9839-11d1-B709-00A024DDAFD1}\nImmuneToPsionics=no\n",
    );
    let yuri_house = sim.interner.intern("YuriCountry");
    let enemy_house = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        yuri_house, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        enemy_house, 1, None, true, 0, 10,
    ));

    let yuri = sim
        .spawn_object_with_overlay_registry("YURI", "YuriCountry", 10, 10, 0, &rules, &registry)
        .expect("spawn YURI");
    let rock = sim
        .spawn_object_with_overlay_registry("JUMPJET", "Americans", 12, 10, 0, &rules, &registry)
        .expect("spawn JUMPJET");
    let air = sim
        .spawn_object_with_overlay_registry("HORNET", "Americans", 13, 10, 0, &rules, &registry)
        .expect("spawn HORNET");

    assert!(
        !sim.can_capture(yuri, rock, &rules),
        "ground Yuri must never mind-control Jumpjet flying infantry"
    );
    if let Some(ent) = sim.substrate.entities.get_mut(air) {
        ent.position.put_z(400);
        if let Some(l) = ent.locomotor.as_mut() {
            l.set_layer_for_test(MovementLayer::Air);
        }
    }
    assert!(
        !sim.can_capture(yuri, air, &rules),
        "ground Yuri must not mind-control airborne aircraft"
    );
    if let Some(ent) = sim.substrate.entities.get_mut(air) {
        ent.position.put_z(0);
        if let Some(l) = ent.locomotor.as_mut() {
            l.set_layer_for_test(MovementLayer::Ground);
        }
    }
    assert!(
        sim.can_capture(yuri, air, &rules),
        "ground Yuri may mind-control aircraft only once landed on the ground"
    );
}

#[test]
fn fps_tank_destroys_tree_and_emits_splash_damage_popup_event() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[TerrainTypes]\n0=TREE01\n[TREE01]\nStrength=100\nArmor=wood\n[VehicleTypes]\n0=MTNK\n1=HTNK\n[MTNK]\nStrength=200\nSpeed=6\nSpeedType=Track\nMovementZone=Normal\nPrimary=Cannon105\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[HTNK]\nStrength=400\nSpeed=5\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[Cannon105]\nDamage=120\nROF=65\nRange=6\nWarhead=APSplash\nProjectile=CannonProj\n[APSplash]\nCellSpread=1.5\nPercentAtMax=0.5\nWood=yes\nVerses=100%,100%,100%,100%,100%\n[CannonProj]\nImage=120MM\n",
    );
    let us = sim.interner.intern("Americans");
    let ru = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        us, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        ru, 1, None, true, 0, 10,
    ));
    sim.session.set_current_house_for_test(Some(us));
    sim.session.set_game_mode(
        crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(true),
    );
    sim.session.game_options_mut_for_test().short_game = false;

    let shooter = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 10, 10, 0, &rules, &registry)
        .expect("spawn shooter");
    let enemy = sim
        .spawn_object_with_overlay_registry("HTNK", "Russians", 16, 10, 0, &rules, &registry)
        .expect("spawn enemy");
    let tree_type = sim.interner.intern("TREE01");
    let tree_id = 900_001_u64;
    let mut tree = crate::sim::terrain_object::TerrainObjectState::for_test(tree_id, tree_type, 14, 10);
    tree.set_health_for_test(100);
    tree.set_max_health_for_test(100);
    tree.set_occupation_bits_for_test(4);
    sim.terrain_objects.insert_constructed(tree, false);
    sim.terrain_objects.add_to_cell(tree_id, (14, 10));
    assert!(sim.terrain_objects.id_at((14, 10)).is_some());

    // Shoot directly into the tree trunk; tank cannon must fell the tree.
    let rep = sim.spawn_fps_bullet(
        shooter,
        [10.5, 0.4, 10.5],
        [1.0, 0.0, 0.0],
        &rules,
        [1.0, 0.8, 0.3],
        false,
    );
    assert!(rep.is_some());
    for _ in 0..8 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    let tree_gone = sim
        .terrain_objects
        .id_at((14, 10))
        .and_then(|id| sim.terrain_objects.get(id))
        .is_none_or(|o| !o.is_live() || o.health() < 100);
    assert!(tree_gone, "tank cannon fire must damage/destroy struck trees");

    // Shoot near enemy tank on the ground so splash triggers an FpsImpactEvent with damage_dealt > 0.
    sim.fps_fire_cooldown_ticks = 0;
    let _ = sim.spawn_fps_bullet(
        shooter,
        [15.4, 0.8, 10.5],
        [0.0, -1.0, 0.0],
        &rules,
        [1.0, 0.8, 0.3],
        false,
    );
    for _ in 0..4 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    assert!(
        sim.fps_impact_events
            .iter()
            .any(|ev| ev.target_id == Some(enemy) && ev.hit_enemy && ev.damage_dealt > 0),
        "splash area damage must record damage popup event on nearby enemy"
    );
}

#[test]
fn fps_tank_rof_is_tactical_and_possessed_foreign_unit_emits_enemy_damage_and_kill() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=HTNK\n1=APOC\n[HTNK]\nStrength=40\nCost=100\nTrainable=yes\nSpeed=5\nSpeedType=Track\nMovementZone=Normal\nPrimary=Cannon120\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[APOC]\nStrength=40\nCost=400\nTrainable=yes\nSpeed=4\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[Cannon120]\nDamage=120\nROF=60\nRange=6\nWarhead=AP\nProjectile=CannonProj\n[AP]\nCellSpread=0.3\nPercentAtMax=0.5\nVerses=100%,100%,100%,100%,100%\n[CannonProj]\nImage=120MM\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));
    sim.session.set_current_house_for_test(Some(americans));

    let foreign_tank = sim
        .spawn_object_with_overlay_registry("HTNK", "Russians", 10, 10, 0, &rules, &registry)
        .expect("spawn foreign_tank");
    let enemy_target = sim
        .spawn_object_with_overlay_registry("APOC", "Russians", 13, 10, 0, &rules, &registry)
        .expect("spawn enemy_target");

    sim.set_fps_controlled_entity(Some(foreign_tank));
    sim.set_fps_direct_move(Some((0.0, 0.0, 0)));
    sim.fps_impact_events.clear();
    let fired = sim.spawn_fps_bullet(
        foreign_tank,
        [10.5, 0.65, 10.5],
        [1.0, 0.0, 0.0],
        &rules,
        [1.0, 0.7, 0.2],
        false,
    );
    assert!(fired.is_some());
    assert!(
        sim.fps_fire_cooldown_ticks >= 12,
        "tank cannon ROF should feel tactical (~20 ticks for ROF=60), got {}",
        sim.fps_fire_cooldown_ticks
    );

    for _ in 0..8 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    assert!(
        sim.fps_impact_events.iter().any(|ev| {
            ev.target_id == Some(enemy_target) && ev.hit_enemy && ev.killed && ev.damage_dealt >= 40
        }),
        "possessed foreign-house unit shooting enemy must still deal damage, kill, and emit score/damage event"
    );
    let shooter_after = sim.substrate.entities.get(foreign_tank).unwrap();
    assert!(
        shooter_after.veterancy.raw().bits() > 0 && shooter_after.veterancy.rank() >= 100,
        "possessed foreign-house unit killing logical enemy must gain XP and promote, got raw={:?} rank={}",
        shooter_after.veterancy.raw(),
        shooter_after.veterancy.rank()
    );
}

#[test]
fn mind_controlled_unit_kills_logical_enemy_and_gains_xp() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=100\nCost=100\nTrainable=yes\nSpeed=6\nSpeedType=Track\nMovementZone=Normal\nPrimary=Cannon105\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[InfantryTypes]\n0=YURI\n[YURI]\nStrength=100\nCost=1200\nTrainable=yes\nSpeed=4\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[Cannon105]\nDamage=120\nROF=60\nRange=6\nWarhead=AP\nProjectile=CannonProj\n[AP]\nCellSpread=0.3\nPercentAtMax=0.5\nVerses=100%,100%,100%,100%,100%\n[CannonProj]\nImage=120MM\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    let yuri = sim.interner.intern("Yuri");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        yuri, 2, None, false, 0, 30,
    ));

    let yuri_ctrl = sim
        .spawn_object_with_overlay_registry("YURI", "Yuri", 8, 10, 0, &rules, &registry)
        .expect("spawn yuri");
    let controlled_tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Russians", 10, 10, 0, &rules, &registry)
        .expect("spawn controlled tank");
    // Mind-control link active even before/independent of house ownership vs original Russians ally.
    if let Some(ent) = sim.substrate.entities.get_mut(controlled_tank) {
        ent.seldom.mind_control =
            crate::sim::capture_manager::MindControlLink::controlled_by_for_test(yuri_ctrl);
    }
    let russian_victim = sim
        .spawn_object_with_overlay_registry("MTNK", "Russians", 13, 10, 0, &rules, &registry)
        .expect("spawn victim");
    let wh_id = sim.interner.intern("AP");
    let event = crate::sim::combat::EntityDamageEvent::area(
        russian_victim,
        400,
        0,
        controlled_tank,
        Some(russians),
        wh_id,
    );
    let mut effects = FrameEffects::default();
    let mut run = crate::sim::combat::world_receiver::ReceiverRun::default()
        .with_effects(&mut effects);
    let mut pings = Vec::new();
    let _ = crate::sim::combat::world_receiver::commit_receiver(
        &mut sim,
        &mut run,
        crate::sim::combat::combat_aoe::AreaDamageReceiver::Entity(event),
        &rules,
        Some(&registry),
        &mut pings,
    );
    let _ = run.finish();
    let tank_after = sim.substrate.entities.get(controlled_tank).unwrap();
    assert!(
        tank_after.veterancy.raw().bits() > 0,
        "mind-controlled unit killing its former house must gain XP, got raw={:?}",
        tank_after.veterancy.raw()
    );
}

#[test]
fn fps_airborne_unit_is_high_flying_targeted_and_damaged_by_enemy_aa() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[BuildingTypes]\n0=NASAM\n[NASAM]\nStrength=600\nCost=1000\nArmor=steel\nPrimary=RedEye2\nPowered=no\nPower=0\nSight=9\nGuardRange=10\n[RedEye2]\nDamage=60\nROF=15\nRange=10\nWarhead=SAMWH\nProjectile=AAHeatSeeker2\n[AAHeatSeeker2]\nAA=yes\nAG=no\nROT=20\nSpeed=60\nImage=DRAGON\n[SAMWH]\nVerses=100%,100%,100%,100%,100%\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));
    sim.session.set_current_house_for_test(Some(americans));
    sim.session.set_game_mode(
        crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(true),
    );
    sim.session.game_options_mut_for_test().short_game = false;

    let aa = sim
        .spawn_object_with_overlay_registry("NASAM", "Russians", 16, 15, 0, &rules, &registry)
        .expect("spawn NASAM");
    let hornet = sim
        .spawn_object_with_overlay_registry("HORNET", "Americans", 12, 15, 0, &rules, &registry)
        .expect("spawn HORNET");
    let start_hp = sim.substrate.entities.get(hornet).unwrap().health.current();
    sim.set_fps_controlled_entity(Some(hornet));
    sim.set_fps_direct_move(Some((0.0, 0.0, 0)));

    let mut took_aa_damage = false;
    let mut aa_targeted = false;
    for _ in 0..90 {
        let _ = sim.advance_tick(&[], Some(&rules), None, Some(&registry), 16);
        let ent = sim.substrate.entities.get(hornet);
        if let Some(e) = ent {
            if sim.session.binary_frame() >= 15 {
                assert!(
                    e.lifecycle.cell_marked(),
                    "FPS airborne unit must remain cell_marked so is_high_flying & AA work"
                );
                assert!(
                    crate::sim::movement::air_movement::is_high_flying(
                        e,
                        sim.resolved_terrain.as_ref(),
                        Some((&rules, &sim.interner)),
                    ),
                    "FPS airborne unit must report is_high_flying == true"
                );
                assert!(
                    e.air_spatial_bucket().is_some(),
                    "FPS airborne unit must remain registered in aircraft_tracker"
                );
            }
            if e.health.current() < start_hp {
                took_aa_damage = true;
                break;
            }
        } else {
            took_aa_damage = true;
            break;
        }
        if sim
            .substrate
            .entities
            .get(aa)
            .and_then(|e| e.attack_target.target())
            == Some(crate::sim::combat::TargetKind::Entity(hornet))
        {
            aa_targeted = true;
        }
    }
    assert!(
        aa_targeted || took_aa_damage,
        "enemy AA turret must automatically acquire and damage FPS-piloted airborne unit"
    );
    assert!(
        took_aa_damage,
        "enemy AA missiles must deal real damage to FPS-piloted airborne unit"
    );
}

#[test]
fn fps_landed_air_vehicle_cannot_move_horizontally_until_takeoff() {
    let (mut sim, rules, registry) =
        crate::sim::world::entry_test_fixture::fixture_with_rules("");
    let americans = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    let hornet = sim
        .spawn_object_with_overlay_registry("HORNET", "Americans", 14, 14, 0, &rules, &registry)
        .expect("spawn HORNET");
    sim.set_fps_controlled_entity(Some(hornet));
    sim.set_fps_air_landed(true);
    sim.set_fps_direct_move(Some((1.0, 0.5, 0)));
    let before = crate::sim::movement::ground_pose::position_world_xy(
        &sim.substrate.entities.get(hornet).unwrap().position,
    );
    for _ in 0..10 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }
    let landed_after = crate::sim::movement::ground_pose::position_world_xy(
        &sim.substrate.entities.get(hornet).unwrap().position,
    );
    assert_eq!(
        landed_after, before,
        "landed flying vehicle must not move horizontally while landed"
    );

    sim.set_fps_air_landed(false);
    for _ in 0..10 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }
    let flying_after = crate::sim::movement::ground_pose::position_world_xy(
        &sim.substrate.entities.get(hornet).unwrap().position,
    );
    assert!(
        flying_after[0] > before[0] + 50,
        "airborne flying vehicle must move horizontally after takeoff"
    );
}

#[test]
fn fps_tank_crushes_enemy_infantry_and_blocks_clipping_into_noncrushable_tank() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=300\nCost=900\nSpeed=6\nSpeedType=Track\nMovementZone=Normal\nCrusher=yes\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[InfantryTypes]\n0=E1\n[E1]\nStrength=125\nCost=200\nSpeed=4\nCrushable=yes\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));

    let tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 10, 10, 0, &rules, &registry)
        .expect("spawn MTNK");
    let enemy_inf = sim
        .spawn_object_with_overlay_registry("E1", "Russians", 11, 10, 0, &rules, &registry)
        .expect("spawn E1");
    let enemy_tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Russians", 13, 10, 0, &rules, &registry)
        .expect("spawn blocking MTNK");

    sim.set_fps_controlled_entity(Some(tank));
    drive_east(&mut sim, 1.0);
    for _ in 0..45 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }
    let inf_alive = sim
        .substrate
        .entities
        .get(enemy_inf)
        .is_some_and(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo());
    assert!(
        !inf_alive,
        "FPS crusher tank driving over crushable enemy infantry must crush and kill it"
    );
    let my_xy = crate::sim::movement::ground_pose::position_world_xy(
        &sim.substrate.entities.get(tank).unwrap().position,
    );
    let blocker_xy = crate::sim::movement::ground_pose::position_world_xy(
        &sim.substrate.entities.get(enemy_tank).unwrap().position,
    );
    let dist = ((my_xy[0] - blocker_xy[0]) as f32).hypot((my_xy[1] - blocker_xy[1]) as f32);
    assert!(
        dist >= 150.0,
        "FPS tank must not clip through non-crushable enemy tank (dist={dist:.1})"
    );
}

#[test]
fn fps_headshot_uses_first_contact_and_only_marks_lethal_direct_hits() {
    let (mut world, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=300\nSpeed=6\nPrimary=Cannon\n\
         [Cannon]\nDamage=40\nROF=15\nRange=10\nProjectile=Shell\nWarhead=SA\n\
         [Projectiles]\n0=Shell\n[Shell]\nImage=120MM\n",
    );
    for (index, name) in ["Americans", "Russians"].into_iter().enumerate() {
        let house = world.interner.intern(name);
        world.houses.register(crate::sim::house_state::HouseState::new(
            house, index as i32, None, index == 0, 0, 10,
        ));
    }
    let shooter = world.spawn_object("MTNK", "Americans", 10, 10, 0, &rules).unwrap();
    let victim = world.spawn_object("ENGINEER", "Russians", 12, 10, 0, &rules).unwrap();
    world.substrate.entities.get_mut(victim).unwrap().position.put_world_xy([12 * 256 + 128, 10 * 256 + 128]);
    world.update_fps_entity_local_bounds(&[(victim, [-0.3, 0., -0.3], [0.3, 1.4, 0.3])]);
    world.set_fps_controlled_entity(Some(shooter));
    let fire = |mut sim: Simulation, height: f32, offset: f32, beam: bool| {
        assert!(sim.spawn_fps_bullet(shooter, [10.5, height, 10.5 + offset],
            [1., 0., 0.], &rules, [1.; 3], beam).is_some());
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        let hit = sim.fps_impact_events().iter().find(|e| e.target_id == Some(victim)).unwrap();
        (hit.damage_dealt, hit.headshot_kill)
    };
    assert_eq!(fire(world.clone(), 1.2, 0., false), (40, false));
    world.set_fps_headshots(true, 150);
    assert_eq!(fire(world.clone(), 1.2, 0., false), (60, false));
    world.set_fps_headshots(true, 200);
    assert_eq!(fire(world.clone(), 0.65, 0., false), (40, false));
    assert_eq!(fire(world.clone(), 1.2, 0.28, false), (40, false));
    assert_eq!(fire(world.clone(), 1.2, 0., true), (40, false));
    assert!(fire(world.clone(), 1.2, 0., false).1);
    world.session.set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Lan);
    assert_eq!(fire(world, 1.2, 0., false), (40, false));
}

#[test]
fn fps_headshot_prone_volume_follows_the_front_of_the_pose() {
    let bounds = ([-0.5, 0., -0.2], [0.5, 0.35, 0.2]);
    let shot = |x, facing| infantry_head_contact(
        [x, 0.21, -1.], [0., 0., 2.], 0.4, bounds, Some([facing, 0.]),
    );
    assert!(shot(0.33, 1.));
    assert!(!shot(0.33, -1.));
    assert!(!shot(0., 1.));
    // The first step can stop just inside the outside face of the target.
    let bounds = ([2.96, 0., -0.3], [3.56, 1.4, 0.3]);
    assert!(infantry_head_contact([0., 1.2, 0.], [3., 0., 0.], 2.96 / 3., bounds, None));
}

#[test]
fn fps_bullet_uses_synced_model_local_bounds() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=300\nCost=900\nSpeed=6\nPrimary=Cannon105\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[BuildingTypes]\n0=TOWER\n[TOWER]\nStrength=200\nCost=500\n[Cannon105]\nDamage=100\nROF=10\nRange=12\nWarhead=AP\nProjectile=CannonProj\n[AP]\nVerses=100%,100%,100%,100%,100%\n[CannonProj]\nImage=120MM\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));

    let shooter = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 10, 10, 0, &rules, &registry)
        .expect("spawn shooter");
    let tower = sim
        .spawn_object_with_overlay_registry("TOWER", "Russians", 13, 10, 0, &rules, &registry)
        .expect("spawn tower");
    // Bind a tall slender 3D model AABB reaching y=+4.8 (far above default generic building box).
    sim.update_fps_entity_local_bounds(&[(tower, [-0.35, 0.0, -0.35], [0.35, 4.8, 0.35])]);
    let before_hp = sim.substrate.entities.get(tower).unwrap().health.current();
    let fired = sim.spawn_fps_bullet(
        shooter,
        [10.5, 4.4, 10.5],
        [1.0, 0.0, 0.0],
        &rules,
        [1.0, 0.8, 0.2],
        false,
    );
    assert!(fired.is_some());
    for _ in 0..8 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    let after_hp = sim
        .substrate
        .entities
        .get(tower)
        .map_or(0, |e| e.health.current());
    assert!(
        after_hp < before_hp,
        "FPS bullet aimed at upper model geometry (y=4.4) must hit synced tight model bounds"
    );
}

#[test]
fn sniper_passes_sov09u_light_but_not_solid_cover() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else { return };
    let rules = &retail.rules;
    // SOV09U offset by (-73, -21). The lamp stands in front of the GIs.
    for (cover, blocked) in [("INGALITE", false), ("GAPOWR", true)] {
        let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
        sim.intern_rule_type_ids(rules);
        sim.resolve_type_handles(rules);
        let sniper = sim.spawn_object("SNIPE", "Americans", 10, 10, 64, rules).unwrap();
        let obstacle = sim.spawn_object(cover, "Russians", 12, 13, 0, rules).unwrap();
        let gi = sim.spawn_object("E1", "Russians", 14, 17, 0, rules).unwrap();
        let xy = crate::sim::movement::ground_pose::position_world_xy(
            &sim.entities().get(gi).unwrap().position,
        );
        let point = [xy[0] as f32 / 256.0, 0.45, xy[1] as f32 / 256.0];
        sim.set_fps_controlled_entity(Some(sniper));
        sim.set_fps_combat_scales(150, 800);
        sim.set_fps_aim_world_hint(Some(point));
        sim.spawn_fps_bullet_with_target(
            sniper, Some(gi), [10.5, 0.56, 10.5], [point[0] - 10.5, -0.11, point[2] - 10.5],
            rules, [1.; 3], false,
        ).unwrap();
        sim.step_fps_bullets(rules, Some(rules.overlay_registry()), &mut FrameEffects::default());
        let hit = sim.fps_impact_events().last().unwrap();
        assert_eq!(hit.target_id, Some(if blocked { obstacle } else { gi }), "{cover}");
        if !blocked { assert!(hit.damage_dealt > 0); }
    }
}

#[test]
fn ifv_hits_the_wall_face_at_each_height_despite_endpoint_rounding() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else { return };
    let rules = &retail.rules;
    for y in [0.25, 1.4, 2.8] {
        let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
        sim.intern_rule_type_ids(rules);
        sim.resolve_type_handles(rules);
        let fv = sim.spawn_object("FV", "Americans", 10, 10, 0, rules).unwrap();
        let lab = sim.spawn_object("GATECH", "Russians", 15, 10, 0, rules).unwrap();
        let (w, h) = rules.object("GATECH").unwrap().foundation.dimensions();
        let z = 10.0 + f32::from(h) * 0.5;
        let face = 15.0 + f32::from(w) * 0.5 - 1.5;
        sim.update_fps_entity_local_bounds(&[(lab, [-1.5, 0., -1.], [1.5, 3.8, 1.])]);
        sim.set_fps_controlled_entity(Some(fv));
        sim.set_fps_combat_scales(150, 800);
        sim.set_fps_aim_world_hint(Some([face - 0.00001, y, z]));
        sim.spawn_fps_bullet_with_target(
            fv, Some(lab), [10.5, 0.8, z], [face - 10.5, y - 0.8, 0.], rules, [1.; 3], false,
        ).unwrap();
        for _ in 0..40 {
            sim.step_fps_bullets(rules, Some(rules.overlay_registry()), &mut FrameEffects::default());
            if sim.fps_bullets().is_empty() { break; }
        }
        assert!(sim.fps_impact_events().iter().any(|hit|
            hit.target_id == Some(lab) && hit.damage_dealt > 0 && !hit.secondary_hit
        ), "missile failed at height {y}");
    }
}

#[test]
fn fps_walls_only_intercept_the_visible_panel_or_post() {
    let cast = |z, y, mask| super::fps_wall_panel_t("GAWALL", mask, [-1., y, z], [2., 0., 0.]);
    assert!(cast(0., 0.5, 5).is_some());
    assert!(cast(0., 0.7, 5).is_none());
    assert!(cast(0., 0.7, 3).is_some());
    assert!(cast(0.47, 0.5, 3).is_none());
    assert!(cast(-0.47, 0.5, 3).is_some());
    assert!(cast(-0.47, 0.7, 3).is_none());
}

#[test]
fn manual_ifv_rounds_do_not_retarget_the_picked_unit() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else { return };
    let rules = &retail.rules;
    let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
    sim.intern_rule_type_ids(rules);
    sim.resolve_type_handles(rules);
    let id = sim.spawn_object("FV", "Americans", 10, 16, 64, rules).unwrap();
    let other = sim.spawn_object("HTNK", "Russians", 15, 19, 0, rules).unwrap();
    let point = [15.5, 0.5, 16.5];
    sim.set_fps_controlled_entity(Some(id));
    sim.set_fps_aim_world_hint(Some(point));
    sim.spawn_fps_bullet_with_target(
        id, Some(other), [10.5, 0.5, 16.5], [1., 0., 0.], rules, [1.; 3], false,
    ).unwrap();
    assert_eq!(sim.fps_bullets.len(), 2);
    for round in &sim.fps_bullets {
        assert_eq!(round.target_id, None);
        assert_eq!(round.target_pos, Some(point));
    }
}

#[test]
fn wall_interception_follows_the_selected_projectile_and_crossing_height() {
    let Some(retail) = crate::rules::retail_ini_fixture::retail_battle_rules() else {
        return;
    };
    let rules = &retail.rules;
    let registry = rules.overlay_registry();
    let wall_id = registry.id_for_name("GAWALL").expect("retail wall");
    for (kind, height, blocked) in [
        ("YURI", 0.4, false),
        ("YURIPR", 0.4, false),
        ("MIND", 0.4, false),
        ("E1", 0.4, true),
        ("E1", 1.7, false),
    ] {
        let mut sim = crate::sim::arena_fixture::rival_arena(rules, 31);
        sim.intern_rule_type_ids(rules);
        sim.resolve_type_handles(rules);
        let source = sim.spawn_object(kind, "Americans", 10, 10, 64, rules).unwrap();
        let tank = sim.spawn_object("HTNK", "Russians", 13, 10, 0, rules).unwrap();
        let mut grid = OverlayGrid::new(32, 32);
        grid.place_overlay(11, 10, wall_id, 0);
        sim.overlay_grid = Some(grid);
        sim.set_fps_controlled_entity(Some(source));
        sim.spawn_fps_bullet_with_target(
            source, Some(tank), [10.5, height, 10.5], [1.0, (0.4 - height) / 3.0, 0.0],
            rules, [1.0; 3], false,
        ).expect("shot admitted");
        for _ in 0..4 {
            sim.step_fps_bullets(rules, Some(registry), &mut FrameEffects::default());
        }
        let impact = sim.fps_impact_events().last().expect("impact");
        assert_eq!(impact.target_id, (!blocked).then_some(tank), "{kind} at {height}");
        if kind != "E1" {
            let target = sim.entities().get(tank).unwrap();
            assert_eq!(target.seldom.mind_control.controller(), Some(source));
        }
    }
}

#[test]
fn fps_battle_fortress_crushes_concrete_walls_and_enemy_tanks_while_normal_tank_stops_at_wall() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[OverlayTypes]\n0=GAWALL\n1=GASAND\n[GAWALL]\nWall=yes\nCrushable=no\nStrength=100\nArmor=concrete\n[GASAND]\nWall=yes\nCrushable=yes\nStrength=100\nArmor=wood\n[VehicleTypes]\n0=BFRT\n1=MTNK\n[BFRT]\nStrength=600\nCost=2000\nSpeed=5\nSpeedType=Track\nMovementZone=CrusherAll\nCrusher=yes\nOmniCrusher=yes\nOmniCrushResistant=yes\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[MTNK]\nStrength=300\nCost=900\nSpeed=6\nSpeedType=Track\nMovementZone=Crusher\nCrusher=yes\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));

    // Place concrete walls (GAWALL, id=0) at (11, 10) and (11, 14) and recalculate terrain/path grid like live maps.
    if let Some(grid) = sim.overlay_grid.as_mut() {
        grid.place_overlay(11, 10, 0, 0);
        grid.place_overlay(11, 14, 0, 0);
    }
    for (wx, wy) in [(11, 10), (11, 14)] {
        sim.recalculate_track_cell((wx, wy), &rules, Some(&registry));
    }

    // 1. Battle Fortress (`BFRT`) crushes concrete GAWALL at (11, 10) AND enemy MTNK at (12, 10).
    let bfrt = sim
        .spawn_object_with_overlay_registry("BFRT", "Americans", 10, 10, 0, &rules, &registry)
        .expect("spawn BFRT");
    let enemy_tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Russians", 12, 10, 0, &rules, &registry)
        .expect("spawn enemy MTNK");
    sim.set_fps_controlled_entity(Some(bfrt));
    drive_east(&mut sim, 1.0);
    for _ in 0..45 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }
    assert!(
        sim.overlay_grid.as_ref().unwrap().cell(11, 10).overlay_id.is_none(),
        "Battle Fortress (CrusherAll/OmniCrusher) must crush concrete wall GAWALL"
    );
    let enemy_alive = sim
        .substrate
        .entities
        .get(enemy_tank)
        .is_some_and(|e| e.lifecycle.object_alive() && !e.lifecycle.in_limbo());
    assert!(
        !enemy_alive,
        "Battle Fortress (OmniCrusher) must crush non-resistant enemy tank"
    );

    // 2. Ordinary tank (`MTNK`) must be blocked by concrete GAWALL at (11, 14).
    let mtnk = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 10, 14, 0, &rules, &registry)
        .expect("spawn MTNK");
    sim.set_fps_controlled_entity(Some(mtnk));
    drive_east(&mut sim, 1.0);
    for _ in 0..25 {
        sim.step_fps_direct_control(Some(&rules), Some(&registry));
    }
    assert!(
        sim.overlay_grid.as_ref().unwrap().cell(11, 14).overlay_id.is_some(),
        "ordinary tank (Crusher, not CrusherAll) must NOT crush concrete GAWALL"
    );
}

#[test]
fn fps_tree_destruction_follows_warhead_wood_flag() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[TerrainTypes]\n0=TREE01\n[TREE01]\nStrength=100\nArmor=wood\n\
         [InfantryTypes]\n0=GGI\n[GGI]\nStrength=125\nSpeed=4\nPrimary=M60\nSecondary=GGIMissile\nDeployer=yes\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n\
         [VehicleTypes]\n0=SREF\n1=MGTK\n[SREF]\nStrength=150\nSpeed=5\nPrimary=Comet\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
         [MGTK]\nStrength=200\nSpeed=6\nPrimary=MirageGun\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
         [M60]\nDamage=15\nROF=20\nRange=6\nWarhead=SA\nProjectile=InvisibleLow\n\
         [GGIMissile]\nDamage=60\nROF=30\nRange=8\nSpeed=30\nWarhead=AP\nProjectile=CannonProj\n\
         [Comet]\nDamage=100\nROF=60\nRange=8\nWarhead=CometWH\nProjectile=InvisibleLow\nIsLaser=yes\n\
         [MirageGun]\nDamage=100\nROF=60\nRange=7\nWarhead=MirageWH\nProjectile=InvisibleLow\n\
         [Warheads]\n2=AP\n3=CometWH\n4=MirageWH\n\
         [SA]\nWood=no\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
         [AP]\nWood=yes\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
         [CometWH]\nWood=no\nVerses=100%,100%,100%,100%,100%\n\
         [MirageWH]\nWood=no\nVerses=100%,100%,100%,100%,100%\n\
         [InvisibleLow]\nInviso=yes\n[CannonProj]\nImage=120MM\n",
    );
    let us = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        us, 0, None, true, 0, 10,
    ));

    let tree_type = sim.interner.intern("TREE01");
    let tree_id = 900_055_u64;
    let mut tree = crate::sim::terrain_object::TerrainObjectState::for_test(tree_id, tree_type, 13, 10);
    tree.set_health_for_test(100);
    tree.set_max_health_for_test(100);
    tree.set_occupation_bits_for_test(4);
    sim.terrain_objects.insert_constructed(tree, false);
    sim.terrain_objects.add_to_cell(tree_id, (13, 10));

    // Prism Tank (SREF, Wood=no) and Mirage Tank (MGTK, Wood=no) must NOT damage the tree.
    for (unit_type, sx) in [("SREF", 10_u16), ("MGTK", 9_u16)] {
        let shooter = sim
            .spawn_object_with_overlay_registry(unit_type, "Americans", sx, 10, 0, &rules, &registry)
            .expect("spawn tank");
        sim.fps_fire_cooldown_ticks = 0;
        assert!(sim
            .spawn_fps_bullet(shooter, [10.5, 0.4, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 1.0, 1.0], true)
            .is_some());
        for _ in 0..8 {
            sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
        }
        let hp = sim.terrain_objects.get(tree_id).map_or(0, |t| t.health());
        assert_eq!(hp, 100, "{unit_type} (Wood=no) must NOT damage trees");
    }

    // Undeployed Guardian GI (M60 -> SA, Wood=no) must NOT damage the tree;
    // deployed Guardian GI (Secondary missile -> AP, Wood=yes) MUST damage the tree.
    let ggi = sim
        .spawn_object_with_overlay_registry("GGI", "Americans", 10, 11, 0, &rules, &registry)
        .expect("spawn GGI");
    sim.fps_fire_cooldown_ticks = 0;
    assert!(sim
        .spawn_fps_bullet(ggi, [10.5, 0.4, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.3], false)
        .is_some());
    for _ in 0..8 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    assert_eq!(
        sim.terrain_objects.get(tree_id).map_or(0, |t| t.health()),
        100,
        "undeployed GGI firing Wood=no rifle must NOT damage trees"
    );

    sim.substrate
        .entities
        .get_mut(ggi)
        .unwrap()
        .mission_leaf
        .set_infantry_doing_verified(28)
        .unwrap();
    sim.fps_fire_cooldown_ticks = 0;
    // Give the guided round an actual trunk-height endpoint. With no aim
    // point the distant fallback makes its launch arc clear the trunk.
    sim.set_fps_aim_world_hint(Some([13.5, 0.4, 10.5]));
    assert!(sim
        .spawn_fps_bullet(ggi, [10.5, 0.4, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.6, 0.2], false)
        .is_some());
    assert_eq!(sim.fps_bullets.last().unwrap().warhead_name, "AP");
    // Retail MissileLauncher has Speed=30, about 0.3 cells per tick.
    for _ in 0..16 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    let hp_after_ggi = sim.terrain_objects.get(tree_id).map_or(0, |t| t.health());
    assert!(
        hp_after_ggi < 100,
        "deployed Guardian GI firing Wood=yes missile must damage trees (hp={hp_after_ggi})"
    );
}

#[test]
fn fps_gattling_tank_ramps_up_charge_and_stage_through_rate_down_ai_ticks() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=YTNK\n[YTNK]\nStrength=300\nCost=900\nSpeed=6\nTurret=yes\nROT=10\nIsGattling=yes\nTurretCount=1\nWeaponCount=6\nWeaponStages=3\nStage1=200\nStage2=400\nStage3=600\nRateUp=1\nRateDown=50\nWeapon1=Gatt0\nWeapon2=Gatt0\nWeapon3=Gatt1\nWeapon4=Gatt1\nWeapon5=Gatt2\nWeapon6=Gatt2\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[Gatt0]\nDamage=10\nROF=12\nRange=6\nWarhead=SA\nReport=GattLoop0\n[Gatt1]\nDamage=15\nROF=8\nRange=6\nWarhead=SA\nReport=GattLoop1\n[Gatt2]\nDamage=20\nROF=4\nRange=6\nWarhead=SA\nReport=GattLoop2\n[SA]\nVerses=100%,100%,100%,100%,100%\n",
    );
    let yuri = sim.interner.intern("YuriCountry");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        yuri, 2, None, true, 0, 10,
    ));
    let tank = sim
        .spawn_object_with_overlay_registry("YTNK", "YuriCountry", 10, 10, 0, &rules, &registry)
        .expect("spawn YTNK");
    sim.set_fps_controlled_entity(Some(tank));
    sim.set_fps_firing_held(true);

    // Native RA2 timing: RateUp=1 per tick, reaching Stage1=200 at tick ~201 and Stage2=400 at tick ~401.
    let rep = sim
        .spawn_fps_bullet(
            tank,
            [10.5, 0.5, 10.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.8, 0.3],
            false,
        )
        .expect("shot succeeds");
    assert!(
        rep.is_empty(),
        "gattling FPS shot must not fire per-bullet report (native uses GattlingLoop)"
    );

    for _ in 0..205 {
        sim.advance_tick(&[], Some(&rules), None, Some(&registry), 67);
    }
    let stg1 = sim.substrate.entities.get(tank).unwrap().gattling;
    assert_eq!(stg1.stage(), 1, "must ramp natively to stage 1 around 200 ticks");

    for _ in 0..205 {
        sim.advance_tick(&[], Some(&rules), None, Some(&registry), 67);
    }
    let stg2 = sim.substrate.entities.get(tank).unwrap().gattling;
    assert_eq!(stg2.stage(), 2, "must ramp natively to stage 2 around 400 ticks");

    // Releasing trigger triggers native RateDown=50 wind-down.
    sim.set_fps_firing_held(false);
    for _ in 0..15 {
        sim.advance_tick(&[], Some(&rules), None, Some(&registry), 67);
    }
    let cooled = sim.substrate.entities.get(tank).unwrap().gattling;
    assert_eq!(cooled.value(), 0, "native RateDown cools gatling down after release");
    assert_eq!(cooled.stage(), 0);
}

#[test]
fn fps_rof_and_range_multipliers_scale_from_vanilla_weapon_stats() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[VehicleTypes]\n0=MTNK\n[MTNK]\nStrength=300\nCost=900\nSpeed=6\nPrimary=Cannon105\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n[BuildingTypes]\n0=TOWER\n[TOWER]\nStrength=400\nCost=500\n[Cannon105]\nDamage=100\nROF=60\nRange=5\nWarhead=AP\nProjectile=CannonProj\n[AP]\nVerses=100%,100%,100%,100%,100%\n[CannonProj]\nImage=120MM\n",
    );
    let americans = sim.interner.intern("Americans");
    let russians = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 0, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 1, None, false, 0, 20,
    ));

    let shooter = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 10, 10, 0, &rules, &registry)
        .expect("spawn shooter");
    // Target stands 12.0 cells East of shooter (vanilla Range=5 -> hit at >=2.5x, miss at 1.0x).
    let tower = sim
        .spawn_object_with_overlay_registry("TOWER", "Russians", 22, 10, 0, &rules, &registry)
        .expect("spawn tower");

    // 1.0x ROF (100%) and 1.0x Range (100%) -> ROF=60 gives cooldown=60, Range=5 cells cannot reach 12 cells.
    sim.set_fps_combat_scales(100, 100);
    assert!(sim
        .spawn_fps_bullet(shooter, [10.5, 0.7, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.2], false)
        .is_some());
    assert_eq!(sim.fps_fire_cooldown_ticks, 60);
    for _ in 0..10 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    assert_eq!(
        sim.substrate.entities.get(tower).unwrap().health.current(),
        400,
        "1.0x vanilla range (5 cells) must expire before reaching 12-cell target"
    );

    // 3.0x ROF (300%) and 4.0x Range (400%) -> cooldown=20, effective range=20 cells hits 12-cell target.
    sim.set_fps_combat_scales(300, 400);
    sim.fps_fire_cooldown_ticks = 0;
    assert!(sim
        .spawn_fps_bullet(shooter, [10.5, 0.7, 10.5], [1.0, 0.0, 0.0], &rules, [1.0, 0.8, 0.2], false)
        .is_some());
    assert_eq!(sim.fps_fire_cooldown_ticks, 20);
    for _ in 0..10 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    assert!(
        sim.substrate.entities.get(tower).unwrap().health.current() < 400,
        "4.0x range (20 cells) must hit target 12 cells away"
    );
}

#[test]
fn campaign_supports_rts_delegation_and_friendly_only_possession_sync() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[InfantryTypes]\n0=SOLDIER\n[SOLDIER]\nStrength=100\nCost=200\nSpeed=4\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n",
    );
    let americans = sim.interner.intern("Americans");
    let british = sim.interner.intern("British");
    let russians = sim.interner.intern("Russians");
    let neutral = sim.interner.intern("Neutral");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 1000, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        british, 1, None, false, 1000, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        russians, 2, None, false, 1000, 10,
    ));
    sim.houses.register(crate::sim::house_state::HouseState::new(
        neutral, 3, None, false, 0, 10,
    ));
    sim.session.set_current_house_for_test(Some(americans));

    // Campaign mode admits RTS delegation and manual RTS handoff.
    sim.session
        .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Campaign);
    assert!(sim.player_rts_delegation_available());
    assert!(sim.set_player_rts_delegated(true));
    assert!(sim.set_player_rts_delegated(false));

    // Allies and Neutral alliances: Neutral/Civilian/Special must NEVER be possessable.
    let mut graph = crate::map::houses::HouseAllianceMap::default();
    graph.entry("AMERICANS".to_string()).or_default().extend([
        "BRITISH".to_string(),
        "NEUTRAL".to_string(),
    ]);
    graph
        .entry("BRITISH".to_string())
        .or_default()
        .insert("AMERICANS".to_string());
    sim.house_alliances = crate::sim::house_diplomacy::HouseAlliances::new(graph);

    assert!(sim.house_is_friendly_possessable(Some(americans), americans));
    assert!(sim.house_is_friendly_possessable(Some(americans), british));
    assert!(!sim.house_is_friendly_possessable(Some(americans), russians));
    assert!(!sim.house_is_friendly_possessable(Some(americans), neutral));

    let ally_unit = sim
        .spawn_object_with_overlay_registry("SOLDIER", "British", 10, 10, 0, &rules, &registry)
        .expect("spawn ally unit");
    let enemy_unit = sim
        .spawn_object_with_overlay_registry("SOLDIER", "Russians", 12, 10, 0, &rules, &registry)
        .expect("spawn enemy unit");
    let neutral_unit = sim
        .spawn_object_with_overlay_registry("SOLDIER", "Neutral", 14, 10, 0, &rules, &registry)
        .expect("spawn neutral unit");

    let mut fx = FrameEffects::default();
    let ally_rec = sim
        .encode_fps_possess_record(americans, Some(ally_unit))
        .expect("encode ally possess");
    assert!(sim.apply_command_with_overlays(
        None,
        "Americans",
        &Command::SynchronizedRecord { record: ally_rec },
        &rules,
        Some(&registry),
        &mut fx,
    ));
    assert!(sim
        .fps_possessed_actors()
        .iter()
        .any(|&(src, id)| src == Some(0) && id == ally_unit));
    assert_eq!(sim.take_fps_possess_notices(), vec![(0, Some(ally_unit))]);

    let enemy_rec = sim
        .encode_fps_possess_record(americans, Some(enemy_unit))
        .expect("encode enemy possess");
    assert!(!sim.apply_command_with_overlays(
        None,
        "Americans",
        &Command::SynchronizedRecord { record: enemy_rec },
        &rules,
        Some(&registry),
        &mut fx,
    ));
    let neutral_rec = sim
        .encode_fps_possess_record(americans, Some(neutral_unit))
        .expect("encode neutral possess");
    assert!(!sim.apply_command_with_overlays(
        None,
        "Americans",
        &Command::SynchronizedRecord {
            record: neutral_rec,
        },
        &rules,
        Some(&registry),
        &mut fx,
    ));

    // Releasing clears the possessed actor and emits notice.
    let release_rec = sim
        .encode_fps_possess_record(americans, None)
        .expect("encode release");
    assert!(sim.apply_command_with_overlays(
        None,
        "Americans",
        &Command::SynchronizedRecord {
            record: release_rec,
        },
        &rules,
        Some(&registry),
        &mut fx,
    ));
    assert!(sim.fps_possessed_actors().is_empty());
    assert_eq!(sim.take_fps_possess_notices(), vec![(0, None)]);
}

#[test]
fn campaign_rally_gathers_all_combat_units_and_respects_manual_claims() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[InfantryTypes]\n0=SOLDIER\n[SOLDIER]\nStrength=100\nCost=200\nSpeed=4\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\nPrimary=M60\n[M60]\nDamage=15\nROF=20\nRange=4\nProjectile=Invisible\nWarhead=SA\n[Invisible]\n[SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n",
    );
    let americans = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(
        americans, 0, None, true, 1000, 10,
    ));
    sim.session.set_current_house_for_test(Some(americans));
    sim.session
        .set_game_mode(crate::sim::scenario_session::ScenarioGameMode::Campaign);
    assert!(sim.set_player_rts_delegated(true));

    let leader = sim
        .spawn_object_with_overlay_registry("SOLDIER", "Americans", 20, 20, 0, &rules, &registry)
        .expect("spawn leader");
    sim.set_fps_controlled_entity(Some(leader));

    let mut squad = Vec::new();
    for i in 0..10_u16 {
        let id = sim
            .spawn_object_with_overlay_registry(
                "SOLDIER",
                "Americans",
                6 + i,
                6,
                0,
                &rules,
                &registry,
            )
            .expect("spawn squad member");
        squad.push(id);
    }

    // Manual claim protects specific units from AI re-tasking.
    let claimed = squad[0];
    sim.claim_manual_rts_units(&[claimed]);
    let mut fx = FrameEffects::default();
    let mut generated = Vec::new();
    sim.update_player_rts(&rules, americans, Some(&registry), &mut fx, &mut generated);
    assert!(
        generated.iter().all(|cmd| {
            !matches!(
                cmd.payload,
                Command::Move { entity_id, .. } | Command::AttackMove { entity_id, .. } if entity_id == claimed
            )
        }),
        "AI must not override manually claimed unit"
    );

    // Campaign RallyForce clears claims and gathers ALL 10 combat units (>6 cap).
    assert!(sim.set_player_rts_directive(crate::sim::world::RtsDirective::RallyForce(None)));
    generated.clear();
    sim.update_player_rts(&rules, americans, Some(&registry), &mut fx, &mut generated);
    let ordered_ralliers: std::collections::BTreeSet<u64> = generated
        .iter()
        .filter_map(|cmd| match cmd.payload {
            Command::Move { entity_id, .. } | Command::AttackMove { entity_id, .. } => {
                Some(entity_id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        ordered_ralliers.len(),
        10,
        "all 10 combat units should rally in Campaign mode"
    );
}

#[test]
fn fps_kirov_bomb_ground_hit_splashes_area_and_3star_elite() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[AircraftTypes]\n0=ZEP\n\
         [ZEP]\nStrength=2000\nSpeed=5\nPrimary=BlimpBomb\nElitePrimary=BlimpBombE\nConsideredAircraft=yes\nBalloonHover=yes\nLocomotor={92612C46-F71F-11d1-AC9F-006008055BB5}\n\
         [VehicleTypes]\n0=MTNK\n\
         [MTNK]\nStrength=300\nArmor=heavy\nSpeed=6\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
         [BlimpBomb]\nDamage=250\nROF=50\nRange=1.5\nProjectile=BlimpBombP\nSpeed=20\nWarhead=BlimpHE\n\
         [BlimpBombE]\nDamage=250\nROF=50\nRange=1.5\nProjectile=BlimpBombP\nSpeed=20\nWarhead=KTSTLEXP\n\
         [BlimpBombP]\nVertical=yes\nDropping=yes\n\
         [Warheads]\n2=BlimpHE\n3=KTSTLEXP\n\
         [BlimpHE]\nCellSpread=2\nPercentAtMax=.5\nVerses=100%,100%,100%,70%,35%,35%,85%,75%,50%,100%,100%\n\
         [KTSTLEXP]\nCellSpread=2\nPercentAtMax=.5\nVerses=100%,100%,100%,70%,35%,35%,85%,75%,50%,100%,100%\n",
    );
    let sov = sim.interner.intern("Russians");
    let us = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(sov, 1, None, true, 0, 10));
    sim.houses.register(crate::sim::house_state::HouseState::new(us, 0, None, false, 0, 10));

    let zep = sim
        .spawn_object_with_overlay_registry("ZEP", "Russians", 12, 12, 0, &rules, &registry)
        .expect("spawn ZEP");
    // Place 2 enemy tanks nearby on the ground around (12, 12) so the bomb hits EMPTY ground at (12.5, 0, 12.5)
    let tank_near = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 13, 12, 0, &rules, &registry)
        .expect("spawn near MTNK");
    let tank_side = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 12, 13, 0, &rules, &registry)
        .expect("spawn side MTNK");

    sim.set_fps_controlled_entity(Some(zep));
    sim.fps_fire_cooldown_ticks = 0;
    assert!(sim
        .spawn_fps_bullet(
            zep,
            [12.5, 2.2, 12.5],
            [0.0, -1.0, 0.0],
            &rules,
            [1.0, 0.7, 0.2],
            false,
        )
        .is_some());
    for _ in 0..35 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    let hp_near = sim.substrate.entities.get(tank_near).unwrap().health.current();
    let hp_side = sim.substrate.entities.get(tank_side).unwrap().health.current();
    assert!(
        hp_near < 300 && hp_side < 300,
        "Kirov bomb ground hit MUST splash nearby enemy tanks (near={hp_near}, side={hp_side})"
    );
}

#[test]
fn fps_deployed_ggi_0star_and_3star_elite_missiles_reliably_hit_and_damage() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[InfantryTypes]\n0=GGI\n\
         [GGI]\nStrength=100\nSpeed=3\nPrimary=M60\nSecondary=MissileLauncher\nElitePrimary=M60E\nEliteSecondary=MissileLauncherE\nDeployer=yes\nDeployFire=yes\nLocomotor={4A582744-9839-11d1-B709-00A024DDAFD1}\n\
         [VehicleTypes]\n0=MTNK\n\
         [MTNK]\nStrength=400\nArmor=heavy\nSpeed=6\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
         [M60]\nDamage=15\nROF=20\nRange=6\nWarhead=SA\nProjectile=InvisibleLow\n\
         [M60E]\nDamage=25\nROF=15\nRange=6\nWarhead=SA\nProjectile=InvisibleLow\n\
         [MissileLauncher]\nDamage=40\nROF=40\nRange=8\nSpeed=30\nWarhead=GUARDWH\nProjectile=AAHeatSeeker2\n\
         [MissileLauncherE]\nDamage=50\nROF=20\nRange=8\nSpeed=40\nWarhead=GUARDWH\nProjectile=AAHeatSeeker2\n\
         [InvisibleLow]\nInviso=yes\n\
         [AAHeatSeeker2]\nAA=yes\nAG=yes\nROT=60\nImage=DRAGON\nSubjectToWalls=no\n\
         [Warheads]\n2=GUARDWH\n\
         [SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
         [GUARDWH]\nCellSpread=.5\nPercentAtMax=.5\nVerses=20%,20%,20%,100%,50%,100%,10%,10%,10%,100%,100%\n",
    );
    let us = sim.interner.intern("Americans");
    let sov = sim.interner.intern("Russians");
    sim.houses.register(crate::sim::house_state::HouseState::new(us, 0, None, true, 0, 10));
    sim.houses.register(crate::sim::house_state::HouseState::new(sov, 1, None, false, 0, 10));

    let ggi = sim
        .spawn_object_with_overlay_registry("GGI", "Americans", 10, 10, 0, &rules, &registry)
        .expect("spawn GGI");
    sim.substrate
        .entities
        .get_mut(ggi)
        .unwrap()
        .mission_leaf
        .set_infantry_doing_verified(28)
        .unwrap();
    sim.set_fps_controlled_entity(Some(ggi));

    // Place enemy tank near max range (7.8 cells away, right where curving flare previously caused misses!)
    let tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Russians", 18, 10, 0, &rules, &registry)
        .expect("spawn MTNK");

    // 1. 0-star deployed GGI shot with aim_world_hint + target_id
    sim.fps_fire_cooldown_ticks = 0;
    sim.set_fps_aim_world_hint(Some([18.5, 0.5, 10.5]));
    assert!(sim
        .spawn_fps_bullet_with_target(
            ggi,
            Some(tank),
            [10.5, 0.5, 10.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.65, 0.25],
            false,
        )
        .is_some());
    for _ in 0..80 {
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    let hp_after_rookie = sim.substrate.entities.get(tank).unwrap().health.current();
    assert!(
        hp_after_rookie < 400,
        "0-star deployed GGI missile near max range MUST hit and damage enemy tank (hp={hp_after_rookie})"
    );

    // 2. Promote GGI to 3-star Elite (`MissileLauncherE`, Speed=40) and fire while target is moving!
    sim.substrate
        .entities
        .get_mut(ggi)
        .unwrap()
        .veterancy
        .set_elite();
    let hp_before_elite = sim.substrate.entities.get(tank).unwrap().health.current();
    sim.fps_fire_cooldown_ticks = 0;
    sim.set_fps_aim_world_hint(Some([18.5, 0.5, 10.5]));
    assert!(sim
        .spawn_fps_bullet_with_target(
            ggi,
            Some(tank),
            [10.5, 0.5, 10.5],
            [1.0, 0.0, 0.0],
            &rules,
            [1.0, 0.65, 0.25],
            false,
        )
        .is_some());
    // Move the target 1.2 cells sideways mid-flight so homing lock is genuinely exercised!
    for step in 0..80 {
        if step == 4 {
            if let Some(t_ent) = sim.substrate.entities.get_mut(tank) {
                t_ent.position.put_world_xy([18 * 256 + 128, 11 * 256 + 180]);
            }
        }
        sim.step_fps_bullets(&rules, Some(&registry), &mut FrameEffects::default());
    }
    let hp_after_elite = sim.substrate.entities.get(tank).unwrap().health.current();
    assert!(
        hp_after_elite < hp_before_elite,
        "3-star Elite deployed GGI missile MUST track & damage moving enemy tank (before={hp_before_elite}, after={hp_after_elite})"
    );
}

#[test]
fn dreadnought_3star_elite_preserves_dmislewh_and_splashes_3_cells() {
    let (mut sim, rules, registry) = crate::sim::world::entry_test_fixture::fixture_with_rules(
        "[General]\nDMislType=DMISL\nDMislDamage=300\nDMislEliteDamage=600\nDMislPauseFrames=1\nDMislTiltFrames=1\nDMislBodyLength=128\n\
         [CombatDamage]\nDMislWarhead=DMISLWH\nDMislEliteWarhead=DMISLEWH\n\
         [VehicleTypes]\n0=DRED\n1=MTNK\n\
         [AircraftTypes]\n0=DMISL\n\
         [DRED]\nStrength=800\nArmor=heavy\nSpeed=4\nPrimary=DredLauncher\nSpawns=DMISL\nSpawnsNumber=2\nSpawnRegenRate=80\nNaval=yes\nLocomotor={2BEA74E1-7CCA-11d3-BE14-00104B62A16C}\n\
         [DMISL]\nStrength=50\nArmor=special_2\nSpeed=18\nSpawned=yes\nMissileSpawn=yes\nAmmo=1\nLocomotor={B7B49766-E576-11d3-9BD9-00104B972FE8}\n\
         [MTNK]\nStrength=1000\nArmor=heavy\nSpeed=6\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
         [DredLauncher]\nDamage=50\nROF=50\nBurst=2\nRange=25\nSpawner=yes\nProjectile=InvisibleHigh\nWarhead=Special\n\
         [InvisibleHigh]\nInviso=yes\n\
         [Warheads]\n2=DMISLWH\n3=DMISLEWH\n\
         [DMISLWH]\nCellSpread=1.5\nPercentAtMax=.25\nVerses=100%,90%,80%,100%,80%,80%,85%,65%,28%,80%,0%\n\
         [DMISLEWH]\nCellSpread=3\nPercentAtMax=.5\nVerses=100%,90%,80%,100%,80%,80%,85%,65%,28%,80%,0%\n",
    );
    let sov = sim.interner.intern("Russians");
    let us = sim.interner.intern("Americans");
    sim.houses.register(crate::sim::house_state::HouseState::new(sov, 1, None, true, 0, 10));
    sim.houses.register(crate::sim::house_state::HouseState::new(us, 0, None, false, 0, 10));

    let dred = sim
        .spawn_object_with_overlay_registry("DRED", "Russians", 6, 12, 0, &rules, &registry)
        .expect("spawn DRED");
    sim.substrate
        .entities
        .get_mut(dred)
        .unwrap()
        .veterancy
        .set_elite();
    sim.set_fps_controlled_entity(Some(dred));

    let dmisl = sim
        .spawn_object_with_overlay_registry("DMISL", "Russians", 16, 12, 0, &rules, &registry)
        .expect("spawn DMISL");
    sim.substrate
        .entities
        .get_mut(dmisl)
        .unwrap()
        .seldom
        .spawn_owner_id
        .set_for_test(Some(dred));

    // Enemy tanks at 0 cells and 2.2 cells away from detonation at (16, 12):
    // 0-star DMISLWH (CellSpread=1.5) CANNOT reach 2.2 cells; 3-star DMISLEWH (CellSpread=3.0) MUST hit both!
    let center_tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 16, 12, 0, &rules, &registry)
        .expect("spawn center MTNK");
    let outer_tank = sim
        .spawn_object_with_overlay_registry("MTNK", "Americans", 18, 12, 0, &rules, &registry)
        .expect("spawn outer MTNK");

    assert_eq!(rules.missile_spawn.dmisl.damage_for(true), 600);
    assert_eq!(rules.missile_spawn.dmisl.warhead_for(true), "DMISLEWH");

    // Simulate rocket detonation via rocket_move_to + process_rocket at ground level
    let dest = crate::sim::components::DriveCoord {
        x: 16 * 256 + 128,
        y: 12 * 256 + 128,
        z: 0,
    };
    Simulation::rocket_move_to(
        &sim.interner,
        &sim.session,
        &mut sim.substrate,
        dmisl,
        dest,
        &rules,
    );
    let mut fx = FrameEffects::default();
    for step in 1..=8_u32 {
        sim.session.set_binary_frame_for_test(step);
        let _ = sim.process_rocket(dmisl, &rules, &mut fx);
        if sim.substrate.entities.get(dmisl).is_none_or(|e| !e.is_object_alive()) {
            break;
        }
    }
    let hp_center = sim.substrate.entities.get(center_tank).unwrap().health.current();
    let hp_outer = sim.substrate.entities.get(outer_tank).unwrap().health.current();
    assert!(
        hp_center < 600 && hp_outer < 1000,
        "3-star Elite Dreadnought DMISLEWH must deal heavy center damage AND splash 2+ cells out (center={hp_center}, outer={hp_outer})"
    );
    assert!(
        sim.fps_impact_events().iter().any(|ev| ev.shooter_id == Some(dred) && ev.damage_dealt > 0),
        "FPS Dreadnought detonation must emit FpsImpactEvent damage feedback for the pilot"
    );
}

#[test]
fn fps_direct_drive_and_walk_unit_crate_pickup_spawns_vehicle_instead_of_money_fallback() {
    use crate::rules::powerups::POWERUP_UNIT;
    use crate::sim::occupancy::VEHICLE_OCCUPATION_BIT;

    const CRATE_RULES: &str = r#"
[General]
CrateFreeUnit=CrateFreeUnit

[CrateRules]
CrateImg=CRATE
WoodCrateImg=CRATE

[OverlayTypes]
0=CRATE

[CRATE]
Crate=yes
Image=CRATE

[VehicleTypes]
0=MTNK
1=HTNK

[InfantryTypes]
0=E1

[MTNK]
Strength=300
Speed=10
SpeedType=Track
MovementZone=Normal
CrateGoodie=yes
Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}

[HTNK]
Strength=400
Speed=8
SpeedType=Track
MovementZone=Normal
CrateGoodie=yes
Locomotor={4A582741-9839-11d1-B709-00A024DDAFD1}

[E1]
Strength=100
Speed=8
SpeedType=Foot
MovementZone=Infantry
Locomotor={4A582744-9839-11d1-B709-00A024DDAFD1}
"#;

    for (actor_kind, is_vehicle) in [("MTNK", true), ("E1", false)] {
        let (mut sim, rules, registry) =
            crate::sim::world::entry_test_fixture::fixture_with_rules(CRATE_RULES);
        let owner = sim.interner.intern("Americans");
        sim.houses.register(crate::sim::house_state::HouseState::new(
            owner, 0, None, true, 0, 10,
        ));
        sim.session.set_game_mode(
            crate::sim::scenario_session::ScenarioGameMode::from_legacy_nonzero(true),
        );
        sim.session.game_options_mut_for_test().crates = false;

        let start = (10u16, 12u16);
        let crate_cell = (12u16, 12u16);
        let actor = sim
            .spawn_object_with_overlay_registry(
                actor_kind,
                "Americans",
                start.0,
                start.1,
                0,
                &rules,
                &registry,
            )
            .expect("spawn FPS actor");
        let crate_oid = registry.id_for_name("CRATE").expect("CRATE overlay id");
        sim.overlay_grid
            .as_mut()
            .expect("overlay grid")
            .place_overlay(crate_cell.0, crate_cell.1, crate_oid, POWERUP_UNIT as u8);
        *sim.crate_authority_mut_for_test().slot_mut_for_test(0) = crate::sim::crates::CrateSlot {
            start_frame: 50,
            aux: 777,
            duration: 100,
            cell_x: crate_cell.0 as i16,
            cell_y: crate_cell.1 as i16,
        };

        sim.substrate
            .entities
            .get_mut(actor)
            .expect("actor")
            .body_facing
            .snap(0x4000, 0);
        sim.set_fps_controlled_entity(Some(actor));
        sim.set_fps_direct_move(Some((1.0, 0.0, 0x4000)));
        let mut effects = FrameEffects::default();
        for _ in 0..80 {
            sim.step_fps_direct_control_with_effects(Some(&rules), Some(&registry), &mut effects);
            let consumed = sim
                .overlay_grid()
                .and_then(|g| g.cell(crate_cell.0, crate_cell.1).overlay_id)
                .is_none();
            if consumed {
                break;
            }
        }

        assert_eq!(
            sim.overlay_grid()
                .and_then(|g| g.cell(crate_cell.0, crate_cell.1).overlay_id),
            None,
            "{actor_kind}: FPS actor must reach and pick up the crate"
        );
        // Old start cell must NOT retain stale raw occupation bits after FPS movement.
        assert_eq!(
            sim.substrate.raw_cell_occupation.ground_bits(start.0, start.1),
            0,
            "{actor_kind}: start cell raw occupation bit must be cleared after moving away"
        );
        let actor_bits = sim
            .substrate
            .raw_cell_occupation
            .ground_bits(crate_cell.0, crate_cell.1);
        if is_vehicle {
            assert_ne!(
                actor_bits & VEHICLE_OCCUPATION_BIT,
                0,
                "FPS vehicle must mark raw VEHICLE_OCCUPATION_BIT on its new cell"
            );
        } else {
            assert_ne!(
                actor_bits & 0x1F,
                0,
                "FPS infantry must mark raw infantry sub-cell bit on its new cell"
            );
        }

        let spawned: Vec<_> = sim
            .substrate
            .entities
            .values()
            .filter(|e| {
                e.stable_id() != actor
                    && e.category() == EntityCategory::Unit
                    && e.lifecycle.object_alive()
                    && !e.lifecycle.in_limbo()
            })
            .collect();
        assert_eq!(
            spawned.len(),
            1,
            "{actor_kind}: unit crate picked up in FPS mode must spawn a live vehicle instead of falling back to money"
        );
        let free = spawned[0];
        let free_cell = (free.position.rx(), free.position.ry());
        assert_ne!(
            free_cell, crate_cell,
            "{actor_kind}: spawned crate unit must land on a nearby free cell rather than overlapping the FPS actor"
        );
        assert_eq!(
            free_cell.0.abs_diff(crate_cell.0).max(free_cell.1.abs_diff(crate_cell.1)),
            1,
            "{actor_kind}: spawned crate unit should land on the first ring next to the crate ({free_cell:?})"
        );
    }
}







