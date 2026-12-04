//! Client-only 3D visual effects builder & physics state for tactical 3D rendering:
//! volumetric beams, jagged Tesla lightning arcs, radiation helixes, tracer
//! ribbons, muzzle flashes, explosion fireballs, shockwave rings, tumbling 3D
//! shrapnel debris, and damaged-structure smoke/ember emitters.

use std::collections::{HashMap, HashSet};

use glam::{Mat3, Vec3};

use crate::map::resolved_terrain::ResolvedTerrainGrid;

use super::world_3d::sample_terrain_world_y;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FxVertex3D {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
    pub uv: [f32; 2],
}

#[derive(Clone)]
struct FireballBurst {
    pos: Vec3,
    age: f32,
    duration: f32,
    max_radius: f32,
    color: [f32; 3],
    ring_radius: f32,
}

#[derive(Clone)]
struct DebrisChunk {
    pos: Vec3,
    vel: Vec3,
    rot: Vec3,
    spin: Vec3,
    half_size: Vec3,
    color: [f32; 3],
    age: f32,
    duration: f32,
}

#[derive(Clone)]
struct SmokePuff {
    pos: Vec3,
    vel: Vec3,
    radius: f32,
    color: [f32; 3],
    alpha: f32,
    age: f32,
    duration: f32,
    is_ember: bool,
}

struct FpsShotEffect {
    from: Vec3,
    to: Vec3,
    color: [f32; 3],
    is_beam: bool,
    is_electric: bool,
    age: f32,
    duration: f32,
}

#[derive(Clone, Copy)]
pub struct BoneCorpse {
    pub pos: Vec3,
    pub yaw: f32,
    pub kind: u8,
    pub age: f32,
    pub duration: f32,
}

struct MoveOrderMarker {
    pos: Vec3,
    age: f32,
    duration: f32,
}

pub struct Vfx3dState {
    seen_anims: HashSet<u64>,
    prev_proj_pos: HashMap<u64, Vec3>,
    prev_live_infantry: HashMap<u64, (Vec3, f32)>,
    prev_enemy_hp: HashMap<u64, i32>,
    entity_hit_until: HashMap<u64, f64>,
    entity_attacked_until: HashMap<u64, f64>,
    live_fps_bullets: Vec<(Vec3, Vec3, [f32; 3])>,
    last_time_secs: Option<f64>,
    last_smoke_emit_secs: f64,
    fireballs: Vec<FireballBurst>,
    move_markers: Vec<MoveOrderMarker>,
    debris: Vec<DebrisChunk>,
    smoke: Vec<SmokePuff>,
    fps_shots: Vec<FpsShotEffect>,
    bone_corpses: Vec<BoneCorpse>,
    rng_seed: u64,
}

impl Default for Vfx3dState {
    fn default() -> Self {
        Self {
            seen_anims: HashSet::new(),
            prev_proj_pos: HashMap::new(),
            prev_live_infantry: HashMap::new(),
            prev_enemy_hp: HashMap::new(),
            entity_hit_until: HashMap::new(),
            entity_attacked_until: HashMap::new(),
            live_fps_bullets: Vec::new(),
            last_time_secs: None,
            last_smoke_emit_secs: 0.0,
            fireballs: Vec::new(),
            move_markers: Vec::new(),
            debris: Vec::new(),
            smoke: Vec::new(),
            fps_shots: Vec::new(),
            bone_corpses: Vec::new(),
            rng_seed: 0x5EED_3D7F_A2B1_C903,
        }
    }
}

impl Vfx3dState {
    fn next_rand(&mut self) -> f32 {
        self.rng_seed = self
            .rng_seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bits = ((self.rng_seed >> 32) as u32) & 0x00FF_FFFF;
        bits as f32 / 16_777_215.0
    }

    pub fn begin_frame(
        &mut self,
        now_secs: f64,
        live_terrain: Option<&ResolvedTerrainGrid>,
    ) -> (f32, bool) {
        let dt = match self.last_time_secs {
            Some(prev) => (now_secs - prev).clamp(0.0, 0.08) as f32,
            None => 0.016,
        };
        self.last_time_secs = Some(now_secs);

        let emit_smoke_tick = now_secs - self.last_smoke_emit_secs >= 0.09;
        if emit_smoke_tick {
            self.last_smoke_emit_secs = now_secs;
        }

        // Advance active explosion fireballs
        for fb in &mut self.fireballs {
            fb.age += dt;
        }
        self.fireballs.retain(|fb| fb.age < fb.duration);

        for mk in &mut self.move_markers {
            mk.age += dt;
        }
        self.move_markers.retain(|mk| mk.age < mk.duration);

        for c in &mut self.bone_corpses {
            c.age += dt;
        }
        self.bone_corpses.retain(|c| c.age < c.duration);

        // Advance ballistic 3D shrapnel debris with terrain bounce
        for d in &mut self.debris {
            d.age += dt;
            d.vel.y -= 17.5 * dt;
            d.pos += d.vel * dt;
            d.rot += d.spin * dt;
            let gy = sample_terrain_world_y(live_terrain, d.pos.x, d.pos.z) + d.half_size.y;
            if d.pos.y < gy {
                d.pos.y = gy;
                if d.vel.y < -0.5 {
                    d.vel.y = -d.vel.y * 0.42;
                } else {
                    d.vel.y = 0.0;
                }
                d.vel.x *= 0.65;
                d.vel.z *= 0.65;
                d.spin *= 0.55;
            }
        }
        self.debris.retain(|d| d.age < d.duration);

        // Advance rising damage smoke & embers
        for s in &mut self.smoke {
            s.age += dt;
            s.pos += s.vel * dt;
            s.radius += dt * if s.is_ember { -0.02 } else { 0.22 };
        }
        self.smoke
            .retain(|s| s.age < s.duration && s.radius > 0.015);

        for shot in &mut self.fps_shots {
            shot.age += dt;
        }
        self.fps_shots.retain(|s| s.age < s.duration);
        self.entity_hit_until.retain(|_, &mut t| t > now_secs);
        self.entity_attacked_until.retain(|_, &mut t| t > now_secs);

        (dt, emit_smoke_tick)
    }

    pub fn sync_infantry_corpses(
        &mut self,
        live_infantry: &[(u64, Vec3, f32)],
        live_terrain: Option<&ResolvedTerrainGrid>,
        is_in_limbo: impl Fn(u64) -> bool,
    ) {
        let cur_ids: HashSet<u64> = live_infantry.iter().map(|&(id, _, _)| id).collect();
        for (&prev_id, &(pos, yaw)) in &self.prev_live_infantry {
            if !cur_ids.contains(&prev_id) && !is_in_limbo(prev_id) {
                let gy = sample_terrain_world_y(live_terrain, pos.x, pos.z);
                if self.bone_corpses.len() >= 96 {
                    self.bone_corpses.remove(0);
                }
                self.bone_corpses.push(BoneCorpse {
                    pos: Vec3::new(pos.x, gy + 0.015, pos.z),
                    yaw,
                    kind: (prev_id % 3) as u8,
                    age: 0.0,
                    duration: 22.0,
                });
            }
        }
        self.prev_live_infantry.clear();
        for &(id, pos, yaw) in live_infantry {
            self.prev_live_infantry.insert(id, (pos, yaw));
        }
    }

    pub fn live_bone_corpses(&self) -> &[BoneCorpse] {
        &self.bone_corpses
    }

    pub fn mark_entity_hit(&mut self, entity_id: u64, until_secs: f64) {
        self.entity_hit_until.insert(entity_id, until_secs);
    }

    pub fn mark_entity_attacked(&mut self, entity_id: u64, until_secs: f64) {
        self.entity_attacked_until.insert(entity_id, until_secs);
    }

    pub fn was_entity_attacked_recently(&self, entity_id: u64, now_secs: f64) -> bool {
        self.entity_attacked_until
            .get(&entity_id)
            .is_some_and(|&until| until > now_secs)
    }

    pub fn entity_hit_flash_strength(&self, entity_id: u64, now_secs: f64) -> f32 {
        self.entity_hit_until
            .get(&entity_id)
            .map_or(0.0, |&until| ((until - now_secs) / 0.22).clamp(0.0, 1.0) as f32)
    }

    pub fn track_enemy_hp_damage(&mut self, entity_id: u64, cur_hp: i32) -> i32 {
        match self.prev_enemy_hp.insert(entity_id, cur_hp) {
            Some(prev) if cur_hp < prev => prev - cur_hp,
            _ => 0,
        }
    }

    pub fn prune_enemy_hp(&mut self, live_ids: &HashSet<u64>) {
        self.prev_enemy_hp.retain(|id, _| live_ids.contains(id));
    }

    pub fn set_live_fps_bullets(&mut self, bullets: Vec<(Vec3, Vec3, [f32; 3])>) {
        self.live_fps_bullets = bullets;
    }

    /// Spawn a 3D impact burst (explosions/kills produce a fireball; light hits produce subtle sparks only).
    pub fn spawn_fps_impact(
        &mut self,
        pos: Vec3,
        color: [f32; 3],
        is_explosive: bool,
        killed: bool,
    ) {
        let scale = if killed {
            1.35
        } else if is_explosive {
            1.1
        } else {
            0.65
        };
        if is_explosive || killed {
            self.fireballs.push(FireballBurst {
                pos,
                max_radius: 0.34 * scale,
                ring_radius: 0.80 * scale,
                color: if is_explosive { [1.0, 0.72, 0.25] } else { color },
                age: 0.0,
                duration: 0.30,
            });
        }
        let spark_cnt = if is_explosive || killed { 9 } else { 3 };
        for _ in 0..spark_cnt {
            let rx = (self.next_rand() - 0.5) * if is_explosive || killed { 6.0 } else { 3.2 };
            let rz = (self.next_rand() - 0.5) * if is_explosive || killed { 6.0 } else { 3.2 };
            let ry = 1.1 + self.next_rand() * if is_explosive || killed { 3.4 } else { 1.8 };
            self.smoke.push(SmokePuff {
                pos: pos + Vec3::Y * 0.08,
                vel: Vec3::new(rx, ry, rz),
                radius: if is_explosive { 0.10 } else { 0.055 },
                color,
                alpha: if is_explosive || killed { 0.94 } else { 0.78 },
                age: 0.0,
                duration: if is_explosive || killed { 0.25 } else { 0.16 },
                is_ember: true,
            });
        }
        if is_explosive || killed {
            let puff_cnt = if killed { 4 } else { 2 };
            for _ in 0..puff_cnt {
                let rx = (self.next_rand() - 0.5) * 1.4;
                let rz = (self.next_rand() - 0.5) * 1.4;
                let ry = 0.9 + self.next_rand() * 0.5;
                self.smoke.push(SmokePuff {
                    pos: pos + Vec3::new(rx * 0.25, 0.14, rz * 0.25),
                    vel: Vec3::new(rx * 0.4, ry, rz * 0.4),
                    radius: 0.22 * scale,
                    color: [0.22, 0.22, 0.24],
                    alpha: 0.68,
                    age: 0.0,
                    duration: 0.95,
                    is_ember: false,
                });
            }
        }
        if killed && self.debris.len() < 180 {
            for _ in 0..5 {
                let vx = (self.next_rand() - 0.5) * 4.5;
                let vz = (self.next_rand() - 0.5) * 4.5;
                let vy = 2.6 + self.next_rand() * 3.6;
                let rx = self.next_rand() * 6.0;
                let ry = self.next_rand() * 6.0;
                let hs = 0.06 + self.next_rand() * 0.05;
                self.debris.push(DebrisChunk {
                    pos: pos + Vec3::Y * 0.15,
                    vel: Vec3::new(vx, vy, vz),
                    rot: Vec3::new(rx, ry, 0.0),
                    spin: Vec3::new(6.0, 8.0, 5.0),
                    half_size: Vec3::splat(hs),
                    color: [0.24, 0.24, 0.26],
                    age: 0.0,
                    duration: 0.95,
                });
            }
        }
    }

    /// Spawn a bright FPS bullet tracer / beam streak + impact spark burst.
    pub fn spawn_fps_shot(&mut self, from: Vec3, to: Vec3, color: [f32; 3], is_beam: bool) {
        self.spawn_fps_shot_kind(from, to, color, is_beam, false);
    }

    /// Spawn a typed FPS shot (bullet slug, prism/heat beam, or jagged Tesla lightning bolt).
    pub fn spawn_fps_shot_kind(
        &mut self,
        from: Vec3,
        to: Vec3,
        color: [f32; 3],
        is_beam: bool,
        is_electric: bool,
    ) {
        let is_magnet =
            is_beam && color[0] > 0.72 && color[1] < 0.36 && color[2] > 0.85;
        self.fps_shots.push(FpsShotEffect {
            from,
            to,
            color,
            is_beam,
            is_electric,
            age: 0.0,
            duration: if is_electric {
                0.30
            } else if is_magnet {
                0.08
            } else if is_beam {
                0.24
            } else {
                0.16
            },
        });
        if is_magnet {
            return;
        }
        self.fireballs.push(FireballBurst {
            pos: to,
            max_radius: if is_beam { 0.42 } else { 0.30 },
            ring_radius: if is_beam { 0.72 } else { 0.45 },
            color,
            age: 0.0,
            duration: 0.22,
        });
        for _ in 0..4 {
            let rx = (self.next_rand() - 0.5) * 4.5;
            let rz = (self.next_rand() - 0.5) * 4.5;
            let ry = 1.6 + self.next_rand() * 3.0;
            self.smoke.push(SmokePuff {
                pos: to + Vec3::Y * 0.08,
                vel: Vec3::new(rx, ry, rz),
                radius: 0.09,
                color,
                alpha: 0.95,
                age: 0.0,
                duration: 0.26,
                is_ember: true,
            });
        }
    }

    pub fn sync_seen_anims(&mut self, active_anim_ids: &HashSet<u64>) {
        self.seen_anims.retain(|id| active_anim_ids.contains(id));
    }

    /// Emit one lingering smoke/vapor puff behind a live missile, bomb or shell.
    /// Called each frame (or on the smoke tick) by `view_3d` so the projectile
    /// leaves a continuous trail along its real curved flight path.
    pub fn spawn_projectile_trail(
        &mut self,
        pos: Vec3,
        vel: Vec3,
        color: [f32; 3],
        heavy: bool,
    ) {
        if self.smoke.len() >= 380 {
            return;
        }
        let back = -vel.normalize_or(Vec3::Y);
        let jitter = Vec3::new(
            (self.next_rand() - 0.5) * 0.10,
            (self.next_rand() - 0.35) * 0.06,
            (self.next_rand() - 0.5) * 0.10,
        );
        let spawn = pos + back * if heavy { 0.24 } else { 0.12 } + jitter;
        let tint = if heavy {
            [0.60, 0.62, 0.66]
        } else {
            [
                (color[0] * 0.65 + 0.22).min(1.0),
                (color[1] * 0.65 + 0.22).min(1.0),
                (color[2] * 0.65 + 0.22).min(1.0),
            ]
        };
        let jitter_y = self.next_rand() * 0.07;
        self.smoke.push(SmokePuff {
            pos: spawn,
            vel: back * 0.20 + Vec3::Y * (0.10 + jitter_y),
            radius: if heavy { 0.105 } else { 0.055 },
            color: tint,
            alpha: if heavy { 0.50 } else { 0.40 },
            age: 0.0,
            duration: if heavy { 1.35 } else { 0.72 },
            is_ember: false,
        });
    }

    pub fn register_explosion_if_new(
        &mut self,
        anim_id: u64,
        pos: Vec3,
        scale_hint: f32,
        is_nuke_or_heavy: bool,
    ) {
        if !self.seen_anims.insert(anim_id) {
            return;
        }
        if self.fireballs.len() > 96 {
            self.fireballs.remove(0);
        }
        let s = scale_hint.clamp(0.4, 4.5);
        self.fireballs.push(FireballBurst {
            pos,
            age: 0.0,
            duration: if is_nuke_or_heavy { 1.15 } else { 0.48 },
            max_radius: 0.55 * s,
            color: if is_nuke_or_heavy {
                [1.0, 0.52, 0.14]
            } else {
                [1.0, 0.68, 0.22]
            },
            ring_radius: 1.05 * s,
        });

        let debris_count = if is_nuke_or_heavy { 18 } else { 8 };
        for _ in 0..debris_count {
            if self.debris.len() > 240 {
                break;
            }
            let ang = self.next_rand() * std::f32::consts::TAU;
            let spd = (1.8 + self.next_rand() * 3.8) * s.sqrt();
            let up = (3.4 + self.next_rand() * 4.8) * s.sqrt();
            let sz = 0.045 + self.next_rand() * 0.055;
            let shade = 0.22 + self.next_rand() * 0.35;
            let r_hot = self.next_rand();
            let r0 = self.next_rand();
            let r1 = self.next_rand();
            let r2 = self.next_rand();
            let r3 = self.next_rand();
            let r4 = self.next_rand();
            let r5 = self.next_rand();
            let r_dur = self.next_rand();
            let tint_hot = if r_hot > 0.65 {
                [0.85, 0.38, 0.12]
            } else {
                [shade, shade * 0.96, shade * 0.92]
            };
            self.debris.push(DebrisChunk {
                pos: pos + Vec3::new(0.0, 0.12, 0.0),
                vel: Vec3::new(ang.cos() * spd, up, ang.sin() * spd),
                rot: Vec3::new(r0 * 6.0, r1 * 6.0, r2 * 6.0),
                spin: Vec3::new((r3 - 0.5) * 14.0, (r4 - 0.5) * 14.0, (r5 - 0.5) * 14.0),
                half_size: Vec3::new(sz, sz * 0.65, sz * 1.25),
                color: tint_hot,
                age: 0.0,
                duration: 0.75 + r_dur * 0.55,
            });
        }
    }

    /// Register a lightweight 3D directional move-order marker (contracting ground ring +
    /// downward pointing chevron arrow) when a `RING1` / `MOVEFLSH` anim spawns.
    pub fn register_move_marker_if_new(&mut self, anim_id: u64, pos: Vec3) {
        if !self.seen_anims.insert(anim_id) {
            return;
        }
        if self.move_markers.len() >= 16 {
            self.move_markers.remove(0);
        }
        self.move_markers.push(MoveOrderMarker {
            pos,
            age: 0.0,
            duration: 0.56,
        });
    }

    pub fn track_projectile_direction(&mut self, proj_id: u64, pos: Vec3) -> (Vec3, bool) {
        let is_new = !self.prev_proj_pos.contains_key(&proj_id);
        let dir = match self.prev_proj_pos.insert(proj_id, pos) {
            Some(prev) => {
                let d = pos - prev;
                if d.length_squared() > 1e-6 {
                    d.normalize()
                } else {
                    Vec3::X
                }
            }
            None => Vec3::X,
        };
        if is_new && self.fireballs.len() < 96 {
            // Subtle muzzle flash burst at projectile origin
            self.fireballs.push(FireballBurst {
                pos,
                age: 0.0,
                duration: 0.14,
                max_radius: 0.24,
                color: [1.0, 0.82, 0.36],
                ring_radius: 0.0,
            });
        }
        (dir, is_new)
    }

    pub fn prune_projectiles(&mut self, live_ids: &HashSet<u64>) {
        self.prev_proj_pos.retain(|id, _| live_ids.contains(id));
    }

    pub fn spawn_damage_fire(
        &mut self,
        center: Vec3,
        half_extents: Vec3,
        roof_y: f32,
        cam_forward: Vec3,
        red_hp: bool,
    ) {
        if self.smoke.len() > 380 {
            return;
        }
        let toward_cam = Vec3::new(-cam_forward.x, 0.0, -cam_forward.z).normalize_or(Vec3::Z);
        let flame_count = if red_hp { 3 } else { 1 };
        let hx = half_extents.x.max(0.45);
        let hz = half_extents.z.max(0.45);
        let h_span = roof_y.max(0.8);

        for i in 0..flame_count {
            let rx = (self.next_rand() - 0.5) * 1.45 * hx;
            let rz = (self.next_rand() - 0.5) * 1.45 * hz;
            // Anchor along upper perimeter/facade facing camera so flames are never buried inside voxel box
            let cam_bias = hx.min(hz) * 0.42 + 0.34;
            let fy = center.y + h_span * (0.28 + self.next_rand() * 0.56);
            let flame_pos = Vec3::new(center.x + rx, fy, center.z + rz) + toward_cam * cam_bias;
            let r_core = if red_hp {
                0.28 + self.next_rand() * 0.16
            } else {
                0.19 + self.next_rand() * 0.09
            };
            let hot_mix = self.next_rand();
            let fvx = (self.next_rand() - 0.5) * 0.22;
            let fvy = 0.85 + self.next_rand() * 0.55;
            let fvz = (self.next_rand() - 0.5) * 0.22;
            let fdur = 0.42 + self.next_rand() * 0.16;
            let cvy = 1.05 + self.next_rand() * 0.45;
            let svx = (self.next_rand() - 0.42) * 0.30;
            let svy = 0.88 + self.next_rand() * 0.48;
            let svz = (self.next_rand() - 0.5) * 0.28;
            let srad = (0.20 + self.next_rand() * 0.14) * if red_hp { 1.35 } else { 1.0 };
            let sdur = 1.15 + self.next_rand() * 0.45;
            // Outer orange-red tongue + inner bright yellow-white core
            self.smoke.push(SmokePuff {
                pos: flame_pos,
                vel: Vec3::new(fvx, fvy, fvz),
                radius: r_core,
                color: [1.0, 0.34 + hot_mix * 0.30, 0.04],
                alpha: if red_hp { 0.96 } else { 0.78 },
                age: 0.0,
                duration: fdur,
                is_ember: true,
            });
            if red_hp || i == 0 {
                self.smoke.push(SmokePuff {
                    pos: flame_pos + Vec3::Y * 0.06,
                    vel: Vec3::new(0.0, cvy, 0.0),
                    radius: r_core * 0.62,
                    color: [1.0, 0.86, 0.32],
                    alpha: if red_hp { 0.98 } else { 0.72 },
                    age: 0.0,
                    duration: 0.32,
                    is_ember: true,
                });
            }
            // Dark smoke rising right above each flame tongue
            self.smoke.push(SmokePuff {
                pos: flame_pos + Vec3::Y * (r_core * 0.95),
                vel: Vec3::new(svx, svy, svz),
                radius: srad,
                color: if red_hp { [0.13, 0.13, 0.15] } else { [0.30, 0.30, 0.32] },
                alpha: if red_hp { 0.76 } else { 0.50 },
                age: 0.0,
                duration: sdur,
                is_ember: false,
            });
        }
    }

    pub fn spawn_damage_smoke(&mut self, pos: Vec3, red_hp: bool, radius_scale: f32) {
        if self.smoke.len() > 260 {
            return;
        }
        let jx = (self.next_rand() - 0.5) * 0.35 * radius_scale;
        let jz = (self.next_rand() - 0.5) * 0.35 * radius_scale;
        let grey = if red_hp {
            0.14 + self.next_rand() * 0.12
        } else {
            0.34 + self.next_rand() * 0.14
        };
        let rv0 = self.next_rand();
        let rv1 = self.next_rand();
        let rv2 = self.next_rand();
        let rr = self.next_rand();
        let rdur = self.next_rand();
        self.smoke.push(SmokePuff {
            pos: pos + Vec3::new(jx, 0.08, jz),
            vel: Vec3::new(
                (rv0 - 0.4) * 0.28,
                0.75 + rv1 * 0.45,
                (rv2 - 0.5) * 0.25,
            ),
            radius: (0.14 + rr * 0.12) * radius_scale.clamp(0.7, 1.5),
            color: [grey, grey, grey * 1.02],
            alpha: if red_hp { 0.72 } else { 0.48 },
            age: 0.0,
            duration: 1.05 + rdur * 0.45,
            is_ember: false,
        });
        let do_ember = red_hp && self.next_rand() > 0.35;
        if do_ember {
            let ex = self.next_rand();
            let ey = self.next_rand();
            let ez = self.next_rand();
            let ec = self.next_rand();
            self.smoke.push(SmokePuff {
                pos: pos + Vec3::new(jx * 0.7, 0.04, jz * 0.7),
                vel: Vec3::new((ex - 0.5) * 0.35, 1.05 + ey * 0.5, (ez - 0.5) * 0.35),
                radius: 0.11 * radius_scale.clamp(0.7, 1.4),
                color: [1.0, 0.48 + ec * 0.3, 0.08],
                alpha: 0.92,
                age: 0.0,
                duration: 0.38,
                is_ember: true,
            });
        }
    }

    pub fn append_geometry(
        &self,
        cam_right: Vec3,
        cam_up: Vec3,
        solid_out: &mut Vec<FxVertex3D>,
        add_out: &mut Vec<FxVertex3D>,
    ) {
        // 1. Solid 3D tumbling debris chunks
        for d in &self.debris {
            let t = (d.age / d.duration).clamp(0.0, 1.0);
            let alpha = (1.0 - t * t).clamp(0.0, 1.0);
            let rot = Mat3::from_euler(glam::EulerRot::YXZ, d.rot.y, d.rot.x, d.rot.z);
            push_rotated_box(
                solid_out,
                d.pos,
                d.half_size,
                rot,
                [d.color[0], d.color[1], d.color[2], alpha],
            );
        }

        // 2. Solid volumetric smoke puffs + additive fire embers
        for s in &self.smoke {
            let t = (s.age / s.duration).clamp(0.0, 1.0);
            let alpha = s.alpha * (1.0 - t);
            if s.is_ember {
                push_glow_disc(
                    add_out,
                    s.pos,
                    s.radius,
                    cam_right,
                    cam_up,
                    [s.color[0], s.color[1], s.color[2], alpha],
                );
            } else {
                push_octahedron(
                    solid_out,
                    s.pos,
                    s.radius,
                    [s.color[0], s.color[1], s.color[2], alpha],
                );
            }
        }

        // 3. Additive explosion fireballs & expanding ground shockwave rings
        for fb in &self.fireballs {
            let t = (fb.age / fb.duration).clamp(0.0, 1.0);
            let grow = 1.0 - (1.0 - t).powi(3);
            let alpha = (1.0 - t).powf(1.25);
            let r = fb.max_radius * (0.35 + 0.65 * grow);
            push_glow_disc(
                add_out,
                fb.pos + Vec3::Y * (r * 0.28),
                r,
                cam_right,
                cam_up,
                [fb.color[0], fb.color[1], fb.color[2], alpha],
            );
            if fb.ring_radius > 0.05 {
                let rr = fb.ring_radius * (0.2 + 0.8 * grow);
                push_shockwave_ring(
                    add_out,
                    fb.pos + Vec3::Y * 0.05,
                    rr,
                    [fb.color[0], fb.color[1] * 0.9, fb.color[2] * 0.8 + 0.2, alpha * 0.78],
                );
            }
        }

        // 4. First-person shot tracer streaks / energy beams
        let cam_fwd = cam_up.cross(cam_right).normalize_or(Vec3::NEG_Z);
        for shot in &self.fps_shots {
            let t = (shot.age / shot.duration).clamp(0.0, 1.0);
            let alpha = (1.0 - t).powf(1.2);
            let width = if shot.is_beam { 0.085 } else { 0.055 };
            if shot.is_electric {
                let phase = (shot.age * 36.0) as i32;
                let decay = (t * 14.0) as i32;
                push_electric_bolt_3d(
                    add_out,
                    shot.from,
                    shot.to,
                    cam_fwd,
                    phase,
                    decay,
                    shot.color,
                    [0.92, 0.98, 1.0],
                );
                push_electric_bolt_3d(
                    add_out,
                    shot.from,
                    shot.to,
                    cam_fwd,
                    phase + 17,
                    decay,
                    [shot.color[0] * 0.75, shot.color[1] * 0.9, 1.0],
                    [0.85, 0.96, 1.0],
                );
            } else if shot.is_beam
                && !(shot.color[0] > 0.72 && shot.color[1] < 0.36 && shot.color[2] > 0.85)
            {
                push_beam_segment(
                    add_out,
                    shot.from,
                    shot.to,
                    cam_fwd,
                    width,
                    [shot.color[0], shot.color[1], shot.color[2], alpha * 0.95],
                );
            } else {
                // Fast flying tracer slug progressing from barrel toward impact
                let head_t = (t * 2.4).min(1.0);
                let tail_t = (head_t - 0.42).max(0.0);
                let p0 = shot.from.lerp(shot.to, tail_t);
                let p1 = shot.from.lerp(shot.to, head_t);
                push_beam_segment(
                    add_out,
                    p0,
                    p1,
                    cam_fwd,
                    width,
                    [shot.color[0], shot.color[1], shot.color[2], alpha],
                );
            }
        }

        // 5. Live physical 3D FPS projectiles currently flying mid-air
        for &(from, to, col) in &self.live_fps_bullets {
            push_beam_segment(
                add_out,
                from,
                to,
                cam_fwd,
                0.065,
                [col[0], col[1], col[2], 0.98],
            );
            push_glow_disc(
                add_out,
                to,
                0.13,
                cam_right,
                cam_up,
                [1.0, 0.96, 0.85, 0.92],
            );
        }

        // 6. Lightweight directional 3D move-order destination markers (contracting ring + downward chevron)
        for mk in &self.move_markers {
            let t = (mk.age / mk.duration).clamp(0.0, 1.0);
            let ease_out = 1.0 - (1.0 - t) * (1.0 - t);
            let alpha = ((1.0 - t) * 1.15).clamp(0.0, 0.90);
            let col_ring = [0.28_f32, 1.0, 0.52, alpha * 0.85];
            let col_arrow = [0.55_f32, 1.0, 0.68, alpha];

            // Contracting ground ring
            let r = 0.56 - 0.42 * ease_out;
            let thick = 0.026;
            let segs = 20_usize;
            let y_ring = mk.pos.y + 0.03;
            let norm = [0.0, 1.0, 0.0];
            let uv = [0.0, 0.0];
            for i in 0..segs {
                let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
                let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
                let (c0, s0) = (a0.cos(), a0.sin());
                let (c1, s1) = (a1.cos(), a1.sin());
                let r_in = (r - thick).max(0.02);
                let r_out = r + thick;
                let p00 = [mk.pos.x + c0 * r_in, y_ring, mk.pos.z + s0 * r_in];
                let p01 = [mk.pos.x + c0 * r_out, y_ring, mk.pos.z + s0 * r_out];
                let p11 = [mk.pos.x + c1 * r_out, y_ring, mk.pos.z + s1 * r_out];
                let p10 = [mk.pos.x + c1 * r_in, y_ring, mk.pos.z + s1 * r_in];
                add_out.extend_from_slice(&[
                    FxVertex3D { pos: p00, normal: norm, uv, color: col_ring },
                    FxVertex3D { pos: p01, normal: norm, uv, color: col_ring },
                    FxVertex3D { pos: p11, normal: norm, uv, color: col_ring },
                    FxVertex3D { pos: p00, normal: norm, uv, color: col_ring },
                    FxVertex3D { pos: p11, normal: norm, uv, color: col_ring },
                    FxVertex3D { pos: p10, normal: norm, uv, color: col_ring },
                ]);
            }

            // Downward-pointing directional chevron gliding cleanly onto destination
            let tip_y = mk.pos.y + 0.08 + (1.0 - ease_out) * 0.44;
            let tip = Vec3::new(mk.pos.x, tip_y, mk.pos.z);
            let stem_top = tip + Vec3::Y * 0.34;
            let side = Vec3::new(cam_right.x, 0.0, cam_right.z).normalize_or(Vec3::X);
            let wing_l = tip + Vec3::Y * 0.16 - side * 0.15;
            let wing_r = tip + Vec3::Y * 0.16 + side * 0.15;
            push_beam_segment(add_out, stem_top, tip, cam_fwd, 0.022, col_arrow);
            push_beam_segment(add_out, wing_l, tip, cam_fwd, 0.024, col_arrow);
            push_beam_segment(add_out, wing_r, tip, cam_fwd, 0.024, col_arrow);
        }
    }
}

/// Emit a volumetric camera-facing 3D beam segment (`from` -> `to`) into `add_out`.
pub fn push_beam_segment(
    out: &mut Vec<FxVertex3D>,
    from: Vec3,
    to: Vec3,
    cam_forward: Vec3,
    half_width: f32,
    color: [f32; 4],
) {
    let dir = to - from;
    if dir.length_squared() < 1e-6 {
        return;
    }
    let side = dir.cross(cam_forward).normalize_or_zero() * half_width;
    if side.length_squared() < 1e-8 {
        return;
    }
    let n = [0.0, 1.0, 0.0];
    let p0 = from - side;
    let p1 = from + side;
    let p2 = to + side;
    let p3 = to - side;
    let v0 = FxVertex3D { pos: p0.to_array(), normal: n, color, uv: [0.0, -1.0] };
    let v1 = FxVertex3D { pos: p1.to_array(), normal: n, color, uv: [0.0, 1.0] };
    let v2 = FxVertex3D { pos: p2.to_array(), normal: n, color, uv: [1.0, 1.0] };
    let v3 = FxVertex3D { pos: p3.to_array(), normal: n, color, uv: [1.0, -1.0] };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

/// Emit a jagged 3D Tesla electric lightning chain between `from` and `to`.
pub fn push_electric_bolt_3d(
    out: &mut Vec<FxVertex3D>,
    from: Vec3,
    to: Vec3,
    cam_forward: Vec3,
    phase: i32,
    decay: i32,
    color_main: [f32; 3],
    color_core: [f32; 3],
) {
    let delta = to - from;
    let len = delta.length();
    if len < 0.05 {
        return;
    }
    let dir = delta / len;
    let perp1 = if dir.y.abs() < 0.9 {
        dir.cross(Vec3::Y).normalize()
    } else {
        dir.cross(Vec3::X).normalize()
    };
    let perp2 = dir.cross(perp1).normalize();

    let alpha = ((decay.clamp(1, 0x10000) as f32) / 65536.0).sqrt().clamp(0.25, 1.0);
    let segments = ((len * 2.5).ceil() as usize).clamp(6, 16);
    let jitter_amp = (len * 0.14).clamp(0.08, 0.55);

    let mut prev = from;
    for i in 1..=segments {
        let t = i as f32 / segments as f32;
        let pt = if i == segments {
            to
        } else {
            let h1 = hash_signed(phase as u64, i as u64, 1);
            let h2 = hash_signed(phase as u64, i as u64, 2);
            let envelope = (t * std::f32::consts::PI).sin();
            from + delta * t + (perp1 * h1 + perp2 * h2) * jitter_amp * envelope
        };
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.11,
            [color_main[0], color_main[1], color_main[2], alpha * 0.82],
        );
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.045,
            [color_core[0], color_core[1], color_core[2], alpha],
        );
        prev = pt;
    }
}

/// Emit an undulating 3D radiation / sonic beam between `from` and `to`.
pub fn push_rad_beam_3d(
    out: &mut Vec<FxVertex3D>,
    from: Vec3,
    to: Vec3,
    cam_forward: Vec3,
    progress: i32,
    color: [f32; 3],
    alpha: f32,
) {
    let delta = to - from;
    let len = delta.length();
    if len < 0.05 {
        return;
    }
    let dir = delta / len;
    let perp1 = if dir.y.abs() < 0.9 {
        dir.cross(Vec3::Y).normalize()
    } else {
        dir.cross(Vec3::X).normalize()
    };
    let perp2 = dir.cross(perp1).normalize();
    let segs = 14usize;
    let mut prev = from;
    for i in 1..=segs {
        let t = i as f32 / segs as f32;
        let pt = if i == segs {
            to
        } else {
            let angle = t * 14.0 - progress as f32 * 0.7;
            let amp = 0.14 * (t * std::f32::consts::PI).sin();
            from + delta * t + (perp1 * angle.cos() + perp2 * angle.sin()) * amp
        };
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.095,
            [color[0], color[1], color[2], alpha],
        );
        prev = pt;
    }
}

pub fn push_glow_disc(
    out: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    color: [f32; 4],
) {
    let r = cam_right * radius;
    let u = cam_up * radius;
    let n = [0.0, 1.0, 0.0];
    let v0 = FxVertex3D { pos: (center - r - u).to_array(), normal: n, color, uv: [-1.0, -3.5] };
    let v1 = FxVertex3D { pos: (center + r - u).to_array(), normal: n, color, uv: [1.0, -3.5] };
    let v2 = FxVertex3D { pos: (center + r + u).to_array(), normal: n, color, uv: [1.0, -1.5] };
    let v3 = FxVertex3D { pos: (center - r + u).to_array(), normal: n, color, uv: [-1.0, -1.5] };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

pub fn push_shockwave_ring(
    out: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    color: [f32; 4],
) {
    let n = [0.0, 1.0, 0.0];
    let p0 = center + Vec3::new(-radius, 0.0, -radius);
    let p1 = center + Vec3::new(radius, 0.0, -radius);
    let p2 = center + Vec3::new(radius, 0.0, radius);
    let p3 = center + Vec3::new(-radius, 0.0, radius);
    let v0 = FxVertex3D { pos: p0.to_array(), normal: n, color, uv: [-1.0, -6.0] };
    let v1 = FxVertex3D { pos: p1.to_array(), normal: n, color, uv: [1.0, -6.0] };
    let v2 = FxVertex3D { pos: p2.to_array(), normal: n, color, uv: [1.0, -4.0] };
    let v3 = FxVertex3D { pos: p3.to_array(), normal: n, color, uv: [-1.0, -4.0] };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

/// Flat-shaded additive triangle. `uv.y = -10` selects the shader's plain-color
/// branch, so a constructed 3D hull keeps its authored colour instead of the
/// transverse beam / glow-disc falloff used by the other emitters.
fn push_fx_tri(
    out: &mut Vec<FxVertex3D>,
    a: Vec3,
    b: Vec3,
    c: Vec3,
    color: [f32; 4],
) {
    let n = (b - a).cross(c - a).normalize_or_zero().to_array();
    out.extend_from_slice(&[
        FxVertex3D { pos: a.to_array(), normal: n, color, uv: [0.0, -10.0] },
        FxVertex3D { pos: b.to_array(), normal: n, color, uv: [0.0, -10.0] },
        FxVertex3D { pos: c.to_array(), normal: n, color, uv: [0.0, -10.0] },
    ]);
}

fn push_fx_quad(
    out: &mut Vec<FxVertex3D>,
    a: Vec3,
    b: Vec3,
    c: Vec3,
    d: Vec3,
    color: [f32; 4],
) {
    push_fx_tri(out, a, b, c, color);
    push_fx_tri(out, a, c, d, color);
}

/// Emit a genuine 3D rocket/missile dart aligned to its true flight vector:
/// tapered nose cone, four-sided body, tail fins and a flickering thruster
/// plume. Used for `AAHeatSeeker`-family projectiles (IFV / Aegis / GGI),
/// Orca and Hornet missiles that have no voxel of their own.
pub fn push_missile_dart_3d(
    add_out: &mut Vec<FxVertex3D>,
    cam_right: Vec3,
    cam_up: Vec3,
    pos: Vec3,
    dir: Vec3,
    time_secs: f32,
    scale: f32,
    accent: [f32; 3],
) {
    let f = dir.normalize_or(Vec3::Y);
    let scale = scale.max(0.25);
    let cam_forward = cam_right.cross(cam_up).normalize_or(Vec3::NEG_Z);
    let cross_fwd = f.cross(cam_forward);
    let side = if cross_fwd.length_squared() > 1e-6 {
        cross_fwd.normalize()
    } else {
        f.cross(Vec3::Y).normalize_or(Vec3::X)
    };
    let up = side.cross(f).normalize_or(cam_up);
    let len = 1.02 * scale;
    let r = 0.060 * scale;

    let nose = pos + f * (len * 0.55);
    let shoulder_c = pos + f * (len * 0.26);
    let tail = pos - f * (len * 0.52);
    let ring = |c: Vec3, radius: f32| -> [Vec3; 4] {
        [
            c + side * radius,
            c + up * radius,
            c - side * radius,
            c - up * radius,
        ]
    };
    let shoulder = ring(shoulder_c, r);
    let tail_ring = ring(tail, r * 0.82);
    let body_col = [0.58, 0.60, 0.66, 0.94];
    let dark_col = [0.26, 0.27, 0.31, 0.92];
    let nose_col = [
        (accent[0] * 0.55 + 0.45).min(1.0),
        (accent[1] * 0.55 + 0.35).min(1.0),
        (accent[2] * 0.55 + 0.30).min(1.0),
        0.96,
    ];
    for i in 0..4 {
        let a = shoulder[i];
        let b = shoulder[(i + 1) & 3];
        push_fx_tri(add_out, nose, a, b, nose_col);
        let a1 = tail_ring[i];
        let b1 = tail_ring[(i + 1) & 3];
        push_fx_quad(add_out, a, b, b1, a1, body_col);
    }
    // Tail cap so the body stays solid when seen from behind.
    push_fx_quad(
        add_out,
        tail_ring[0],
        tail_ring[1],
        tail_ring[2],
        tail_ring[3],
        dark_col,
    );
    // Four stabiliser fins sweeping back from the tail ring.
    let fin_out = [side, up, -side, -up];
    for i in 0..4 {
        let a = tail_ring[i];
        let b = tail_ring[(i + 1) & 3];
        let tip = tail - f * (len * 0.16) + fin_out[i] * (r * 2.7);
        push_fx_tri(add_out, a, b, tip, dark_col);
    }
    // Thruster plume: hot core + orange halo + exhaust glow.
    let flicker = 0.82 + 0.18 * (time_secs * 37.0).sin();
    let flame0 = tail - f * (r * 0.65);
    let flame1 = tail - f * (len * 0.78 * flicker);
    push_beam_segment(
        add_out,
        flame0,
        flame1,
        cam_forward,
        r * 1.15,
        [1.0, 0.84, 0.44, 0.92],
    );
    push_beam_segment(
        add_out,
        flame0,
        flame1 - f * (len * 0.24 * flicker),
        cam_forward,
        r * 2.15,
        [1.0, 0.42, 0.10, 0.58],
    );
    push_glow_disc(
        add_out,
        flame0,
        r * 2.4 * flicker,
        cam_right,
        cam_up,
        [1.0, 0.74, 0.28, 0.86],
    );
}

/// Emit a falling gravity bomb aligned nose-down along its velocity: short
/// fattened body, four tail fins and a blinking impact fuse. Used for Kirov
/// and Black Eagle bomb drops instead of a flat traced line.
pub fn push_falling_bomb_3d(
    add_out: &mut Vec<FxVertex3D>,
    cam_right: Vec3,
    cam_up: Vec3,
    pos: Vec3,
    dir: Vec3,
    time_secs: f32,
    scale: f32,
) {
    let f = dir.normalize_or(Vec3::NEG_Y);
    let scale = scale.max(0.25);
    let cross_up = f.cross(Vec3::Y);
    let side = if cross_up.length_squared() > 1e-6 {
        cross_up.normalize()
    } else {
        f.cross(cam_up).normalize_or(Vec3::X)
    };
    let up = side.cross(f).normalize_or(cam_up);
    let len = 0.74 * scale;
    let r = 0.085 * scale;
    let nose = pos + f * (len * 0.50);
    let shoulder_c = pos + f * (len * 0.18);
    let tail = pos - f * (len * 0.50);
    let ring = |c: Vec3, radius: f32| -> [Vec3; 4] {
        [
            c + side * radius,
            c + up * radius,
            c - side * radius,
            c - up * radius,
        ]
    };
    let shoulder = ring(shoulder_c, r);
    let tail_ring = ring(tail, r * 0.72);
    let body_col = [0.25, 0.26, 0.29, 0.96];
    let nose_col = [0.55, 0.28, 0.12, 0.96];
    for i in 0..4 {
        let a = shoulder[i];
        let b = shoulder[(i + 1) & 3];
        push_fx_tri(add_out, nose, a, b, nose_col);
        let a1 = tail_ring[i];
        let b1 = tail_ring[(i + 1) & 3];
        push_fx_quad(add_out, a, b, b1, a1, body_col);
    }
    let fin_out = [side, up, -side, -up];
    for i in 0..4 {
        let a = tail_ring[i];
        let b = tail_ring[(i + 1) & 3];
        let tip = tail - f * (len * 0.20) + fin_out[i] * (r * 2.3);
        push_fx_tri(add_out, a, b, tip, [0.20, 0.21, 0.24, 0.94]);
    }
    // Blinking red impact fuse on the nose.
    let blink = 0.55 + 0.45 * (time_secs * 9.0).sin().abs();
    push_glow_disc(
        add_out,
        nose + f * (r * 0.4),
        r * 1.35 * blink,
        cam_right,
        cam_up,
        [1.0, 0.22, 0.10, 0.72 * blink],
    );
}

/// Emit a swirling dark 3D thunderstorm cloud cluster aloft with flickering internal lightning arcs.
pub fn push_storm_cloud_3d(
    solid_out: &mut Vec<FxVertex3D>,
    add_out: &mut Vec<FxVertex3D>,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    center: Vec3,
    seed: u64,
    time_secs: f32,
) {
    // Cluster of 9 overlapping dark thunderhead puffs gently churning in wind.
    for i in 0..9u64 {
        let ang = (i as f32 / 9.0) * std::f32::consts::TAU
            + time_secs * (0.45 + 0.08 * (i % 3) as f32)
            + hash_signed(seed, i, 1) * std::f32::consts::PI;
        let radial = if i == 0 {
            0.0
        } else {
            0.75 + 0.65 * (0.5 + 0.5 * hash_signed(seed, i, 2))
        };
        let dy = if i == 0 {
            0.35
        } else {
            0.25 * hash_signed(seed, i, 3) + 0.10 * (time_secs * 1.4 + i as f32).sin()
        };
        let puff_pos = center + Vec3::new(ang.cos() * radial, dy, ang.sin() * radial);
        let puff_r = if i == 0 {
            1.15
        } else {
            0.68 + 0.28 * (0.5 + 0.5 * hash_signed(seed, i, 4))
        };
        let shade = 0.14 + 0.08 * (0.5 + 0.5 * hash_signed(seed, i, 5));
        push_octahedron(
            solid_out,
            puff_pos,
            puff_r,
            [shade, shade * 0.92, shade * 1.48, 0.84],
        );
    }

    // Intra-cloud electrical arcs flashing inside the storm bank.
    let flash_tick = (time_secs * 16.0) as i32;
    if ((flash_tick as u64 ^ seed) & 3) != 0 {
        let a = Vec3::new(
            hash_signed(seed ^ flash_tick as u64, 1, 7) * 1.25,
            hash_signed(seed ^ flash_tick as u64, 2, 7) * 0.35,
            hash_signed(seed ^ flash_tick as u64, 3, 7) * 1.25,
        );
        let b = Vec3::new(
            hash_signed(seed ^ flash_tick as u64, 4, 8) * 1.25,
            hash_signed(seed ^ flash_tick as u64, 5, 8) * 0.35,
            hash_signed(seed ^ flash_tick as u64, 6, 8) * 1.25,
        );
        push_electric_bolt_3d(
            add_out,
            center + a,
            center + b,
            cam_forward,
            flash_tick,
            0xC000,
            [0.62, 0.58, 1.0],
            [0.95, 0.96, 1.0],
        );
        push_glow_disc(
            add_out,
            center + (a + b) * 0.5,
            0.85,
            cam_right,
            cam_up,
            [0.52, 0.62, 1.0, 0.28],
        );
    }
}

/// Emit a roaring rocket exhaust plume and shock halo behind an ascending or descending nuclear missile.
pub fn push_nuke_thruster_3d(
    add_out: &mut Vec<FxVertex3D>,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    missile_pos: Vec3,
    flight_dir: Vec3,
    time_secs: f32,
) {
    let fdir = flight_dir.normalize_or_zero();
    let tail_dir = if fdir.length_squared() > 1e-4 {
        -fdir
    } else {
        Vec3::Y
    };
    let flicker = 0.85 + 0.15 * (time_secs * 34.0).sin();
    let exhaust_start = missile_pos + tail_dir * 0.72;
    let exhaust_mid = missile_pos + tail_dir * (2.15 * flicker);
    let exhaust_far = missile_pos + tail_dir * (4.10 * flicker);

    // Bright white-hot core + blazing orange outer flame + trailing amber vapor wake.
    push_beam_segment(
        add_out,
        exhaust_start,
        exhaust_mid,
        cam_forward,
        0.42,
        [1.0, 0.92, 0.65, 0.96],
    );
    push_beam_segment(
        add_out,
        exhaust_start,
        exhaust_far,
        cam_forward,
        0.72,
        [1.0, 0.42, 0.08, 0.68],
    );
    push_glow_disc(
        add_out,
        exhaust_start,
        0.95 * flicker,
        cam_right,
        cam_up,
        [1.0, 0.78, 0.32, 0.88],
    );
    // Atmospheric entry compression halo at the warhead tip.
    push_glow_disc(
        add_out,
        missile_pos + fdir * 0.65,
        0.55 * flicker,
        cam_right,
        cam_up,
        [1.0, 0.56, 0.22, 0.52],
    );
}

fn push_rotated_box(
    out: &mut Vec<FxVertex3D>,
    center: Vec3,
    half: Vec3,
    rot: Mat3,
    color: [f32; 4],
) {
    const FACES: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([1.0, 0.0, 0.0], [[1.0, -1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 1.0, 1.0], [1.0, -1.0, 1.0]]),
        ([-1.0, 0.0, 0.0], [[-1.0, -1.0, 1.0], [-1.0, 1.0, 1.0], [-1.0, 1.0, -1.0], [-1.0, -1.0, -1.0]]),
        ([0.0, 1.0, 0.0], [[-1.0, 1.0, -1.0], [-1.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, -1.0]]),
        ([0.0, -1.0, 0.0], [[1.0, -1.0, -1.0], [1.0, -1.0, 1.0], [-1.0, -1.0, 1.0], [-1.0, -1.0, -1.0]]),
        ([0.0, 0.0, 1.0], [[-1.0, -1.0, 1.0], [1.0, -1.0, 1.0], [1.0, 1.0, 1.0], [-1.0, 1.0, 1.0]]),
        ([0.0, 0.0, -1.0], [[1.0, -1.0, -1.0], [-1.0, -1.0, -1.0], [-1.0, 1.0, -1.0], [1.0, 1.0, -1.0]]),
    ];
    for (n_loc, corners) in FACES {
        let wn = (rot * Vec3::from_array(n_loc)).normalize_or_zero().to_array();
        let p: [Vec3; 4] = std::array::from_fn(|k| {
            center + rot * (Vec3::from_array(corners[k]) * half)
        });
        let q = |idx: usize| FxVertex3D {
            pos: p[idx].to_array(),
            normal: wn,
            color,
            uv: [0.0, 0.0],
        };
        let (v0, v1, v2, v3) = (q(0), q(1), q(2), q(3));
        out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }
}

fn push_octahedron(
    out: &mut Vec<FxVertex3D>,
    center: Vec3,
    r: f32,
    color: [f32; 4],
) {
    let top = center + Vec3::new(0.0, r, 0.0);
    let bot = center + Vec3::new(0.0, -r * 0.85, 0.0);
    let ring = [
        center + Vec3::new(r, 0.0, 0.0),
        center + Vec3::new(0.0, 0.0, r),
        center + Vec3::new(-r, 0.0, 0.0),
        center + Vec3::new(0.0, 0.0, -r),
    ];
    for i in 0..4 {
        let a = ring[i];
        let b = ring[(i + 1) & 3];
        let nu = (b - a).cross(top - a).normalize_or_zero().to_array();
        out.extend_from_slice(&[
            FxVertex3D { pos: a.to_array(), normal: nu, color, uv: [0.0, 0.0] },
            FxVertex3D { pos: b.to_array(), normal: nu, color, uv: [0.0, 0.0] },
            FxVertex3D { pos: top.to_array(), normal: nu, color, uv: [0.0, 0.0] },
        ]);
        let nd = (a - b).cross(bot - b).normalize_or_zero().to_array();
        out.extend_from_slice(&[
            FxVertex3D { pos: b.to_array(), normal: nd, color, uv: [0.0, 0.0] },
            FxVertex3D { pos: a.to_array(), normal: nd, color, uv: [0.0, 0.0] },
            FxVertex3D { pos: bot.to_array(), normal: nd, color, uv: [0.0, 0.0] },
        ]);
    }
}

/// Emits the Magnetron wide semi-transparent purple magnetic wave ribbon with pulsing
/// transverse lavender-white bands matching authentic RA2/YR Magnetron visuals.
pub fn push_magnetron_ribbon_3d(
    out: &mut Vec<FxVertex3D>,
    cam_right: Vec3,
    cam_up: Vec3,
    from: Vec3,
    to: Vec3,
    phase: f32,
    alpha: f32,
) {
    push_magnetron_ribbon_3d_ex(out, cam_right, cam_up, from, to, phase, alpha, false);
}

/// Draw the RA2 Magnetron semi-transparent purple beam with rolling transverse wave bands.
/// When `translucent_pass` is true, geometry targets alpha-blended `solid_out` so bright snow/ground
/// never blows out the purple bands into solid white.
pub fn push_magnetron_ribbon_3d_ex(
    out: &mut Vec<FxVertex3D>,
    cam_right: Vec3,
    cam_up: Vec3,
    from: Vec3,
    to: Vec3,
    phase: f32,
    alpha: f32,
    translucent_pass: bool,
) {
    let delta = to - from;
    let len = delta.length();
    if len <= 0.05 {
        return;
    }
    let fwd = delta / len;
    let cam_fwd = cam_up.cross(cam_right).normalize_or(Vec3::NEG_Z);
    // Perpendicular basis facing camera so waves read crisply from all angles without flat chain strips or target end cards.
    let perp_a = fwd.cross(cam_fwd).normalize_or(cam_right);
    let perp_b = fwd.cross(perp_a).normalize_or(cam_up);
    let segs = 28_usize;
    let wave_freq = (len * 2.2).clamp(6.0, 22.0);
    let amp_base = 0.095_f32;
    let bright = if translucent_pass { 1.0 } else { 0.86 };

    // Twin intertwining sinusoidal purple magnetic wave filaments + subtle inner core beam.
    let mut prev_core = from;
    let mut prev_w1 = from;
    let mut prev_w2 = from;
    for si in 1..=segs {
        let u = si as f32 / segs as f32;
        let taper = (u * std::f32::consts::PI).sin().clamp(0.12, 1.0);
        let base_pt = from.lerp(to, u);
        let a1 = u * wave_freq - phase * 0.85;
        let a2 = a1 + std::f32::consts::PI;
        let off1 = (perp_a * a1.cos() + perp_b * (a1.sin() * 0.45)) * (amp_base * taper);
        let off2 = (perp_a * a2.cos() + perp_b * (a2.sin() * 0.45)) * (amp_base * taper);
        let cur_w1 = base_pt + off1;
        let cur_w2 = base_pt + off2;

        let pulse = 0.65 + 0.35 * (u * wave_freq * 0.65 - phase * 1.1).sin();
        let w_core = 0.032 * (0.7 + 0.3 * taper);
        let w_wave = 0.044 * (0.7 + 0.3 * pulse);
        push_beam_segment(
            out,
            prev_core,
            base_pt,
            cam_fwd,
            w_core,
            [0.86 * bright, 0.48 * bright, 1.0, alpha * 0.65],
        );
        push_beam_segment(
            out,
            prev_w1,
            cur_w1,
            cam_fwd,
            w_wave,
            [0.72 * bright, 0.24 * bright, 1.0, alpha * (0.68 + 0.28 * pulse)],
        );
        push_beam_segment(
            out,
            prev_w2,
            cur_w2,
            cam_fwd,
            w_wave * 0.9,
            [0.56 * bright, 0.16 * bright, 0.96, alpha * (0.56 + 0.26 * (1.0 - pulse))],
        );
        prev_core = base_pt;
        prev_w1 = cur_w1;
        prev_w2 = cur_w2;
    }
}

fn hash_signed(seed: u64, idx: u64, salt: u64) -> f32 {
    let mut x = seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ idx.wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ salt.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    let u = ((x >> 40) as u32) as f32 / 16_777_215.0;
    u * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vfx_state_spawns_and_advances_3d_explosions_smoke_and_bolts() {
        let mut state = Vfx3dState::default();
        let (dt, _) = state.begin_frame(1.0, None);
        assert!(dt > 0.0);

        state.register_explosion_if_new(42, Vec3::new(10.0, 0.0, 12.0), 1.5, true);
        state.register_explosion_if_new(42, Vec3::new(10.0, 0.0, 12.0), 1.5, true);
        assert_eq!(state.fireballs.len(), 1);
        assert_eq!(state.debris.len(), 18);

        state.spawn_damage_smoke(Vec3::new(5.0, 1.0, 5.0), true, 1.2);
        assert!(!state.smoke.is_empty());

        let (dir, is_new) = state.track_projectile_direction(7, Vec3::new(1.0, 0.5, 1.0));
        assert!(is_new);
        assert_eq!(dir, Vec3::X);
        let (dir2, is_new2) = state.track_projectile_direction(7, Vec3::new(1.0, 0.5, 2.0));
        assert!(!is_new2);
        assert!((dir2 - Vec3::Z).length() < 1e-4);

        state.begin_frame(1.05, None);
        let mut solid = Vec::new();
        let mut add = Vec::new();
        state.append_geometry(Vec3::X, Vec3::Y, &mut solid, &mut add);
        push_electric_bolt_3d(
            &mut add,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(4.0, 0.5, 3.0),
            Vec3::Z,
            3,
            0x10000,
            [0.3, 0.8, 1.0],
            [1.0, 1.0, 1.0],
        );
        push_rad_beam_3d(
            &mut add,
            Vec3::ZERO,
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::Y,
            4,
            [0.2, 1.0, 0.3],
            0.85,
        );
        assert!(!solid.is_empty());
        assert!(!add.is_empty());
    }

    #[test]
    fn custom_assets_3d_vxl_and_hva_all_parse() {
        let mut candidates = Vec::new();
        if let Ok(cfg) = crate::util::config::GameConfig::load()
            && let Some(root) = cfg.paths.assets_3d_dir
        {
            candidates.push(root.join("assets_3d"));
            candidates.push(root);
        }
        candidates.push(std::path::PathBuf::from("assets_3d"));
        candidates.push(std::path::PathBuf::from("target/fast/assets_3d"));
        let Some(dir) = candidates
            .into_iter()
            .find(|d| d.is_dir() && d.join("AMCV.vxl").is_file())
        else {
            return;
        };
        let mut vxl_count = 0usize;
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("vxl") {
                let bytes = std::fs::read(&path).unwrap();
                crate::assets::vxl_file::VxlFile::from_bytes(&bytes)
                    .unwrap_or_else(|e| panic!("VxlFile parse failed for {}: {e:?}", path.display()));
                vxl_count += 1;
            } else if path.extension().and_then(|e| e.to_str()) == Some("hva") {
                let bytes = std::fs::read(&path).unwrap();
                crate::assets::hva_file::HvaFile::from_bytes(&bytes)
                    .unwrap_or_else(|e| panic!("HvaFile parse failed for {}: {e:?}", path.display()));
            }
        }
        assert!(vxl_count >= 60, "expected >= 60 VXL assets, got {vxl_count}");
    }
}
